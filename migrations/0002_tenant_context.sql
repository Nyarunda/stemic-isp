-- Robust tenant context for row-level security.
--
-- 0001 cast app.tenant_id straight to uuid inside the policy, so a malformed
-- value made every query on the table fail with an error instead of returning
-- no rows. isp.current_tenant_id() returns NULL for a missing, empty or
-- malformed value, so the policy simply matches nothing.
--
-- The function is plain SQL (inlinable, STABLE) to keep per-row cost low.
-- Tenant context must always be set transaction-locally:
--   SELECT set_config('app.tenant_id', $1, true);
-- A session-level setting (is_local = false) would persist on a pooled
-- connection and leak into the next request.
-- (SQLx wraps this migration in a transaction.)

CREATE FUNCTION isp.current_tenant_id()
RETURNS uuid
LANGUAGE sql
STABLE
PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN setting ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        THEN setting::uuid
    END
    FROM (SELECT pg_catalog.current_setting('app.tenant_id', true) AS setting) AS context
$$;

REVOKE ALL ON FUNCTION isp.current_tenant_id() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.current_tenant_id() TO isp_app;

DROP POLICY tenant_read ON isp.tenants;
CREATE POLICY tenant_read ON isp.tenants FOR SELECT TO isp_app
    USING (id = isp.current_tenant_id());

INSERT INTO isp.schema_version (version) VALUES (2);
