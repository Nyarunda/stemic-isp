-- Read-only manager: latest redacted observation only, never an access grant.
CREATE TABLE isp.router_observations (
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    observation_id uuid NOT NULL,
    router_revision bigint NOT NULL CHECK (router_revision > 0),
    -- In 0012 the same revision covers metadata, endpoint, pin and credentials.
    trust_revision bigint NOT NULL CHECK (trust_revision = router_revision),
    captured_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL CHECK (expires_at = captured_at + interval '2 minutes'),
    complete boolean NOT NULL,
    result text NOT NULL CHECK (result IN (
        'ok', 'blocked', 'tls', 'authentication', 'timeout', 'invalid_reply', 'unavailable'
    )),
    cpu_percent smallint CHECK (cpu_percent BETWEEN 0 AND 100),
    memory_percent smallint CHECK (memory_percent BETWEEN 0 AND 100),
    version_major integer CHECK (version_major BETWEEN 0 AND 65535),
    version_minor integer CHECK (version_minor BETWEEN 0 AND 65535),
    version_patch integer CHECK (version_patch BETWEEN 0 AND 65535),
    interface_count integer CHECK (interface_count BETWEEN 0 AND 256),
    package_count integer CHECK (package_count BETWEEN 0 AND 256),
    PRIMARY KEY (tenant_id, router_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers(tenant_id, id),
    CHECK (complete = (result = 'ok')),
    CHECK (
        (complete AND num_nonnulls(cpu_percent, memory_percent, version_major,
            version_minor, version_patch, interface_count, package_count) = 7)
        OR
        (NOT complete AND num_nonnulls(cpu_percent, memory_percent, version_major,
            version_minor, version_patch, interface_count, package_count) = 0)
    )
);
-- One row per router bounds retention even without a cleanup daemon.
-- Expired rows retain only the latest redacted result, never count as healthy.
ALTER TABLE isp.router_observations ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_observations FORCE ROW LEVEL SECURITY;
CREATE POLICY router_observations_select ON isp.router_observations FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY router_observations_insert ON isp.router_observations FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY router_observations_update ON isp.router_observations FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.router_observations TO isp_app;
GRANT UPDATE (observation_id, router_revision, trust_revision, captured_at, expires_at,
    complete, result, cpu_percent, memory_percent, version_major, version_minor,
    version_patch, interface_count, package_count) ON isp.router_observations TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (21);
