-- Phase 8, slice 1: SMS receipts. Each ISP uses its own provider account
-- (credentials live in the encrypted secrets store as 'sms.provider', never in
-- these tables). A notice is queued in the same transaction as the payment or
-- pass it reports and sent later by a worker, so a slow or failing provider can
-- never fail a payment. Message text is kept 90 days, then blanked.

CREATE TABLE isp.sms_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    -- Off until the ISP turns it on (the platform switch must be on too).
    enabled boolean NOT NULL DEFAULT false,
    brand text NOT NULL CHECK (brand ~ '^[A-Za-z0-9 .&-]{1,20}$'),
    sender_id text CHECK (sender_id IS NULL OR sender_id ~ '^[A-Za-z0-9]{1,11}$'),
    receipts_enabled boolean NOT NULL DEFAULT true,
    passes_enabled boolean NOT NULL DEFAULT true,
    daily_cap integer NOT NULL DEFAULT 200 CHECK (daily_cap BETWEEN 1 AND 5000),
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.sms_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY sms_settings_select ON isp.sms_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY sms_settings_insert ON isp.sms_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
CREATE POLICY sms_settings_update ON isp.sms_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.sms_settings TO isp_app;
GRANT UPDATE (enabled, brand, sender_id, receipts_enabled, passes_enabled, daily_cap, updated_by, updated_at)
    ON isp.sms_settings TO isp_app;

-- A number that asked not to receive notices.
CREATE TABLE isp.sms_opt_outs (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    phone text NOT NULL CHECK (phone ~ '^\+254[17][0-9]{8}$'),
    created_by uuid REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, phone)
);
ALTER TABLE isp.sms_opt_outs ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_opt_outs FORCE ROW LEVEL SECURITY;
CREATE POLICY sms_opt_outs_all ON isp.sms_opt_outs FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, DELETE ON isp.sms_opt_outs TO isp_app;

CREATE TABLE isp.sms_notices (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    kind text NOT NULL CHECK (kind IN ('payment_receipt', 'hotspot_pass', 'test')),
    -- The payment, order or voucher this reports: one notice per event and kind.
    event_ref text NOT NULL CHECK (length(event_ref) BETWEEN 1 AND 80),
    phone text NOT NULL CHECK (phone ~ '^\+254[17][0-9]{8}$'),
    body text NOT NULL CHECK (length(body) <= 160),
    state text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sent', 'failed', 'skipped')),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 10),
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    -- A short code (for example 'provider', 'no_credentials'), never message text.
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 40),
    created_at timestamptz NOT NULL DEFAULT now(),
    sent_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, kind, event_ref)
);
CREATE INDEX sms_notices_due_idx ON isp.sms_notices (next_attempt_at) WHERE state = 'queued';
CREATE INDEX sms_notices_sent_idx ON isp.sms_notices (tenant_id, sent_at) WHERE state = 'sent';
ALTER TABLE isp.sms_notices ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.sms_notices FORCE ROW LEVEL SECURITY;
-- The worker (system worker without a tenant) sees every ISP's queue.
CREATE POLICY sms_notices_select ON isp.sms_notices FOR SELECT TO isp_app
    USING (isp.is_system_worker() OR tenant_id = isp.current_tenant_id());
CREATE POLICY sms_notices_insert ON isp.sms_notices FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND state = 'queued');
CREATE POLICY sms_notices_update ON isp.sms_notices FOR UPDATE TO isp_app
    USING (isp.is_system_worker()) WITH CHECK (isp.is_system_worker());
GRANT SELECT, INSERT ON isp.sms_notices TO isp_app;
GRANT UPDATE (state, attempts, next_attempt_at, last_error, sent_at, body) ON isp.sms_notices TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (25);
