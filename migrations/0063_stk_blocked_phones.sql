-- Blocked M-Pesa prompt numbers: an ISP can stop the hotspot portal from sending a payment prompt to a phone
-- number (someone who keeps triggering prompts for other people, or a number reported as abused). The block
-- only stops new prompts to that number; payments already made, and paying by paybill, are unaffected.

CREATE TABLE isp.stk_blocked_phones (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    phone text NOT NULL CHECK (phone ~ '^\+[1-9][0-9]{7,14}$'),
    reason text NOT NULL DEFAULT '' CHECK (length(reason) <= 200),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, phone)
);
ALTER TABLE isp.stk_blocked_phones ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.stk_blocked_phones FORCE ROW LEVEL SECURITY;
CREATE POLICY stk_blocked_select ON isp.stk_blocked_phones FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY stk_blocked_insert ON isp.stk_blocked_phones FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY stk_blocked_delete ON isp.stk_blocked_phones FOR DELETE TO isp_app
    USING (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, DELETE ON isp.stk_blocked_phones TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (63);
