-- Sandbox STK requests attach to immutable-price hotspot orders.
-- Full phone remains only in the existing order; this table stores a hint.
CREATE TABLE isp.mpesa_stk_requests (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL,
    amount_minor bigint NOT NULL CHECK (amount_minor > 0 AND amount_minor % 100 = 0),
    phone_hint text NOT NULL CHECK (phone_hint ~ '^[0-9]{4}$'),
    shortcode text NOT NULL CHECK (shortcode ~ '^[0-9]{5,7}$'),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 8 AND 64),
    state text NOT NULL DEFAULT 'created'
        CHECK (state IN ('created', 'sent', 'answered', 'expired', 'failed')),
    checkout_request_id text CHECK (checkout_request_id ~ '^[A-Za-z0-9_-]{1,128}$'),
    account_reference text GENERATED ALWAYS AS (left(replace(id::text, '-', ''), 12)) STORED,
    receipt_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '5 minutes',
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    UNIQUE (tenant_id, account_reference),
    UNIQUE (tenant_id, checkout_request_id),
    UNIQUE (tenant_id, receipt_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES isp.hotspot_orders(tenant_id, id),
    FOREIGN KEY (tenant_id, receipt_id) REFERENCES isp.mpesa_receipts(tenant_id, id),
    CHECK (expires_at > created_at)
);
CREATE UNIQUE INDEX stk_one_open_order ON isp.mpesa_stk_requests(tenant_id, order_id)
    WHERE state IN ('created', 'sent');
CREATE INDEX stk_order_history ON isp.mpesa_stk_requests(tenant_id, order_id, created_at DESC);
CREATE INDEX stk_expiry ON isp.mpesa_stk_requests(expires_at, tenant_id, id)
    WHERE state IN ('created', 'sent');
ALTER TABLE isp.mpesa_stk_requests ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_stk_requests FORCE ROW LEVEL SECURITY;
CREATE POLICY stk_read ON isp.mpesa_stk_requests FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR (isp.is_system_worker() AND isp.current_tenant_id() IS NULL));
CREATE POLICY stk_insert ON isp.mpesa_stk_requests FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker()
        AND state = 'created' AND checkout_request_id IS NULL AND receipt_id IS NULL);
CREATE POLICY stk_update ON isp.mpesa_stk_requests FOR UPDATE TO isp_app
    USING (isp.is_system_worker() AND (tenant_id = isp.current_tenant_id() OR isp.current_tenant_id() IS NULL))
    WITH CHECK (isp.is_system_worker() AND (tenant_id = isp.current_tenant_id() OR isp.current_tenant_id() IS NULL));
GRANT SELECT, INSERT ON isp.mpesa_stk_requests TO isp_app;
GRANT UPDATE (state, checkout_request_id, receipt_id, updated_at) ON isp.mpesa_stk_requests TO isp_app;
INSERT INTO isp.schema_version(version) VALUES (39);
