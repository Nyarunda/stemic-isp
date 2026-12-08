-- Disposable database at schema 17 only (billing_ci). Committed fixture plus
-- helper functions in schema "ci" used by tests/billing_concurrency.py.
\set ON_ERROR_STOP on
CREATE SCHEMA ci;
INSERT INTO isp.tenants (id, slug, display_name) VALUES ('00000000-0000-0000-0000-000000009001', 'billing-ci', 'Billing CI');
INSERT INTO isp.users (id, email, display_name, password_hash) VALUES
    ('00000000-0000-0000-0000-000000009101', 'ci-owner@example.test', 'CI Owner', '$argon2id$x');
INSERT INTO isp.memberships (tenant_id, user_id, role_key) VALUES
    ('00000000-0000-0000-0000-000000009001', '00000000-0000-0000-0000-000000009101', 'owner');
INSERT INTO isp.service_settings (tenant_id) VALUES ('00000000-0000-0000-0000-000000009001');
INSERT INTO isp.service_plans (tenant_id, id, name, kind, price_minor, period_months, down_kbps, up_kbps, created_by)
VALUES ('00000000-0000-0000-0000-000000009001', '00000000-0000-0000-0000-000000009201', 'CI plan', 'pppoe', 10000, 1, 10000, 5000,
        '00000000-0000-0000-0000-000000009101');
INSERT INTO isp.customers (tenant_id, id, account_number, name, phone, created_by)
SELECT '00000000-0000-0000-0000-000000009001', id, p || isp.luhn_check_digit(p)::text, n, ph, '00000000-0000-0000-0000-000000009101'
  FROM (VALUES ('00000000-0000-0000-0000-000000009301'::uuid, '900001', 'CI One', '+254722000001'),
               ('00000000-0000-0000-0000-000000009302'::uuid, '900002', 'CI Two', '+254722000002')) v(id, p, n, ph);

CREATE FUNCTION ci.entry(p_key text, p_lines jsonb) RETURNS uuid LANGUAGE plpgsql AS $$
DECLARE v_id uuid := gen_random_uuid(); v_line jsonb; v_no integer := 0;
BEGIN
    INSERT INTO isp.journal_entries (tenant_id, id, idempotency_key) VALUES ('00000000-0000-0000-0000-000000009001', v_id, p_key);
    FOR v_line IN SELECT * FROM jsonb_array_elements(p_lines) LOOP
        v_no := v_no + 1;
        INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor)
        SELECT a.tenant_id, v_id, v_no, a.id,
               CASE WHEN v_line->>1 = 'd' THEN (v_line->>2)::bigint ELSE 0 END,
               CASE WHEN v_line->>1 = 'c' THEN (v_line->>2)::bigint ELSE 0 END
          FROM isp.accounts a WHERE a.tenant_id = '00000000-0000-0000-0000-000000009001' AND a.code = v_line->>0;
    END LOOP;
    RETURN v_id;
END $$;

-- One whole transaction: pay, then hold the wallet lock for p_hold seconds.
CREATE FUNCTION ci.pay(p_customer uuid, p_amount bigint, p_key text, p_ref text, p_hold numeric DEFAULT 0) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE v_id uuid := gen_random_uuid(); v_entry uuid;
BEGIN
    PERFORM set_config('app.tenant_id', '00000000-0000-0000-0000-000000009001', true);
    v_entry := ci.entry('payment:' || v_id, jsonb_build_array(jsonb_build_array('1010', 'd', p_amount), jsonb_build_array('2100', 'c', p_amount)));
    INSERT INTO isp.payments (tenant_id, id, customer_id, amount_minor, method, external_ref, idempotency_key, request_fingerprint,
        received_at, recorded_by, journal_entry_id)
    VALUES ('00000000-0000-0000-0000-000000009001', v_id, p_customer, p_amount, 'cash', p_ref, p_key,
        decode(repeat('00', 32), 'hex'), timestamptz '2026-01-01', '00000000-0000-0000-0000-000000009101', v_entry);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, payment_id)
    VALUES ('00000000-0000-0000-0000-000000009001', p_customer, 'payment', p_amount, 0, 1, v_id);
    PERFORM pg_sleep(p_hold);
    RETURN 'ok';
END $$;

-- A wallet debit (staff adjustment), holding the lock for p_hold seconds.
CREATE FUNCTION ci.debit(p_customer uuid, p_amount bigint, p_key text, p_hold numeric DEFAULT 0) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE v_id uuid := gen_random_uuid(); v_entry uuid;
BEGIN
    PERFORM set_config('app.tenant_id', '00000000-0000-0000-0000-000000009001', true);
    v_entry := ci.entry('adjust:' || v_id, jsonb_build_array(jsonb_build_array('2100', 'd', p_amount), jsonb_build_array('4900', 'c', p_amount)));
    INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, reason, created_by, idempotency_key,
        request_fingerprint, journal_entry_id)
    VALUES ('00000000-0000-0000-0000-000000009001', v_id, p_customer, -p_amount, 'concurrency test',
        '00000000-0000-0000-0000-000000009101', p_key, decode(repeat('00', 32), 'hex'), v_entry);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, adjustment_id)
    VALUES ('00000000-0000-0000-0000-000000009001', p_customer, 'adjustment', -p_amount, 0, 1, v_id);
    PERFORM pg_sleep(p_hold);
    RETURN 'ok';
END $$;

-- Two invoices, ready to settle by two racing sessions.
INSERT INTO isp.subscriptions (tenant_id, id, customer_id, plan_id, created_by)
VALUES ('00000000-0000-0000-0000-000000009001', '00000000-0000-0000-0000-000000009401', '00000000-0000-0000-0000-000000009302',
        '00000000-0000-0000-0000-000000009201', '00000000-0000-0000-0000-000000009101');
CREATE FUNCTION ci.invoice() RETURNS uuid LANGUAGE plpgsql AS $$
DECLARE v_id uuid := gen_random_uuid();
BEGIN
    PERFORM set_config('app.tenant_id', '00000000-0000-0000-0000-000000009001', true);
    INSERT INTO isp.invoices (tenant_id, id, invoice_number, customer_id, subscription_id, sequence_no, kind, period_months,
        plan_id, plan_revision, plan_name, price_minor, down_kbps, up_kbps, grace_days, tax_mode, tax_rate_bp, tax_name,
        tax_registration, net_minor, tax_minor, gross_minor, due_at, created_by)
    SELECT s.tenant_id, v_id, isp.next_invoice_number(s.tenant_id), s.customer_id, s.id,
           coalesce((SELECT max(sequence_no) FROM isp.invoices i WHERE i.subscription_id = s.id), 0) + 1, 'regular',
           p.period_months, p.id, p.revision, p.name, p.price_minor, p.down_kbps, p.up_kbps, p.grace_days, 'none', 0, 'VAT', '',
           p.price_minor, 0, p.price_minor, now(), s.created_by
      FROM isp.subscriptions s JOIN isp.service_plans p ON p.id = s.plan_id WHERE s.id = '00000000-0000-0000-0000-000000009401';
    RETURN v_id;
END $$;
CREATE FUNCTION ci.settle(p_invoice uuid, p_hold numeric DEFAULT 0) RETURNS text LANGUAGE plpgsql AS $$
DECLARE i isp.invoices%ROWTYPE; v_settle uuid := gen_random_uuid(); v_entry uuid; v_attempt integer;
BEGIN
    PERFORM set_config('app.tenant_id', '00000000-0000-0000-0000-000000009001', true);
    SELECT * INTO i FROM isp.invoices WHERE id = p_invoice;
    SELECT count(*) + 1 INTO v_attempt FROM isp.invoice_settlements WHERE invoice_id = p_invoice;
    v_entry := ci.entry('settle:' || v_settle, jsonb_build_array(jsonb_build_array('2100', 'd', i.gross_minor), jsonb_build_array('4100', 'c', i.net_minor)));
    INSERT INTO isp.invoice_settlements (tenant_id, id, invoice_id, customer_id, subscription_id, attempt_no, gross_minor, net_minor, tax_minor, journal_entry_id)
    VALUES (i.tenant_id, v_settle, i.id, i.customer_id, i.subscription_id, v_attempt, 1, 0, 1, v_entry);
    INSERT INTO isp.subscription_periods (tenant_id, id, subscription_id, invoice_id, settlement_id, starts_at, ends_at, plan_id, plan_revision,
        price_minor, down_kbps, up_kbps, grace_days)
    VALUES (i.tenant_id, gen_random_uuid(), i.subscription_id, i.id, v_settle, timestamptz '2027-01-01', timestamptz '2027-02-01', i.plan_id, 0, 0, 1, 1, 0);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, settlement_id)
    VALUES (i.tenant_id, i.customer_id, 'invoice_settlement', -i.gross_minor, 0, 1, v_settle);
    PERFORM pg_sleep(p_hold);
    RETURN 'ok';
END $$;
