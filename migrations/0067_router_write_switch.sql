-- Router writes, step 1: a per-router switch that is OFF by default. Nothing in Stemic writes to a router yet; every
-- future write path must check this switch AND the server-wide switch (ROUTER_WRITES_ENABLED, also off by default).
-- Only an owner, with MFA, may turn a router's switch on.

INSERT INTO isp.permissions (key, description) VALUES
    ('routers.writes', 'Allow or stop Stemic writing changes to a router');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES ('owner', 'routers.writes');

CREATE TABLE isp.router_write_switch (
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    enabled boolean NOT NULL DEFAULT false,
    changed_by uuid NOT NULL REFERENCES isp.users (id),
    changed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, router_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id)
);
ALTER TABLE isp.router_write_switch ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_write_switch FORCE ROW LEVEL SECURITY;
CREATE POLICY router_write_switch_select ON isp.router_write_switch FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY router_write_switch_insert ON isp.router_write_switch FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND changed_by = isp.current_user_id());
CREATE POLICY router_write_switch_update ON isp.router_write_switch FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND changed_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.router_write_switch TO isp_app;
GRANT UPDATE (enabled, changed_by, changed_at) ON isp.router_write_switch TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (67);
