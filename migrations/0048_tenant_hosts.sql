-- Web addresses: each ISP can be reached at its own host name (oxywifi.stemic.net, or its own
-- domain). A host belongs to exactly one ISP. Platform staff add and remove them. Whether a
-- request's host is trusted is decided by the API configuration, not here.

CREATE TABLE isp.tenant_hosts (
    host text PRIMARY KEY
        CHECK (host = lower(host) AND length(host) <= 253
               AND host ~ '^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$'),
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    kind text NOT NULL CHECK (kind IN ('subdomain', 'custom')),
    created_by uuid,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX tenant_hosts_tenant_idx ON isp.tenant_hosts (tenant_id);
ALTER TABLE isp.tenant_hosts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.tenant_hosts FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_hosts_select ON isp.tenant_hosts FOR SELECT TO isp_app
    USING (isp.is_platform_staff() OR isp.is_system_worker() OR tenant_id = isp.current_tenant_id());
CREATE POLICY tenant_hosts_insert ON isp.tenant_hosts FOR INSERT TO isp_app
    WITH CHECK (isp.is_platform_staff());
CREATE POLICY tenant_hosts_delete ON isp.tenant_hosts FOR DELETE TO isp_app
    USING (isp.is_platform_staff());
GRANT SELECT, INSERT, DELETE ON isp.tenant_hosts TO isp_app;
-- The lookup function below runs as the table owner; with forced row security the owner needs a
-- policy too, and it only passes when the caller is the system worker.
CREATE POLICY tenant_hosts_lookup ON isp.tenant_hosts FOR SELECT TO isp_migrator
    USING (isp.is_system_worker());

-- Before anyone is signed in the API must turn a host name into an ISP. This returns only what the
-- public pages already show (the short name and display name) and only for a live ISP.
CREATE FUNCTION isp.tenant_for_host(p_host text)
RETURNS TABLE (tenant_id uuid, slug text, display_name text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT t.id, t.slug, t.display_name
      FROM isp.tenant_hosts h JOIN isp.tenants t ON t.id = h.tenant_id
     WHERE h.host = lower(btrim(p_host)) AND t.status = 'active'
$$;
REVOKE ALL ON FUNCTION isp.tenant_for_host(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.tenant_for_host(text) TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (48);
