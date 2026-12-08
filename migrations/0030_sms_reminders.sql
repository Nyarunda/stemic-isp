-- Phase 8, slice 3: invoice and plan-expiry reminders. Each category has its own
-- switch (off until the ISP turns it on) and its own lead time. Reminders are
-- queued by a scan, once per invoice or expiry date (the existing unique
-- (tenant, kind, event_ref) makes a repeat scan a no-op).

ALTER TABLE isp.sms_notices DROP CONSTRAINT sms_notices_kind_check;
ALTER TABLE isp.sms_notices ADD CONSTRAINT sms_notices_kind_check CHECK (kind IN (
    'payment_receipt', 'hotspot_pass', 'test',
    'invoice_due', 'invoice_overdue', 'subscription_expiry'));

ALTER TABLE isp.sms_settings
    ADD COLUMN invoice_due_enabled boolean NOT NULL DEFAULT false,
    ADD COLUMN invoice_overdue_enabled boolean NOT NULL DEFAULT false,
    ADD COLUMN expiry_enabled boolean NOT NULL DEFAULT false,
    ADD COLUMN due_days_before integer NOT NULL DEFAULT 3 CHECK (due_days_before BETWEEN 1 AND 14),
    ADD COLUMN overdue_days_after integer NOT NULL DEFAULT 3 CHECK (overdue_days_after BETWEEN 1 AND 30),
    ADD COLUMN expiry_days_before integer NOT NULL DEFAULT 3 CHECK (expiry_days_before BETWEEN 1 AND 14);
GRANT UPDATE (invoice_due_enabled, invoice_overdue_enabled, expiry_enabled,
              due_days_before, overdue_days_after, expiry_days_before)
    ON isp.sms_settings TO isp_app;

-- The reminder scan lists the ISPs that have reminders on; like the sender, it
-- runs as the system worker. It only reads settings.
CREATE POLICY sms_settings_worker_select ON isp.sms_settings FOR SELECT TO isp_app
    USING (isp.is_system_worker());

INSERT INTO isp.schema_version (version) VALUES (30);
