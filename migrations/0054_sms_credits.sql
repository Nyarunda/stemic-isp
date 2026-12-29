-- SMS credits: a balance per ISP that platform staff top up and that each sent text uses one of.
-- Off by default (enforced = false), so no ISP stops sending until platform staff turn it on.
-- Buying credits by M-Pesa is NOT built here; staff add credits by hand after payment.

CREATE TABLE isp.sms_credit_accounts (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    balance integer NOT NULL DEFAULT 0 CHECK (balance >= 0),
    enforced boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.sms_credit_accounts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_credit_accounts FORCE ROW LEVEL SECURITY;
CREATE POLICY sms_credit_accounts_select ON isp.sms_credit_accounts FOR SELECT TO isp_app
    USING (isp.is_platform_staff() OR isp.is_system_worker() OR tenant_id = isp.current_tenant_id());
CREATE POLICY sms_credit_accounts_insert ON isp.sms_credit_accounts FOR INSERT TO isp_app
    WITH CHECK (isp.is_platform_staff());
CREATE POLICY sms_credit_accounts_update ON isp.sms_credit_accounts FOR UPDATE TO isp_app
    USING (isp.is_platform_staff() OR isp.is_system_worker())
    WITH CHECK (isp.is_platform_staff() OR isp.is_system_worker());
GRANT SELECT, INSERT ON isp.sms_credit_accounts TO isp_app;
GRANT UPDATE (balance, enforced, updated_at) ON isp.sms_credit_accounts TO isp_app;

-- Every change to a balance, never edited or removed.
CREATE TABLE isp.sms_credit_entries (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    delta integer NOT NULL CHECK (delta <> 0),
    reason text NOT NULL CHECK (reason IN ('grant', 'send')),
    created_by uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);
ALTER TABLE isp.sms_credit_entries ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_credit_entries FORCE ROW LEVEL SECURITY;
CREATE POLICY sms_credit_entries_select ON isp.sms_credit_entries FOR SELECT TO isp_app
    USING (isp.is_platform_staff() OR tenant_id = isp.current_tenant_id());
CREATE POLICY sms_credit_entries_insert ON isp.sms_credit_entries FOR INSERT TO isp_app
    WITH CHECK (isp.is_platform_staff() OR isp.is_system_worker());
GRANT SELECT, INSERT ON isp.sms_credit_entries TO isp_app;
CREATE TRIGGER sms_credit_entries_immutable BEFORE UPDATE OR DELETE ON isp.sms_credit_entries
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

INSERT INTO isp.schema_version (version) VALUES (54);
