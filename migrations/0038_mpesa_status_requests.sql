-- Phase 6C slice 2, part B2: one row per Transaction Status question we ask
-- Safaricom about a receipt. The answer comes back on an address that carries
-- the row's own random id, so which receipt an answer belongs to never depends
-- on any field Safaricom echoes. An id answers once and then goes stale.

CREATE TABLE isp.mpesa_status_requests (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    receipt_id uuid NOT NULL,
    state text NOT NULL DEFAULT 'sent' CHECK (state IN ('sent', 'answered', 'failed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    answered_at timestamptz,
    FOREIGN KEY (tenant_id, receipt_id) REFERENCES isp.mpesa_receipts (tenant_id, id),
    CONSTRAINT mpesa_status_requests_answered_when_answered
        CHECK ((state = 'answered') = (answered_at IS NOT NULL))
);
-- A receipt has at most one open question at a time.
CREATE UNIQUE INDEX mpesa_status_requests_one_open
    ON isp.mpesa_status_requests (receipt_id) WHERE state = 'sent';
CREATE INDEX mpesa_status_requests_receipt ON isp.mpesa_status_requests (tenant_id, receipt_id, created_at);

ALTER TABLE isp.mpesa_status_requests ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_status_requests FORCE ROW LEVEL SECURITY;
CREATE POLICY mpesa_status_requests_all ON isp.mpesa_status_requests FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() OR isp.is_system_worker());
GRANT SELECT, INSERT ON isp.mpesa_status_requests TO isp_app;
GRANT UPDATE (state, answered_at) ON isp.mpesa_status_requests TO isp_app;

-- The status worker looks across ISPs for those that have M-Pesa switched on,
-- the same way the receipt worker reads receipts. Read only: the settings
-- policies for writing are unchanged.
CREATE POLICY mpesa_settings_worker_read ON isp.mpesa_settings FOR SELECT TO isp_app
    USING (isp.is_system_worker());

INSERT INTO isp.schema_version (version) VALUES (38);
