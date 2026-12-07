-- Phase 3D.2B.4. Evidence only. No reporting/epoch grants or activation.
CREATE TABLE isp.wireguard_desired_revision (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
INSERT INTO isp.wireguard_desired_revision DEFAULT VALUES;
REVOKE ALL ON isp.wireguard_desired_revision FROM PUBLIC, isp_app;

CREATE TABLE isp.wireguard_reporting_control (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    reporting_enabled boolean NOT NULL DEFAULT false,
    current_epoch bigint NOT NULL DEFAULT 0 CHECK (current_epoch >= 0),
    epoch_issued boolean NOT NULL DEFAULT false,
    last_observation_sequence bigint NOT NULL DEFAULT 0 CHECK (last_observation_sequence >= 0),
    reported_revision bigint CHECK (reported_revision > 0),
    observed_at timestamptz,
    verified_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (NOT epoch_issued OR (reporting_enabled AND current_epoch > 0)),
    CHECK (
        (last_observation_sequence = 0 AND reported_revision IS NULL
            AND observed_at IS NULL AND verified_at IS NULL)
        OR (last_observation_sequence > 0 AND current_epoch > 0
            AND reported_revision IS NOT NULL AND observed_at IS NOT NULL
            AND verified_at IS NOT NULL AND observed_at <= verified_at)
    )
);
INSERT INTO isp.wireguard_reporting_control DEFAULT VALUES;
REVOKE ALL ON isp.wireguard_reporting_control FROM PUBLIC, isp_app;

ALTER TABLE isp.wireguard_peers ADD CONSTRAINT wireguard_peer_generation
    UNIQUE (tenant_id,id,router_id);
CREATE TABLE isp.wireguard_applied_state (
    tenant_id uuid NOT NULL,
    peer_id uuid NOT NULL,
    router_id uuid NOT NULL,
    epoch bigint NOT NULL CHECK (epoch > 0),
    present boolean NOT NULL,
    configuration_matches boolean NOT NULL CHECK (NOT configuration_matches OR present),
    changed_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id,peer_id),
    FOREIGN KEY (tenant_id,peer_id,router_id)
        REFERENCES isp.wireguard_peers(tenant_id,id,router_id)
);
CREATE INDEX wireguard_applied_router_idx ON isp.wireguard_applied_state(tenant_id,router_id);
ALTER TABLE isp.wireguard_applied_state ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.wireguard_applied_state FORCE ROW LEVEL SECURITY;
REVOKE ALL ON isp.wireguard_applied_state FROM PUBLIC, isp_app;
GRANT SELECT ON isp.wireguard_applied_state TO isp_app;
CREATE POLICY wireguard_applied_tenant_read ON isp.wireguard_applied_state
    FOR SELECT TO isp_app USING (tenant_id=isp.current_tenant_id());
CREATE POLICY wireguard_applied_worker_read ON isp.wireguard_applied_state
    FOR SELECT TO isp_migrator USING (isp.is_system_worker());
CREATE POLICY wireguard_applied_worker_insert ON isp.wireguard_applied_state
    FOR INSERT TO isp_migrator WITH CHECK (isp.is_system_worker());
CREATE POLICY wireguard_applied_worker_update ON isp.wireguard_applied_state
    FOR UPDATE TO isp_migrator USING (isp.is_system_worker()) WITH CHECK (isp.is_system_worker());
CREATE POLICY wireguard_desired_peer_read ON isp.wireguard_peers
    FOR SELECT TO isp_migrator USING (isp.is_system_worker());
CREATE POLICY wireguard_desired_router_read ON isp.routers
    FOR SELECT TO isp_migrator USING (isp.is_system_worker());
CREATE POLICY wireguard_desired_tenant_read ON isp.tenants
    FOR SELECT TO isp_migrator USING (isp.is_system_worker());

-- Writers take allocator before target rows/revision, including rotation
-- (revoke first, then insert). Metadata updates do not take this lock.
CREATE FUNCTION isp.wireguard_serialize_desired() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    PERFORM 1 FROM isp.wireguard_allocator WHERE singleton FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'missing WireGuard allocator'; END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_serialize_desired() FROM PUBLIC, isp_app;
CREATE TRIGGER wireguard_serialize_peer_writes
BEFORE INSERT OR UPDATE ON isp.wireguard_peers
FOR EACH STATEMENT EXECUTE FUNCTION isp.wireguard_serialize_desired();
CREATE TRIGGER wireguard_serialize_tenant_status
BEFORE UPDATE OF status ON isp.tenants
FOR EACH STATEMENT EXECUTE FUNCTION isp.wireguard_serialize_desired();
CREATE TRIGGER wireguard_serialize_retirement
BEFORE UPDATE OF retired_at ON isp.routers
FOR EACH STATEMENT EXECUTE FUNCTION isp.wireguard_serialize_desired();

CREATE FUNCTION isp.wireguard_bump_revision() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    UPDATE isp.wireguard_desired_revision
       SET revision=revision+1, updated_at=clock_timestamp() WHERE singleton;
    IF NOT FOUND THEN RAISE EXCEPTION 'missing WireGuard revision'; END IF;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_bump_revision() FROM PUBLIC, isp_app;

CREATE FUNCTION isp.wireguard_peer_insert_revision() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM new_peers) THEN
        PERFORM isp.wireguard_bump_revision();
    END IF;
    RETURN NULL;
END
$$;
CREATE FUNCTION isp.wireguard_peer_update_revision() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM old_peers o JOIN new_peers n USING (tenant_id,id)
        WHERE o.revoked_at IS DISTINCT FROM n.revoked_at
    ) THEN PERFORM isp.wireguard_bump_revision(); END IF;
    RETURN NULL;
END
$$;
CREATE FUNCTION isp.wireguard_tenant_update_revision() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM old_tenants o JOIN new_tenants n USING (id)
        WHERE (o.status='active') IS DISTINCT FROM (n.status='active')
    ) THEN PERFORM isp.wireguard_bump_revision(); END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_peer_insert_revision() FROM PUBLIC, isp_app;
REVOKE ALL ON FUNCTION isp.wireguard_peer_update_revision() FROM PUBLIC, isp_app;
REVOKE ALL ON FUNCTION isp.wireguard_tenant_update_revision() FROM PUBLIC, isp_app;
CREATE TRIGGER wireguard_peer_insert_revision
AFTER INSERT ON isp.wireguard_peers REFERENCING NEW TABLE AS new_peers
FOR EACH STATEMENT EXECUTE FUNCTION isp.wireguard_peer_insert_revision();
CREATE TRIGGER wireguard_peer_update_revision
AFTER UPDATE ON isp.wireguard_peers REFERENCING OLD TABLE AS old_peers NEW TABLE AS new_peers
FOR EACH STATEMENT EXECUTE FUNCTION isp.wireguard_peer_update_revision();
CREATE TRIGGER wireguard_tenant_update_revision
AFTER UPDATE ON isp.tenants REFERENCING OLD TABLE AS old_tenants NEW TABLE AS new_tenants
FOR EACH STATEMENT EXECUTE FUNCTION isp.wireguard_tenant_update_revision();

-- Immutable generation binding, including privileged ordinary DML.
CREATE FUNCTION isp.wireguard_guard_peer() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
BEGIN
    IF (NEW.tenant_id,NEW.id,NEW.router_id,NEW.public_key,NEW.tunnel_ip)
        IS DISTINCT FROM (OLD.tenant_id,OLD.id,OLD.router_id,OLD.public_key,OLD.tunnel_ip)
        OR (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at)
    THEN RAISE EXCEPTION 'WireGuard generation is immutable' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END
$$;
CREATE FUNCTION isp.wireguard_guard_retirement() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
BEGIN
    IF OLD.retired_at IS NOT NULL AND NEW.retired_at IS DISTINCT FROM OLD.retired_at
    THEN RAISE EXCEPTION 'retired router cannot be restored' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_guard_peer() FROM PUBLIC, isp_app;
REVOKE ALL ON FUNCTION isp.wireguard_guard_retirement() FROM PUBLIC, isp_app;
CREATE TRIGGER wireguard_guard_peer BEFORE UPDATE ON isp.wireguard_peers
FOR EACH ROW EXECUTE FUNCTION isp.wireguard_guard_peer();
CREATE TRIGGER wireguard_peer_no_delete BEFORE DELETE ON isp.wireguard_peers
FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wireguard_peer_no_truncate BEFORE TRUNCATE ON isp.wireguard_peers
FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wireguard_guard_retirement BEFORE UPDATE OF retired_at ON isp.routers
FOR EACH ROW EXECUTE FUNCTION isp.wireguard_guard_retirement();

-- One authoritative desired predicate, not exposed to runtime roles.
CREATE FUNCTION isp.wireguard_desired_peers()
RETURNS TABLE (tenant_id uuid, peer_id uuid, router_id uuid, public_key bytea, tunnel_ip inet)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,isp
SET app.system_worker='on' AS $$
    SELECT p.tenant_id,p.id,p.router_id,p.public_key,p.tunnel_ip
    FROM isp.wireguard_peers p
    JOIN isp.routers r ON r.tenant_id=p.tenant_id AND r.id=p.router_id
    JOIN isp.tenants t ON t.id=p.tenant_id
    WHERE p.revoked_at IS NULL AND r.retired_at IS NULL AND t.status='active'
$$;
REVOKE ALL ON FUNCTION isp.wireguard_desired_peers() FROM PUBLIC, isp_app;
CREATE FUNCTION isp.wireguard_desired_snapshot() RETURNS jsonb
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE v_revision bigint; v_count bigint; v_peers jsonb;
BEGIN
    SELECT d.revision, p.n, p.peers INTO STRICT v_revision,v_count,v_peers
    FROM isp.wireguard_desired_revision d
    CROSS JOIN LATERAL (
        SELECT count(*) AS n, coalesce(jsonb_agg(jsonb_build_object(
            'public_key',encode(w.public_key,'base64'),'tunnel_ip',host(w.tunnel_ip))
            ORDER BY w.public_key),'[]'::jsonb) AS peers
        FROM isp.wireguard_desired_peers() w
    ) p WHERE d.singleton;
    IF v_count > 65533 THEN RAISE EXCEPTION 'desired snapshot too large'; END IF;
    RETURN jsonb_build_object('revision',v_revision,'peers',v_peers);
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_desired_snapshot() FROM PUBLIC, isp_app;

-- Operator enable/disable and epoch issuance are separate. No grants to
-- any runtime account. Trusted owners can still change DDL; not fencing.
CREATE FUNCTION isp.wireguard_guard_control() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
BEGIN
    IF NEW.singleton IS DISTINCT FROM OLD.singleton OR NEW.current_epoch < OLD.current_epoch
    THEN RAISE EXCEPTION 'invalid WireGuard control transition' USING ERRCODE='23514'; END IF;
    IF NEW.reporting_enabled IS DISTINCT FROM OLD.reporting_enabled THEN
        IF (NEW.current_epoch,NEW.last_observation_sequence,NEW.reported_revision,
            NEW.observed_at,NEW.verified_at)
            IS DISTINCT FROM (OLD.current_epoch,OLD.last_observation_sequence,
                OLD.reported_revision,OLD.observed_at,OLD.verified_at)
        THEN RAISE EXCEPTION 'enable and epoch issuance must be separate' USING ERRCODE='23514'; END IF;
        NEW.epoch_issued := false;
    ELSIF NEW.current_epoch <> OLD.current_epoch THEN
        IF NEW.current_epoch-OLD.current_epoch <> 1 OR NOT NEW.reporting_enabled
            OR NOT NEW.epoch_issued OR NEW.last_observation_sequence <> 0
            OR NEW.reported_revision IS NOT NULL OR NEW.observed_at IS NOT NULL
            OR NEW.verified_at IS NOT NULL
        THEN RAISE EXCEPTION 'invalid WireGuard epoch issuance' USING ERRCODE='23514'; END IF;
    ELSE
        IF NEW.epoch_issued IS DISTINCT FROM OLD.epoch_issued
            OR NEW.last_observation_sequence < OLD.last_observation_sequence
            OR (NEW.last_observation_sequence > OLD.last_observation_sequence
                AND (NOT NEW.reporting_enabled OR NOT NEW.epoch_issued
                     OR NEW.observed_at < OLD.observed_at))
            OR (NEW.last_observation_sequence = OLD.last_observation_sequence
                AND (NEW.reported_revision,NEW.observed_at,NEW.verified_at)
                    IS DISTINCT FROM (OLD.reported_revision,OLD.observed_at,OLD.verified_at))
        THEN RAISE EXCEPTION 'invalid WireGuard report transition' USING ERRCODE='23514'; END IF;
    END IF;
    NEW.updated_at := clock_timestamp();
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_guard_control() FROM PUBLIC, isp_app;
CREATE TRIGGER wireguard_guard_control BEFORE UPDATE ON isp.wireguard_reporting_control
FOR EACH ROW EXECUTE FUNCTION isp.wireguard_guard_control();
CREATE TRIGGER wireguard_control_no_delete BEFORE DELETE ON isp.wireguard_reporting_control
FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wireguard_control_no_truncate BEFORE TRUNCATE ON isp.wireguard_reporting_control
FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

CREATE FUNCTION isp.wireguard_audit_control() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
BEGIN
    INSERT INTO isp.audit_log(tenant_id,actor_user_id,acting_as_platform,action,outcome,
                              target_type,target_id,details)
    VALUES(NULL,NULL,true,'wireguard.control_changed','success',
        'wireguard_reporting_control','singleton',
        jsonb_build_object('session_user',session_user,
            'old',to_jsonb(OLD)-'singleton'-'updated_at',
            'new',to_jsonb(NEW)-'singleton'-'updated_at'));
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_audit_control() FROM PUBLIC, isp_app;
CREATE TRIGGER wireguard_audit_control AFTER UPDATE ON isp.wireguard_reporting_control
FOR EACH ROW WHEN (OLD.reporting_enabled IS DISTINCT FROM NEW.reporting_enabled
                   OR OLD.current_epoch IS DISTINCT FROM NEW.current_epoch)
EXECUTE FUNCTION isp.wireguard_audit_control();

CREATE FUNCTION isp.wireguard_begin_epoch() RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE v_epoch bigint;
BEGIN
    UPDATE isp.wireguard_reporting_control
       SET current_epoch=current_epoch+1,epoch_issued=true,last_observation_sequence=0,
           reported_revision=NULL,observed_at=NULL,verified_at=NULL
     WHERE singleton AND reporting_enabled RETURNING current_epoch INTO v_epoch;
    IF NOT FOUND THEN RAISE EXCEPTION 'WireGuard reporting disabled' USING ERRCODE='55000'; END IF;
    RETURN v_epoch;
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_begin_epoch() FROM PUBLIC, isp_app;

-- A complete trusted observation, never a dry-run preview. Caller must
-- use READ COMMITTED. No revision/allocator locks on this path.
CREATE FUNCTION isp.wireguard_record_observation(
    p_epoch bigint,p_sequence bigint,p_desired_revision bigint,
    p_observed_at timestamptz,p_observed jsonb
) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp
SET app.system_worker='on' AS $$
DECLARE
    ctl isp.wireguard_reporting_control%ROWTYPE;
    v_now timestamptz;
    v_revision bigint;
    v_known_present bigint;
    v_known_absent bigint;
    v_unknown_present bigint;
    v_changed bigint;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed'
    THEN RAISE EXCEPTION 'observation requires READ COMMITTED' USING ERRCODE='25000'; END IF;
    SELECT * INTO STRICT ctl FROM isp.wireguard_reporting_control WHERE singleton FOR UPDATE;
    IF NOT ctl.reporting_enabled OR NOT ctl.epoch_issued
        OR p_epoch IS NULL OR p_epoch<=0 OR p_epoch<>ctl.current_epoch
        OR p_sequence IS NULL OR p_sequence<=ctl.last_observation_sequence
        OR p_desired_revision IS NULL OR p_desired_revision<=0
    THEN RAISE EXCEPTION 'observation not authorized or stale' USING ERRCODE='55000'; END IF;
    v_now := clock_timestamp();
    IF p_observed_at IS NULL OR p_observed_at>v_now OR p_observed_at<v_now-interval '30 seconds'
        OR (ctl.observed_at IS NOT NULL AND p_observed_at<ctl.observed_at)
    THEN RAISE EXCEPTION 'stale observation time' USING ERRCODE='22023'; END IF;
    IF p_observed IS NULL OR jsonb_typeof(p_observed)<>'array'
        OR octet_length(p_observed::text)>16*1024*1024
    THEN RAISE EXCEPTION 'invalid observation payload' USING ERRCODE='22023'; END IF;
    IF jsonb_array_length(p_observed)>65533
    THEN RAISE EXCEPTION 'too many observed peers' USING ERRCODE='22023'; END IF;

    -- Separate shape checks before functions that assume array/object type.
    IF EXISTS (SELECT 1 FROM jsonb_array_elements(p_observed) e(v)
        WHERE jsonb_typeof(v)<>'object')
    THEN RAISE EXCEPTION 'invalid observation item' USING ERRCODE='22023'; END IF;
    IF EXISTS (SELECT 1 FROM jsonb_array_elements(p_observed) e(v)
        WHERE NOT (v ? 'public_key' AND v ? 'allowed_ips')
            OR (v-'public_key'-'allowed_ips')<>'{}'::jsonb
            OR jsonb_typeof(v->'public_key') IS DISTINCT FROM 'string'
            OR jsonb_typeof(v->'allowed_ips') IS DISTINCT FROM 'array'
            OR length(v->>'public_key')<>44
            OR (v->>'public_key') !~ '^[A-Za-z0-9+/]{43}=$')
    THEN RAISE EXCEPTION 'invalid observation fields' USING ERRCODE='22023'; END IF;
    IF EXISTS (SELECT 1 FROM jsonb_array_elements(p_observed) e(v)
        WHERE jsonb_array_length(v->'allowed_ips')>64
            OR encode(decode(v->>'public_key','base64'),'base64')<>v->>'public_key'
            OR decode(v->>'public_key','base64')=decode(repeat('00',32),'hex'))
    THEN RAISE EXCEPTION 'invalid observed key or address count' USING ERRCODE='22023'; END IF;
    IF EXISTS (SELECT 1 FROM jsonb_array_elements(p_observed) e(v)
        GROUP BY v->>'public_key' HAVING count(*)>1)
    THEN RAISE EXCEPTION 'duplicate observed key' USING ERRCODE='22023'; END IF;
    IF EXISTS (SELECT 1 FROM jsonb_array_elements(p_observed) e(v)
        CROSS JOIN LATERAL jsonb_array_elements(v->'allowed_ips') a(ip)
        WHERE jsonb_typeof(ip)<>'string' OR (ip #>> '{}') !~ '^[0-9A-Fa-f:.]+/[0-9]{1,3}$'
           OR NOT pg_input_is_valid(ip #>> '{}','inet'))
    THEN RAISE EXCEPTION 'invalid observed address' USING ERRCODE='22023'; END IF;

    -- A single MVCC statement for revision/catalog and the delta write.
    -- Filter unchanged rows before INSERT; conflict guard is defensive.
    WITH rev AS MATERIALIZED (
        SELECT revision FROM isp.wireguard_desired_revision WHERE singleton
    ), observed AS MATERIALIZED (
        SELECT decode(e.v->>'public_key','base64') AS key,
            ARRAY(SELECT (a.ip #>> '{}')::inet
                FROM jsonb_array_elements(e.v->'allowed_ips') a(ip)) AS ips
        FROM jsonb_array_elements(p_observed) e(v)
    ), candidates AS MATERIALIZED (
        SELECT p.tenant_id,p.id AS peer_id,p.router_id,
            o.key IS NOT NULL AS present,
            coalesce(cardinality(o.ips)=1 AND family(o.ips[1])=4
                AND masklen(o.ips[1])=32 AND o.ips[1]=p.tunnel_ip,false) AS matches
        FROM isp.wireguard_peers p LEFT JOIN observed o ON o.key=p.public_key
    ), changed AS (
        INSERT INTO isp.wireguard_applied_state AS a
            (tenant_id,peer_id,router_id,epoch,present,configuration_matches,changed_at)
        SELECT c.tenant_id,c.peer_id,c.router_id,p_epoch,c.present,c.matches,v_now
        FROM candidates c CROSS JOIN rev
        LEFT JOIN isp.wireguard_applied_state prev
          ON prev.tenant_id=c.tenant_id AND prev.peer_id=c.peer_id
        WHERE p_desired_revision<=rev.revision
          AND (prev.epoch,prev.present,prev.configuration_matches)
            IS DISTINCT FROM (p_epoch,c.present,c.matches)
        ON CONFLICT (tenant_id,peer_id) DO UPDATE SET epoch=excluded.epoch,
            present=excluded.present,configuration_matches=excluded.configuration_matches,
            changed_at=excluded.changed_at
        WHERE (a.epoch,a.present,a.configuration_matches)
            IS DISTINCT FROM (excluded.epoch,excluded.present,excluded.configuration_matches)
        RETURNING 1
    )
    SELECT rev.revision,
        (SELECT count(*) FROM candidates WHERE present),
        (SELECT count(*) FROM candidates WHERE NOT present),
        (SELECT count(*) FROM observed)-(SELECT count(*) FROM candidates WHERE present),
        (SELECT count(*) FROM changed)
    INTO STRICT v_revision,v_known_present,v_known_absent,v_unknown_present,v_changed
    FROM rev;
    IF p_desired_revision>v_revision
    THEN RAISE EXCEPTION 'future desired revision' USING ERRCODE='22023'; END IF;
    v_now := clock_timestamp();
    IF p_observed_at>v_now OR p_observed_at<v_now-interval '30 seconds'
    THEN RAISE EXCEPTION 'observation expired during report' USING ERRCODE='22023'; END IF;
    UPDATE isp.wireguard_reporting_control SET last_observation_sequence=p_sequence,
        reported_revision=p_desired_revision,observed_at=p_observed_at,verified_at=v_now
    WHERE singleton;
    RETURN jsonb_build_object('known_present',v_known_present,'known_absent',v_known_absent,
        'unknown_present',v_unknown_present,'changed',v_changed);
END
$$;
REVOKE ALL ON FUNCTION isp.wireguard_record_observation(bigint,bigint,bigint,timestamptz,jsonb)
FROM PUBLIC, isp_app;

-- Readiness evidence only, no socket/kernel authorization. Use a fresh
-- READ COMMITTED statement; a previously started statement retains MVCC.
CREATE FUNCTION isp.wireguard_router_path_ready(p_tenant uuid,p_router uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,isp
SET app.system_worker='on' AS $$
    SELECT EXISTS (
        SELECT 1 FROM isp.wireguard_desired_peers() p
        JOIN isp.wireguard_applied_state a
          ON a.tenant_id=p.tenant_id AND a.peer_id=p.peer_id AND a.router_id=p.router_id
        CROSS JOIN isp.wireguard_reporting_control c
        CROSS JOIN isp.wireguard_desired_revision d
        WHERE p.tenant_id=p_tenant AND p.router_id=p_router
          AND c.singleton AND d.singleton AND c.reporting_enabled AND c.epoch_issued
          AND c.current_epoch>0 AND a.epoch=c.current_epoch
          AND a.present AND a.configuration_matches AND c.last_observation_sequence>0
          AND c.reported_revision=d.revision
          AND c.observed_at BETWEEN statement_timestamp()-interval '30 seconds' AND statement_timestamp()
          AND c.verified_at BETWEEN statement_timestamp()-interval '30 seconds' AND statement_timestamp()
    )
$$;
REVOKE ALL ON FUNCTION isp.wireguard_router_path_ready(uuid,uuid) FROM PUBLIC, isp_app;

INSERT INTO isp.schema_version(version) VALUES (16);
