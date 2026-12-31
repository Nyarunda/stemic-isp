-- Leads: people who asked about service but are not customers yet. A short follow-up list for staff.
-- Nothing here touches billing, customers or routers; "won" is only a label until staff add the customer.

CREATE TABLE isp.leads (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    phone text NOT NULL CHECK (length(phone) BETWEEN 8 AND 20),
    area text NOT NULL DEFAULT '' CHECK (length(area) <= 100),
    interest text NOT NULL DEFAULT '' CHECK (length(interest) <= 100),
    source text NOT NULL DEFAULT 'other' CHECK (source IN ('walk_in', 'referral', 'call', 'social', 'other')),
    status text NOT NULL DEFAULT 'new' CHECK (status IN ('new', 'contacted', 'visit_booked', 'won', 'lost')),
    follow_up_on date,
    note text NOT NULL DEFAULT '' CHECK (length(note) <= 300),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);
CREATE INDEX leads_status_idx ON isp.leads (tenant_id, status, created_at DESC);
ALTER TABLE isp.leads ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.leads FORCE ROW LEVEL SECURITY;
CREATE POLICY leads_select ON isp.leads FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY leads_insert ON isp.leads FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY leads_update ON isp.leads FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.leads TO isp_app;
-- Only the follow-up fields change after a lead is recorded.
GRANT UPDATE (status, follow_up_on, note, updated_at) ON isp.leads TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (71);
