-- Pay-later promises: staff record that a customer has promised to pay by a date. While the promise stands,
-- the renewal clock does not suspend the customer for non-payment. It never touches service speed, invoices
-- or money. Cancelling a promise (or letting its date pass) puts the normal rules back.

CREATE TABLE isp.payment_promises (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    customer_id uuid NOT NULL,
    promised_on date NOT NULL,
    note text NOT NULL DEFAULT '' CHECK (length(note) <= 200),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'cancelled', 'lapsed')),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    cancelled_by uuid REFERENCES isp.users (id),
    cancelled_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    CONSTRAINT payment_promises_cancelled_consistent CHECK ((status = 'cancelled') = (cancelled_at IS NOT NULL))
);
-- A promise whose date has passed is marked 'lapsed' when the next one is recorded.
-- One standing promise per customer.
CREATE UNIQUE INDEX payment_promises_one_active ON isp.payment_promises (tenant_id, customer_id) WHERE status = 'active';
CREATE INDEX payment_promises_customer_idx ON isp.payment_promises (tenant_id, customer_id, created_at DESC);
ALTER TABLE isp.payment_promises ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.payment_promises FORCE ROW LEVEL SECURITY;
CREATE POLICY payment_promises_select ON isp.payment_promises FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY payment_promises_insert ON isp.payment_promises FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY payment_promises_update ON isp.payment_promises FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND status = 'active')
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.payment_promises TO isp_app;
-- Only cancelling changes a promise; to change the date, cancel it and record a new one.
GRANT UPDATE (status, cancelled_by, cancelled_at) ON isp.payment_promises TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (62);
