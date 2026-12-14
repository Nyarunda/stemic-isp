-- Instant disconnects (RADIUS Disconnect-Request). Where to send them per router, and a queue of
-- requests. Nothing is sent unless the operator starts the worker (RADIUS_DISCONNECT_WORKER=1).
-- The shared secret is NOT stored here: it is sealed in isp.secrets as radius.coa.<router id>.

ALTER TABLE isp.radius_sessions ADD COLUMN router_id uuid;

CREATE TABLE isp.router_coa (
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    host text NOT NULL CHECK (host ~ '^[0-9]{1,3}(\.[0-9]{1,3}){3}$'),
    port integer NOT NULL DEFAULT 3799 CHECK (port BETWEEN 1 AND 65535),
    enabled boolean NOT NULL DEFAULT true,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, router_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id)
);
ALTER TABLE isp.router_coa ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_coa FORCE ROW LEVEL SECURITY;
CREATE POLICY router_coa_all ON isp.router_coa FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, UPDATE (host, port, enabled, updated_at) ON isp.router_coa TO isp_app;

CREATE TABLE isp.radius_disconnects (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    router_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    session_id text NOT NULL CHECK (length(session_id) BETWEEN 1 AND 64),
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'acked', 'refused', 'failed', 'no_target')),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    requested_by uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id)
);
CREATE INDEX radius_disconnects_pending_idx ON isp.radius_disconnects (created_at) WHERE state = 'pending';
ALTER TABLE isp.radius_disconnects ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.radius_disconnects FORCE ROW LEVEL SECURITY;
CREATE POLICY radius_disconnects_select ON isp.radius_disconnects FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_system_worker());
CREATE POLICY radius_disconnects_insert ON isp.radius_disconnects FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY radius_disconnects_update ON isp.radius_disconnects FOR UPDATE TO isp_app
    USING (isp.is_system_worker()) WITH CHECK (isp.is_system_worker());
GRANT SELECT, INSERT ON isp.radius_disconnects TO isp_app;
GRANT UPDATE (state, attempts, updated_at) ON isp.radius_disconnects TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (47);
