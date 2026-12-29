-- SMS campaigns: a staff-written message sent once to a chosen group, plus saved templates.
-- Campaign texts are queued as ordinary notices (kind 'campaign'), so the ISP's SMS switch, the
-- opt-out list, the daily cap, quiet hours (8am-8pm) and the provider login all apply as usual.

CREATE TABLE isp.sms_templates (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 60),
    body text NOT NULL CHECK (length(btrim(body)) BETWEEN 1 AND 160),
    created_by uuid REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);
ALTER TABLE isp.sms_templates ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_templates FORCE ROW LEVEL SECURITY;
CREATE POLICY sms_templates_all ON isp.sms_templates FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, DELETE ON isp.sms_templates TO isp_app;

CREATE TABLE isp.sms_campaigns (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 60),
    body text NOT NULL CHECK (length(btrim(body)) BETWEEN 1 AND 160),
    audience text NOT NULL CHECK (audience IN ('all_customers', 'hotspot_buyers')),
    recipients integer NOT NULL CHECK (recipients >= 0),
    created_by uuid REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);
ALTER TABLE isp.sms_campaigns ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_campaigns FORCE ROW LEVEL SECURITY;
CREATE POLICY sms_campaigns_select ON isp.sms_campaigns FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY sms_campaigns_insert ON isp.sms_campaigns FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.sms_campaigns TO isp_app;

ALTER TABLE isp.sms_notices DROP CONSTRAINT sms_notices_kind_check;
ALTER TABLE isp.sms_notices ADD CONSTRAINT sms_notices_kind_check CHECK (kind IN (
    'payment_receipt', 'hotspot_pass', 'test',
    'invoice_due', 'invoice_overdue', 'subscription_expiry', 'mpesa_alert',
    'ticket_escalation', 'network_alert', 'campaign'));

INSERT INTO isp.schema_version (version) VALUES (52);
