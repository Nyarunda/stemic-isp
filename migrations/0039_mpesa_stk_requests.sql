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
-- Simulation is not an order payment or a network entitlement.
CREATE TABLE isp.mpesa_simulated_fulfilments (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL,
    request_id uuid NOT NULL,
    receipt_id uuid NOT NULL,
    source text NOT NULL DEFAULT 'sandbox_simulated' CHECK (source = 'sandbox_simulated'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, order_id),
    UNIQUE (tenant_id, receipt_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES isp.hotspot_orders(tenant_id,id),
    FOREIGN KEY (tenant_id, request_id) REFERENCES isp.mpesa_stk_requests(tenant_id,id),
    FOREIGN KEY (tenant_id, receipt_id) REFERENCES isp.mpesa_receipts(tenant_id,id)
);
ALTER TABLE isp.mpesa_simulated_fulfilments ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_simulated_fulfilments FORCE ROW LEVEL SECURITY;
CREATE POLICY simulated_read ON isp.mpesa_simulated_fulfilments FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY simulated_insert ON isp.mpesa_simulated_fulfilments FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.mpesa_simulated_fulfilments TO isp_app;

CREATE FUNCTION isp.guard_simulated_stk() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM isp.mpesa_receipts r
        JOIN isp.mpesa_stk_requests s ON s.tenant_id=r.tenant_id AND s.receipt_id=r.id
        JOIN isp.hotspot_orders o ON (o.tenant_id,o.id)=(s.tenant_id,s.order_id)
        WHERE r.tenant_id=NEW.tenant_id AND r.id=NEW.receipt_id
          AND s.id=NEW.request_id AND o.id=NEW.order_id
          AND r.environment='sandbox' AND r.verification='verified'
          AND r.allocation='unmatched' AND s.amount_minor=r.amount_minor
          AND s.shortcode=r.shortcode AND o.gross_minor=r.amount_minor
          AND o.status='pending' AND s.state='answered'
    ) THEN
        RAISE EXCEPTION 'invalid sandbox fulfilment' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_simulated_stk() FROM PUBLIC;
CREATE TRIGGER simulated_stk_guard BEFORE INSERT ON isp.mpesa_simulated_fulfilments
    FOR EACH ROW EXECUTE FUNCTION isp.guard_simulated_stk();
CREATE TRIGGER simulated_stk_immutable BEFORE UPDATE OR DELETE ON isp.mpesa_simulated_fulfilments
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

INSERT INTO isp.schema_version(version) VALUES (39);
