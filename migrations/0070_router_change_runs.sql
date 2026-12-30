-- Router change runs, step 1: the stored preview and approval for "repair hotspot" and "change hotspot IP".
-- A run holds the wanted setup, the plan as change kinds, the snapshot it was made from (names and addresses only,
-- no secrets) and who approved. Approval is single use: previewed -> approved happens once. Nothing here sends
-- anything to a router; applying stays unbuilt until the independent lab review.

CREATE TABLE isp.router_change_runs (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('repair', 'change_ip')),
    status text NOT NULL DEFAULT 'previewed' CHECK (status IN ('previewed', 'approved', 'cancelled')),
    wanted jsonb NOT NULL,
    plan jsonb NOT NULL,
    previous_values jsonb NOT NULL,
    snapshot_hash bytea NOT NULL CHECK (length(snapshot_hash) = 32),
    plan_hash bytea NOT NULL CHECK (length(plan_hash) = 32),
    router_revision bigint NOT NULL CHECK (router_revision > 0),
    guests_online integer NOT NULL CHECK (guests_online >= 0),
    disconnects_guests boolean NOT NULL,
    blocked boolean NOT NULL,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    approved_by uuid REFERENCES isp.users (id),
    approved_at timestamptz,
    cancelled_at timestamptz,
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id),
    CHECK ((status = 'approved') = (approved_by IS NOT NULL AND approved_at IS NOT NULL)),
    CHECK (status <> 'approved' OR NOT blocked)
);
CREATE INDEX router_change_runs_router ON isp.router_change_runs (tenant_id, router_id, created_at DESC);
ALTER TABLE isp.router_change_runs ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_change_runs FORCE ROW LEVEL SECURITY;
CREATE POLICY router_change_runs_select ON isp.router_change_runs FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY router_change_runs_insert ON isp.router_change_runs FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id() AND status = 'previewed');
CREATE POLICY router_change_runs_update ON isp.router_change_runs FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND status = 'previewed')
    WITH CHECK (tenant_id = isp.current_tenant_id()
        AND (status = 'cancelled' OR approved_by = isp.current_user_id()));
GRANT SELECT, INSERT ON isp.router_change_runs TO isp_app;
GRANT UPDATE (status, approved_by, approved_at, cancelled_at) ON isp.router_change_runs TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (70);
