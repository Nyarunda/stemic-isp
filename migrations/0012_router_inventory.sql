-- Phase 3A-C: inventory only. Registration never initiates network I/O.
INSERT INTO isp.permissions (key, description) VALUES
    ('routers.read', 'View registered router inventory'),
    ('routers.manage', 'Register, update and retire routers'),
    ('routers.credentials', 'Set and rotate router credentials');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('owner','routers.read'), ('owner','routers.manage'), ('owner','routers.credentials'),
    ('admin','routers.read'), ('admin','routers.manage'), ('admin','routers.credentials'),
    ('technician','routers.read');

CREATE TABLE isp.routers (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL,
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 100),
    site text NOT NULL DEFAULT '' CHECK (length(site) <= 100),
    management_ip inet NOT NULL CHECK (
        family(management_ip) = 4 AND masklen(management_ip) = 32 AND (
            management_ip <<= inet '10.0.0.0/8' OR
            management_ip <<= inet '172.16.0.0/12' OR
            management_ip <<= inet '192.168.0.0/16' OR
            management_ip <<= inet '100.64.0.0/10'
        )
    ),
    api_port integer NOT NULL DEFAULT 8729 CHECK (api_port BETWEEN 1 AND 65535),
    tls_fingerprint text NOT NULL CHECK (tls_fingerprint ~ '^[0-9a-f]{64}$'),
    credential_name text NOT NULL CHECK (credential_name = 'router.' || id::text),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    retired_at timestamptz,
    created_by uuid NOT NULL REFERENCES isp.users(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id,id),
    FOREIGN KEY (tenant_id,credential_name) REFERENCES isp.secrets(tenant_id,name)
);
CREATE UNIQUE INDEX routers_live_name ON isp.routers(tenant_id,lower(name)) WHERE retired_at IS NULL;
CREATE UNIQUE INDEX routers_live_endpoint ON isp.routers(tenant_id,management_ip,api_port) WHERE retired_at IS NULL;
CREATE INDEX routers_inventory_idx ON isp.routers(tenant_id,id);
ALTER TABLE isp.routers ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.routers FORCE ROW LEVEL SECURITY;
CREATE POLICY routers_select ON isp.routers FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY routers_insert ON isp.routers FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY routers_update ON isp.routers FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND retired_at IS NULL)
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.routers TO isp_app;
GRANT UPDATE (name, site, management_ip, api_port, tls_fingerprint, revision, retired_at, updated_at)
    ON isp.routers TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (12);
