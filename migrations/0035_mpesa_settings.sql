-- Phase 6C, slice 1: per-ISP M-Pesa settings. Settings only: no payment, no
-- callback and no gateway call exists yet (docs/phase-6c-mpesa-design.md).
-- Credentials (consumer key, consumer secret, passkey) live in the encrypted
-- secrets store as 'mpesa.sandbox' and 'mpesa.production', never in this table.
-- Each ISP owns its own Paybill and/or Till. The integration is off until the
-- owner turns it on, and sandbox and production are separate credentials.

CREATE TABLE isp.mpesa_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    environment text NOT NULL DEFAULT 'sandbox' CHECK (environment IN ('sandbox', 'production')),
    enabled boolean NOT NULL DEFAULT false,
    paybill_shortcode text CHECK (paybill_shortcode IS NULL OR paybill_shortcode ~ '^[0-9]{5,7}$'),
    till_number text CHECK (till_number IS NULL OR till_number ~ '^[0-9]{5,7}$'),
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now(),
    -- Cannot be on without somewhere for the money to go.
    CONSTRAINT mpesa_settings_enabled_needs_shortcode
        CHECK (NOT enabled OR paybill_shortcode IS NOT NULL OR till_number IS NOT NULL)
);
ALTER TABLE isp.mpesa_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY mpesa_settings_select ON isp.mpesa_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY mpesa_settings_insert ON isp.mpesa_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
CREATE POLICY mpesa_settings_update ON isp.mpesa_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.mpesa_settings TO isp_app;
GRANT UPDATE (environment, enabled, paybill_shortcode, till_number, updated_by, updated_at)
    ON isp.mpesa_settings TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (35);
