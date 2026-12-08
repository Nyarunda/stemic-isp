-- Phase 3D.2B.5C: database-bound pending epoch. No runtime grants or activation.
-- Roles are provisioned separately by the operator. Existing 0016 functions
-- remain private to the trusted schema owner. An empty installation is inert.

CREATE TABLE isp.wireguard_epoch_installation (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    installation_id uuid NOT NULL CHECK (installation_id <> '00000000-0000-0000-0000-000000000000'),
    resource_id uuid NOT NULL CHECK (resource_id <> '00000000-0000-0000-0000-000000000000'),
    primary_incarnation uuid NOT NULL CHECK (primary_incarnation <> '00000000-0000-0000-0000-000000000000'),
    provisioned_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
-- Explicit one-time operator provisioning only; failover/reprovisioning is
-- not implemented by this migration. No implicit identity or epoch reset.
CREATE TRIGGER wireguard_epoch_installation_immutable
BEFORE UPDATE OR DELETE ON isp.wireguard_epoch_installation
FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wireguard_epoch_installation_no_truncate
BEFORE TRUNCATE ON isp.wireguard_epoch_installation
FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();
REVOKE ALL ON isp.wireguard_epoch_installation FROM PUBLIC, isp_app;

CREATE TABLE isp.wireguard_epoch_issuance (
    epoch bigint PRIMARY KEY CHECK (epoch > 0),
    installation_id uuid NOT NULL,
    resource_id uuid NOT NULL,
    primary_incarnation uuid NOT NULL,
    postmaster_started_at timestamptz NOT NULL,
    backend_pid integer NOT NULL CHECK (backend_pid > 0),
    backend_started_at timestamptz NOT NULL,
    controller_incarnation uuid NOT NULL UNIQUE
        CHECK (controller_incarnation <> '00000000-0000-0000-0000-000000000000'),
    helper_challenge uuid NOT NULL UNIQUE
        CHECK (helper_challenge <> '00000000-0000-0000-0000-000000000000'),
    issued_xid xid8 NOT NULL,
    issued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (postmaster_started_at, backend_pid, backend_started_at)
);
CREATE TRIGGER wireguard_epoch_issuance_immutable
BEFORE UPDATE OR DELETE ON isp.wireguard_epoch_issuance
FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wireguard_epoch_issuance_no_truncate
BEFORE TRUNCATE ON isp.wireguard_epoch_issuance
FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();
REVOKE ALL ON isp.wireguard_epoch_issuance FROM PUBLIC, isp_app;

-- Internal checks use the actual backend, never a PID asserted by the
-- issuer. pg_locks alone does not distinguish session and xact advisory
-- locks; the independent verifier must observe the lock AFTER commit.
-- backend_start is access-restricted by PostgreSQL. The disposable lab
-- explicitly gives the trusted migrator INHERIT membership of the agent
-- role (not the reverse, and not pg_read_all_stats). Missing visibility
-- fails closed. No such membership is installed by this migration.
CREATE FUNCTION isp.wireguard_epoch_require_primary() RETURNS void
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
BEGIN
    IF pg_is_in_recovery() OR current_setting('transaction_read_only') <> 'off'
        OR current_setting('transaction_isolation') <> 'read committed'
    THEN RAISE EXCEPTION 'WireGuard requires read-write primary and READ COMMITTED'
        USING ERRCODE='25000'; END IF;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_epoch_require_primary() FROM PUBLIC, isp_app;

CREATE FUNCTION isp.wireguard_epoch_lock_held(p_pid integer) RETURNS boolean
LANGUAGE sql VOLATILE SET search_path=pg_catalog,isp AS $$
    SELECT count(*)=1 FROM pg_catalog.pg_locks
    WHERE locktype='advisory' AND granted AND pid=p_pid
        AND database=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database())
        AND classid=1398036295::oid AND objid=1::oid
        AND objsubid=2 AND mode='ExclusiveLock'
$$;
REVOKE ALL ON FUNCTION isp.wireguard_epoch_lock_held(integer) FROM PUBLIC, isp_app;

CREATE FUNCTION isp.wireguard_issue_bound_epoch(
    p_installation uuid,p_resource uuid,p_primary uuid,
    p_controller uuid,p_challenge uuid
) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE
    v_start timestamptz;
    v_postmaster timestamptz := pg_postmaster_start_time();
    v_pid integer := pg_backend_pid();
    v_epoch bigint;
BEGIN
    IF session_user <> 'isp_wg_agent'
    THEN RAISE EXCEPTION 'WireGuard issuer role required' USING ERRCODE='42501'; END IF;
    PERFORM isp.wireguard_epoch_require_primary();
    IF p_controller IS NULL OR p_challenge IS NULL
        OR p_controller='00000000-0000-0000-0000-000000000000'
        OR p_challenge='00000000-0000-0000-0000-000000000000'
    THEN RAISE EXCEPTION 'invalid WireGuard incarnation binding' USING ERRCODE='22023'; END IF;
    IF NOT EXISTS (
        SELECT 1 FROM isp.wireguard_epoch_installation i WHERE i.singleton
            AND i.installation_id=p_installation AND i.resource_id=p_resource
            AND i.primary_incarnation=p_primary
    ) THEN RAISE EXCEPTION 'WireGuard installation not provisioned or mismatch'
        USING ERRCODE='55000'; END IF;
    PERFORM pg_stat_clear_snapshot();
    SELECT a.backend_start INTO v_start
      FROM pg_catalog.pg_stat_activity a
     WHERE a.pid=v_pid AND a.datname=current_database()
       AND a.usename=session_user AND a.backend_type='client backend';
    IF v_start IS NULL OR NOT isp.wireguard_epoch_lock_held(v_pid)
    THEN RAISE EXCEPTION 'WireGuard original session identity or lock unavailable'
        USING ERRCODE='55000'; END IF;

    -- Serialize against enable/disable and report writers before issuing.
    PERFORM 1 FROM isp.wireguard_reporting_control
        WHERE singleton AND reporting_enabled FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'WireGuard reporting disabled' USING ERRCODE='55000'; END IF;
    IF EXISTS (
        SELECT 1 FROM isp.wireguard_epoch_issuance e
        WHERE (e.postmaster_started_at=v_postmaster AND e.backend_pid=v_pid
               AND e.backend_started_at=v_start)
           OR e.controller_incarnation=p_controller OR e.helper_challenge=p_challenge
    ) THEN RAISE EXCEPTION 'WireGuard session or incarnation already issued'
        USING ERRCODE='55000'; END IF;

    -- 0016 owns the monotonic counter and audit; caller never supplies epoch.
    v_epoch := isp.wireguard_begin_epoch();
    INSERT INTO isp.wireguard_epoch_issuance
        (epoch,installation_id,resource_id,primary_incarnation,postmaster_started_at,
         backend_pid,backend_started_at,controller_incarnation,helper_challenge,issued_xid)
    VALUES (v_epoch,p_installation,p_resource,p_primary,v_postmaster,
        v_pid,v_start,p_controller,p_challenge,pg_current_xact_id());
    -- Pending epoch only. Commit, then independent verification and local
    -- durable journal acknowledgement must precede resource admission.
    RETURN v_epoch;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_issue_bound_epoch(uuid,uuid,uuid,uuid,uuid)
FROM PUBLIC, isp_app;

-- Private common live-binding check. No table/identity dump, no token in
-- logs. In the verifier's fresh READ COMMITTED statement, uncommitted
-- issuance is invisible; a xact-only lock disappears at commit.
CREATE FUNCTION isp.wireguard_epoch_binding_live(
    p_epoch bigint,p_installation uuid,p_resource uuid,p_primary uuid,
    p_controller uuid,p_challenge uuid,p_require_original boolean
) RETURNS boolean
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE v_live boolean;
BEGIN
    PERFORM isp.wireguard_epoch_require_primary();
    PERFORM pg_stat_clear_snapshot();
    SELECT EXISTS (
        SELECT 1 FROM isp.wireguard_epoch_issuance e
        JOIN isp.wireguard_reporting_control c ON c.singleton AND c.current_epoch=e.epoch
        JOIN isp.wireguard_epoch_installation i ON i.singleton
            AND (i.installation_id,i.resource_id,i.primary_incarnation)
                =(e.installation_id,e.resource_id,e.primary_incarnation)
        JOIN pg_catalog.pg_stat_activity a ON a.pid=e.backend_pid
            AND a.backend_start=e.backend_started_at AND a.datname=current_database()
            AND a.usename='isp_wg_agent' AND a.backend_type='client backend'
        WHERE e.epoch=p_epoch AND e.installation_id=p_installation
            AND e.resource_id=p_resource AND e.primary_incarnation=p_primary
            AND e.controller_incarnation=p_controller AND e.helper_challenge=p_challenge
            AND e.postmaster_started_at=pg_postmaster_start_time()
            AND c.reporting_enabled AND c.epoch_issued
            AND (NOT p_require_original OR e.backend_pid=pg_backend_pid())
            AND e.issued_xid IS DISTINCT FROM pg_current_xact_id_if_assigned()
            AND isp.wireguard_epoch_lock_held(e.backend_pid)
    ) INTO v_live;
    RETURN v_live;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_epoch_binding_live(bigint,uuid,uuid,uuid,uuid,uuid,boolean)
FROM PUBLIC, isp_app;

CREATE FUNCTION isp.wireguard_verify_bound_epoch(
    p_epoch bigint,p_installation uuid,p_resource uuid,p_primary uuid,
    p_controller uuid,p_challenge uuid
) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    IF session_user <> 'isp_wg_verifier'
    THEN RAISE EXCEPTION 'WireGuard verifier role required' USING ERRCODE='42501'; END IF;
    RETURN isp.wireguard_epoch_binding_live(p_epoch,p_installation,p_resource,p_primary,
        p_controller,p_challenge,false);
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_verify_bound_epoch(bigint,uuid,uuid,uuid,uuid,uuid)
FROM PUBLIC, isp_app;

-- Session-bound reporting wrapper. Still ungranted: this is not proof of
-- helper persistence, supervisor lease or a real post-mutation observation.
-- The later reviewed helper integration must enforce these additional gates
-- before any runtime EXECUTE grant. CI may exercise simulated reports only.
CREATE FUNCTION isp.wireguard_report_bound_epoch(
    p_epoch bigint,p_installation uuid,p_resource uuid,p_primary uuid,
    p_controller uuid,p_challenge uuid,p_sequence bigint,p_desired_revision bigint,
    p_observed_at timestamptz,p_observed jsonb
) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    IF session_user <> 'isp_wg_agent'
    THEN RAISE EXCEPTION 'WireGuard issuer role required' USING ERRCODE='42501'; END IF;
    PERFORM isp.wireguard_epoch_require_primary();
    PERFORM 1 FROM isp.wireguard_reporting_control WHERE singleton FOR UPDATE;
    IF NOT isp.wireguard_epoch_binding_live(p_epoch,p_installation,p_resource,p_primary,
        p_controller,p_challenge,true)
    THEN RAISE EXCEPTION 'WireGuard report session binding unavailable' USING ERRCODE='55000'; END IF;
    RETURN isp.wireguard_record_observation(p_epoch,p_sequence,p_desired_revision,
        p_observed_at,p_observed);
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_report_bound_epoch(
    bigint,uuid,uuid,uuid,uuid,uuid,bigint,bigint,timestamptz,jsonb
) FROM PUBLIC, isp_app;

INSERT INTO isp.schema_version(version) VALUES (19);
