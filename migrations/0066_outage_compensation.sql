-- Outage compensation: staff credit the wallets of customers affected by an outage, in one reviewed step.
-- Each credit is an ordinary wallet adjustment (same ledger entry, finance limit and settlement), so money moves
-- through one path only. These tables record why, who and which customers; they are never edited.

CREATE TABLE isp.compensations (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 3 AND 200),
    scope_kind text NOT NULL CHECK (scope_kind IN ('site', 'plan', 'customers')),
    -- The site name or plan id; empty for a hand-picked list.
    scope_value text NOT NULL DEFAULT '' CHECK (length(scope_value) <= 200),
    amount_minor bigint NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000),
    customers_count integer NOT NULL CHECK (customers_count BETWEEN 1 AND 500),
    total_minor bigint NOT NULL CHECK (total_minor = amount_minor * customers_count),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 8 AND 80),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key)
);
CREATE TABLE isp.compensation_credits (
    tenant_id uuid NOT NULL,
    compensation_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    adjustment_id uuid NOT NULL,
    -- A customer is credited at most once per compensation, whatever happens on retry.
    PRIMARY KEY (tenant_id, compensation_id, customer_id),
    FOREIGN KEY (tenant_id, compensation_id) REFERENCES isp.compensations (tenant_id, id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, adjustment_id) REFERENCES isp.wallet_adjustments (tenant_id, id)
);
CREATE INDEX compensation_credits_customer_idx ON isp.compensation_credits (tenant_id, customer_id);

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['compensations', 'compensation_credits'] LOOP
        EXECUTE format('ALTER TABLE isp.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE isp.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY %I ON isp.%I FOR SELECT TO isp_app USING (tenant_id = isp.current_tenant_id())', t || '_select', t);
        EXECUTE format('GRANT SELECT, INSERT ON isp.%I TO isp_app', t);
        EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE OR DELETE ON isp.%I FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation()', t || '_append_only', t);
    END LOOP;
END $$;
CREATE POLICY compensations_insert ON isp.compensations FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY compensation_credits_insert ON isp.compensation_credits FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());

INSERT INTO isp.schema_version(version) VALUES (66);
