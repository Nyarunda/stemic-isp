-- Keep the last successful observation separately from the latest attempt.
CREATE TABLE isp.router_last_good_observations
    (LIKE isp.router_observations INCLUDING ALL);
ALTER TABLE isp.router_last_good_observations
    ADD FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers(tenant_id, id),
    ADD CHECK (complete AND result = 'ok');

-- FORCE RLS on the old table also applies to the schema owner. Give the
-- migrator a temporary read policy for this one transactional backfill.
CREATE POLICY router_observations_backfill ON isp.router_observations
    FOR SELECT TO isp_migrator USING (true);
INSERT INTO isp.router_last_good_observations
    SELECT * FROM isp.router_observations WHERE complete;
DROP POLICY router_observations_backfill ON isp.router_observations;

ALTER TABLE isp.router_last_good_observations ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_last_good_observations FORCE ROW LEVEL SECURITY;
CREATE POLICY router_good_select ON isp.router_last_good_observations FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY router_good_insert ON isp.router_last_good_observations FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY router_good_update ON isp.router_last_good_observations FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.router_last_good_observations TO isp_app;
GRANT UPDATE (observation_id, router_revision, trust_revision, captured_at, expires_at,
    complete, result, cpu_percent, memory_percent, version_major, version_minor,
    version_patch, interface_count, package_count) ON isp.router_last_good_observations TO isp_app;

-- At most eight installation-wide claims, including across API replicas.
-- No runtime table access. Only narrow tenant-bound definer functions
-- may claim or consume a lease. No credential, pin or observation here.
CREATE TABLE isp.router_read_claims (
    slot smallint PRIMARY KEY CHECK (slot BETWEEN 1 AND 8),
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    claim_id uuid NOT NULL UNIQUE,
    claimed_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL CHECK (expires_at = claimed_at + interval '45 seconds'),
    UNIQUE (tenant_id, router_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers(tenant_id, id)
);
ALTER TABLE isp.router_read_claims ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_read_claims FORCE ROW LEVEL SECURITY;
CREATE POLICY router_claims_owner ON isp.router_read_claims
    FOR ALL TO isp_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON isp.router_read_claims FROM PUBLIC, isp_app;

CREATE FUNCTION isp.router_read_claim(p_router uuid, p_claim uuid)
RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_now timestamptz;
    v_slot smallint;
BEGIN
    IF v_tenant IS NULL OR p_router IS NULL OR p_claim IS NULL THEN
        RAISE EXCEPTION 'router claim scope required' USING ERRCODE = '42501';
    END IF;
    -- Serialize allocation/expiry cleanup, only for the short claim tx.
    -- This is not a session lock and is never held during network I/O.
    -- The application sets a short lock/statement timeout; avoid shedding
    -- unrelated devices just because another claim is being committed.
    PERFORM pg_advisory_xact_lock(1398035021, 22);
    v_now := clock_timestamp();
    DELETE FROM isp.router_read_claims WHERE expires_at <= v_now;
    IF EXISTS (SELECT 1 FROM isp.router_read_claims
               WHERE tenant_id = v_tenant AND router_id = p_router) THEN
        RETURN 'device_busy';
    END IF;
    SELECT s.n INTO v_slot FROM generate_series(1, 8) AS s(n)
        WHERE NOT EXISTS (SELECT 1 FROM isp.router_read_claims c WHERE c.slot = s.n)
        ORDER BY s.n LIMIT 1;
    IF v_slot IS NULL THEN RETURN 'global_busy'; END IF;
    INSERT INTO isp.router_read_claims (slot, tenant_id, router_id, claim_id, claimed_at, expires_at)
        VALUES (v_slot, v_tenant, p_router, p_claim, v_now, v_now + interval '45 seconds');
    RETURN 'claimed';
END
$$;
REVOKE ALL ON FUNCTION isp.router_read_claim(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.router_read_claim(uuid, uuid) TO isp_app;

-- Consume only the exact still-live lease. This deletion is committed in
-- the same short transaction as final validation and result publication.
-- An expired or replaced claim cannot publish or delete its successor.
CREATE FUNCTION isp.router_read_finish(p_router uuid, p_claim uuid)
RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF isp.current_tenant_id() IS NULL OR p_router IS NULL OR p_claim IS NULL THEN
        RAISE EXCEPTION 'router claim scope required' USING ERRCODE = '42501';
    END IF;
    DELETE FROM isp.router_read_claims
        WHERE tenant_id = isp.current_tenant_id() AND router_id = p_router
          AND claim_id = p_claim AND expires_at > clock_timestamp();
    RETURN FOUND;
END
$$;
REVOKE ALL ON FUNCTION isp.router_read_finish(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.router_read_finish(uuid, uuid) TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (22);
