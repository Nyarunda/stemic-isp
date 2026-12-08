-- Phase 6B schema checks (migration 0017). Run against a disposable database
-- at schema 17 as a superuser; every change is rolled back. Deferred
-- constraint triggers (journal backing, period overlap) are exercised with
-- SET CONSTRAINTS ALL IMMEDIATE, which fires them without committing.
\set ON_ERROR_STOP on
BEGIN;

CREATE FUNCTION pg_temp.u(n integer) RETURNS uuid LANGUAGE sql IMMUTABLE AS $$
    SELECT ('00000000-0000-0000-0000-' || lpad(n::text, 12, '0'))::uuid $$;

CREATE FUNCTION pg_temp.check_true(value boolean, label text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    IF value IS DISTINCT FROM true THEN RAISE EXCEPTION 'FAIL: %', label; END IF;
END $$;

-- Runs p_sql, then fires deferred checks; it must fail with p_state.
CREATE FUNCTION pg_temp.fails(p_sql text, p_state text, p_label text, p_like text DEFAULT '%') RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    BEGIN
        EXECUTE p_sql;
        EXECUTE 'SET CONSTRAINTS ALL IMMEDIATE';
        RAISE EXCEPTION 'statement succeeded' USING ERRCODE = 'XX999';
    EXCEPTION WHEN OTHERS THEN
        IF SQLSTATE = 'XX999' THEN RAISE EXCEPTION 'FAIL: % (it succeeded)', p_label; END IF;
        IF SQLSTATE <> p_state OR SQLERRM NOT LIKE p_like THEN
            RAISE EXCEPTION 'FAIL: % (got % %, wanted % like %)', p_label, SQLSTATE, SQLERRM, p_state, p_like;
        END IF;
    END;
    EXECUTE 'SET CONSTRAINTS ALL DEFERRED';
END $$;

-- Runs p_sql and fires the deferred checks; it must succeed.
CREATE FUNCTION pg_temp.ok(p_sql text, p_label text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    EXECUTE p_sql;
    EXECUTE 'SET CONSTRAINTS ALL IMMEDIATE';
    EXECUTE 'SET CONSTRAINTS ALL DEFERRED';
EXCEPTION WHEN OTHERS THEN
    RAISE EXCEPTION 'FAIL: % (% %)', p_label, SQLSTATE, SQLERRM;
END $$;

-- Post a journal entry: lines like [["2100","c",100],["1010","d",100]].
CREATE FUNCTION pg_temp.entry(p_tenant uuid, p_key text, p_lines jsonb, p_reverses uuid DEFAULT NULL)
RETURNS uuid LANGUAGE plpgsql AS $$
DECLARE v_id uuid := gen_random_uuid(); v_line jsonb; v_no integer := 0;
BEGIN
    INSERT INTO isp.journal_entries (tenant_id, id, idempotency_key, reverses_entry_id)
    VALUES (p_tenant, v_id, p_key, p_reverses);
    FOR v_line IN SELECT * FROM jsonb_array_elements(p_lines) LOOP
        v_no := v_no + 1;
        INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor)
        SELECT p_tenant, v_id, v_no, a.id,
               CASE WHEN v_line->>1 = 'd' THEN (v_line->>2)::bigint ELSE 0 END,
               CASE WHEN v_line->>1 = 'c' THEN (v_line->>2)::bigint ELSE 0 END
          FROM isp.accounts a WHERE a.tenant_id = p_tenant AND a.code = v_line->>0;
    END LOOP;
    RETURN v_id;
END $$;

CREATE FUNCTION pg_temp.ctx(p_tenant uuid) RETURNS void LANGUAGE sql AS $$
    SELECT set_config('app.tenant_id', p_tenant::text, true) $$;

-- Record a payment with its journal entry and wallet movement.
CREATE FUNCTION pg_temp.pay(p_tenant uuid, p_customer uuid, p_id uuid, p_amount bigint,
                            p_method text, p_ref text, p_key text, p_by uuid) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE v_entry uuid;
BEGIN
    v_entry := pg_temp.entry(p_tenant, 'payment:' || p_id, jsonb_build_array(
        jsonb_build_array(CASE p_method WHEN 'mpesa' THEN '1020' WHEN 'bank' THEN '1030' ELSE '1010' END, 'd', p_amount),
        jsonb_build_array('2100', 'c', p_amount)));
    INSERT INTO isp.payments (tenant_id, id, customer_id, amount_minor, method, external_ref, idempotency_key,
                              request_fingerprint, received_at, recorded_by, journal_entry_id)
    VALUES (p_tenant, p_id, p_customer, p_amount, p_method, p_ref, p_key, decode(repeat('00', 32), 'hex'),
            timestamptz '2026-01-01 08:00+03', p_by, v_entry);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, payment_id)
    VALUES (p_tenant, p_customer, 'payment', p_amount, 0, 1, p_id);
END $$;

-- Issue an invoice for the next sequence number at the current plan and tax settings.
CREATE FUNCTION pg_temp.invoice(p_tenant uuid, p_id uuid, p_sub uuid, p_by uuid) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO isp.invoices (tenant_id, id, invoice_number, customer_id, subscription_id, sequence_no, kind,
        period_months, plan_id, plan_revision, plan_name, price_minor, down_kbps, up_kbps, data_cap_mb,
        fup_down_kbps, fup_up_kbps, grace_days, grace_down_kbps, grace_up_kbps, tax_mode, tax_rate_bp,
        tax_name, tax_registration, net_minor, tax_minor, gross_minor, due_at, created_by)
    SELECT s.tenant_id, p_id, isp.next_invoice_number(s.tenant_id), s.customer_id, s.id,
        coalesce((SELECT max(i.sequence_no) FROM isp.invoices i WHERE i.tenant_id = s.tenant_id AND i.subscription_id = s.id), 0) + 1,
        'regular', p.period_months, p.id, p.revision, p.name, p.price_minor, p.down_kbps, p.up_kbps, p.data_cap_mb,
        p.fup_down_kbps, p.fup_up_kbps, p.grace_days, p.grace_down_kbps, p.grace_up_kbps,
        t.tax_mode, t.tax_rate_bp, t.tax_name, t.tax_registration, a.net_minor, a.tax_minor, a.gross_minor,
        timestamptz '2026-01-01', p_by
      FROM isp.subscriptions s
      JOIN isp.service_plans p ON p.tenant_id = s.tenant_id AND p.id = s.plan_id
      JOIN isp.service_settings t ON t.tenant_id = s.tenant_id
      CROSS JOIN LATERAL isp.invoice_amounts(p.price_minor, t.tax_mode, t.tax_rate_bp) a
     WHERE s.tenant_id = p_tenant AND s.id = p_sub;
END $$;

-- Settle an invoice from the wallet: settlement, period, movement and journal entry.
CREATE FUNCTION pg_temp.settle(p_tenant uuid, p_invoice uuid, p_settlement uuid,
                               p_start timestamptz, p_end timestamptz) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE i isp.invoices%ROWTYPE; v_entry uuid; v_lines jsonb; v_attempt integer;
BEGIN
    SELECT * INTO i FROM isp.invoices WHERE tenant_id = p_tenant AND id = p_invoice;
    SELECT count(*) + 1 INTO v_attempt FROM isp.invoice_settlements WHERE tenant_id = p_tenant AND invoice_id = p_invoice;
    v_lines := jsonb_build_array(jsonb_build_array('2100', 'd', i.gross_minor));
    IF i.net_minor > 0 THEN v_lines := v_lines || jsonb_build_array(jsonb_build_array('4100', 'c', i.net_minor)); END IF;
    IF i.tax_minor > 0 THEN v_lines := v_lines || jsonb_build_array(jsonb_build_array('2200', 'c', i.tax_minor)); END IF;
    v_entry := pg_temp.entry(p_tenant, 'settle:' || p_settlement, v_lines);
    INSERT INTO isp.invoice_settlements (tenant_id, id, invoice_id, customer_id, subscription_id, attempt_no,
        gross_minor, net_minor, tax_minor, journal_entry_id)
    VALUES (p_tenant, p_settlement, p_invoice, i.customer_id, i.subscription_id, v_attempt, 1, 0, 1, v_entry);
    INSERT INTO isp.subscription_periods (tenant_id, id, subscription_id, invoice_id, settlement_id, starts_at, ends_at,
        plan_id, plan_revision, price_minor, down_kbps, up_kbps, grace_days)
    VALUES (p_tenant, gen_random_uuid(), i.subscription_id, p_invoice, p_settlement, p_start, p_end,
        i.plan_id, 0, 0, 1, 1, 0);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, settlement_id)
    VALUES (p_tenant, i.customer_id, 'invoice_settlement', -i.gross_minor, 0, 1, p_settlement);
END $$;

-- Prorated refund: journal entry, refund row, wallet movement and the period cut.
CREATE FUNCTION pg_temp.refund(p_tenant uuid, p_id uuid, p_settlement uuid, p_effective timestamptz,
        p_days integer, p_revenue bigint, p_tax bigint, p_by uuid) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE v_period isp.subscription_periods%ROWTYPE; v_cust uuid; v_entry uuid; v_lines jsonb; v_credit bigint := p_revenue + p_tax;
BEGIN
    SELECT customer_id INTO v_cust FROM isp.invoice_settlements WHERE tenant_id = p_tenant AND id = p_settlement;
    SELECT * INTO v_period FROM isp.subscription_periods WHERE tenant_id = p_tenant AND settlement_id = p_settlement;
    v_lines := jsonb_build_array(jsonb_build_array('2100', 'c', v_credit));
    IF p_revenue > 0 THEN v_lines := v_lines || jsonb_build_array(jsonb_build_array('4100', 'd', p_revenue)); END IF;
    IF p_tax > 0 THEN v_lines := v_lines || jsonb_build_array(jsonb_build_array('2200', 'd', p_tax)); END IF;
    v_entry := pg_temp.entry(p_tenant, 'refund:' || p_id, v_lines);
    INSERT INTO isp.period_refunds (tenant_id, id, period_id, settlement_id, customer_id, effective_at, days_credited,
        credit_minor, revenue_part_minor, tax_part_minor, reason, requested_by, idempotency_key, request_fingerprint, journal_entry_id)
    VALUES (p_tenant, p_id, v_period.id, p_settlement, v_cust, p_effective, p_days, v_credit, p_revenue, p_tax,
        'test refund', p_by, 'refund-' || p_id, decode(repeat('00', 32), 'hex'), v_entry);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, refund_id)
    VALUES (p_tenant, v_cust, 'refund', v_credit, 0, 1, p_id);
    INSERT INTO isp.period_adjustments (tenant_id, period_id, subscription_id, kind, effective_at, refund_id)
    VALUES (p_tenant, v_period.id, v_period.subscription_id,
            CASE WHEN p_effective <= v_period.starts_at THEN 'voided' ELSE 'truncated' END, p_effective, p_id);
END $$;

-- Reverse a payment: the payment-reversal row first, then every later settlement
-- is unwound (what it still holds), then the payment itself.
CREATE FUNCTION pg_temp.unwind(p_tenant uuid, p_settlement uuid, p_srev uuid, p_prev uuid, p_at timestamptz) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE s isp.invoice_settlements%ROWTYPE; r RECORD; v_gross bigint; v_net bigint; v_tax bigint;
        v_entry uuid; v_lines jsonb; v_period isp.subscription_periods%ROWTYPE; v_mov uuid;
BEGIN
    SELECT * INTO s FROM isp.invoice_settlements WHERE tenant_id = p_tenant AND id = p_settlement;
    SELECT coalesce(sum(credit_minor), 0) AS c, coalesce(sum(revenue_part_minor), 0) AS n, coalesce(sum(tax_part_minor), 0) AS t
      INTO r FROM isp.period_refunds WHERE tenant_id = p_tenant AND settlement_id = p_settlement;
    v_gross := s.gross_minor - r.c; v_net := s.net_minor - r.n; v_tax := s.tax_minor - r.t;
    IF v_gross > 0 THEN
        v_lines := jsonb_build_array(jsonb_build_array('2100', 'c', v_gross));
        IF v_net > 0 THEN v_lines := v_lines || jsonb_build_array(jsonb_build_array('4100', 'd', v_net)); END IF;
        IF v_tax > 0 THEN v_lines := v_lines || jsonb_build_array(jsonb_build_array('2200', 'd', v_tax)); END IF;
        v_entry := pg_temp.entry(p_tenant, 'reversal:' || s.journal_entry_id, v_lines, s.journal_entry_id);
    END IF;
    INSERT INTO isp.settlement_reversals (tenant_id, id, settlement_id, payment_reversal_id, customer_id,
        unwound_gross_minor, unwound_net_minor, unwound_tax_minor, journal_entry_id)
    VALUES (p_tenant, p_srev, p_settlement, p_prev, s.customer_id, 0, 0, 0, v_entry);
    IF v_gross > 0 THEN
        SELECT id INTO v_mov FROM isp.wallet_movements WHERE tenant_id = p_tenant AND settlement_id = p_settlement;
        INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision,
            settlement_reversal_id, compensates_movement_id)
        VALUES (p_tenant, s.customer_id, 'reversal', v_gross, 0, 1, p_srev, v_mov);
    END IF;
    SELECT * INTO v_period FROM isp.subscription_periods WHERE tenant_id = p_tenant AND settlement_id = p_settlement;
    IF NOT EXISTS (SELECT 1 FROM isp.period_adjustments WHERE tenant_id = p_tenant AND period_id = v_period.id)
       AND p_at < v_period.ends_at THEN
        INSERT INTO isp.period_adjustments (tenant_id, period_id, subscription_id, kind, effective_at, settlement_reversal_id)
        VALUES (p_tenant, v_period.id, v_period.subscription_id,
                CASE WHEN p_at <= v_period.starts_at THEN 'voided' ELSE 'truncated' END, p_at, p_srev);
    END IF;
END $$;

CREATE FUNCTION pg_temp.reverse_payment(p_tenant uuid, p_payment uuid, p_prev uuid, p_by uuid, p_reason text) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE p isp.payments%ROWTYPE; v_lines jsonb; v_entry uuid; v_mov uuid;
BEGIN
    SELECT * INTO p FROM isp.payments WHERE tenant_id = p_tenant AND id = p_payment;
    v_lines := (SELECT jsonb_agg(jsonb_build_array(a.code, CASE WHEN l.debit_minor > 0 THEN 'c' ELSE 'd' END,
                                greatest(l.debit_minor, l.credit_minor)) ORDER BY l.line_no)
                  FROM isp.journal_lines l JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id
                 WHERE l.tenant_id = p_tenant AND l.entry_id = p.journal_entry_id);
    v_entry := pg_temp.entry(p_tenant, 'reversal:' || p.journal_entry_id, v_lines, p.journal_entry_id);
    INSERT INTO isp.payment_reversals (tenant_id, id, payment_id, customer_id, reason, reversed_by, idempotency_key,
        request_fingerprint, journal_entry_id)
    VALUES (p_tenant, p_prev, p_payment, p.customer_id, p_reason, p_by, 'rev-' || p_prev, decode(repeat('00', 32), 'hex'), v_entry);
END $$;

CREATE FUNCTION pg_temp.finish_payment_reversal(p_tenant uuid, p_payment uuid, p_prev uuid) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE p isp.payments%ROWTYPE; v_mov uuid;
BEGIN
    SELECT * INTO p FROM isp.payments WHERE tenant_id = p_tenant AND id = p_payment;
    SELECT id INTO v_mov FROM isp.wallet_movements WHERE tenant_id = p_tenant AND payment_id = p_payment;
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision,
        payment_reversal_id, compensates_movement_id)
    VALUES (p_tenant, p.customer_id, 'reversal', -p.amount_minor, 0, 1, p_prev, v_mov);
END $$;

-- ---------------------------------------------------------------- fixtures
INSERT INTO isp.tenants (id, slug, display_name) VALUES
    (pg_temp.u(1001), 'billing-a', 'Billing A'), (pg_temp.u(1002), 'billing-b', 'Billing B');
INSERT INTO isp.users (id, email, display_name, password_hash) VALUES
    (pg_temp.u(2001), 'owner@billing.test', 'Owner', '$argon2id$x'),
    (pg_temp.u(2002), 'finance@billing.test', 'Finance', '$argon2id$x'),
    (pg_temp.u(2003), 'admin@billing.test', 'Admin', '$argon2id$x'),
    (pg_temp.u(2004), 'finance2@billing.test', 'Finance 2', '$argon2id$x');
INSERT INTO isp.memberships (tenant_id, user_id, role_key) VALUES
    (pg_temp.u(1001), pg_temp.u(2001), 'owner'), (pg_temp.u(1001), pg_temp.u(2002), 'finance'),
    (pg_temp.u(1001), pg_temp.u(2003), 'admin'), (pg_temp.u(1001), pg_temp.u(2004), 'finance');
INSERT INTO isp.service_settings (tenant_id) VALUES (pg_temp.u(1001)), (pg_temp.u(1002));
INSERT INTO isp.service_plans (tenant_id, id, name, kind, price_minor, period_months, down_kbps, up_kbps, grace_days, created_by)
VALUES (pg_temp.u(1001), pg_temp.u(4001), 'Home 10', 'pppoe', 100000, 1, 10000, 5000, 3, pg_temp.u(2001)),
       (pg_temp.u(1002), pg_temp.u(4003), 'Home 10 B', 'pppoe', 100000, 1, 10000, 5000, 0, pg_temp.u(2001));
INSERT INTO isp.service_plans (tenant_id, id, name, kind, price_minor, duration_minutes, down_kbps, up_kbps, created_by)
VALUES (pg_temp.u(1001), pg_temp.u(4002), 'Hour', 'hotspot', 1000, 60, 5000, 2000, pg_temp.u(2001));
INSERT INTO isp.customers (tenant_id, id, account_number, name, phone, created_by)
SELECT t, c, p || isp.luhn_check_digit(p)::text, n, ph, pg_temp.u(2001)
  FROM (VALUES (pg_temp.u(1001), pg_temp.u(3001), '300001', 'Cust One', '+254711000001'),
               (pg_temp.u(1001), pg_temp.u(3002), '300002', 'Cust Two', '+254711000002'),
               (pg_temp.u(1002), pg_temp.u(3003), '300003', 'Cust B', '+254711000003')) v(t, c, p, n, ph);

-- ------------------------------------------------- seeds, wallets, settings
SELECT pg_temp.check_true((SELECT count(*) = 7 FROM isp.accounts WHERE tenant_id = pg_temp.u(1001)
    AND code IN ('1010', '1020', '1030', '2100', '2200', '4100', '4900')), 'seven billing accounts seeded for a new ISP');
SELECT isp.ensure_billing_accounts(pg_temp.u(1001));
SELECT pg_temp.check_true((SELECT count(*) = 7 FROM isp.accounts WHERE tenant_id = pg_temp.u(1001)), 'seeding is idempotent');
SELECT pg_temp.check_true((SELECT count(*) = 3 FROM isp.wallets), 'a wallet is created with each customer');
SELECT pg_temp.check_true((SELECT bool_and(balance_minor = 0 AND revision = 0) FROM isp.wallets), 'wallets start empty');
SELECT pg_temp.check_true((SELECT count(*) = 23 FROM isp.permissions), 'permission catalogue has 23 keys');
SELECT pg_temp.check_true((SELECT array_agg(role_key ORDER BY role_key) FROM isp.role_permissions WHERE permission_key = 'payments.reverse') = ARRAY['finance', 'owner'], 'only owner and finance reverse');
SELECT pg_temp.check_true((SELECT array_agg(role_key ORDER BY role_key) FROM isp.role_permissions WHERE permission_key = 'payments.record') = ARRAY['admin', 'finance', 'owner'], 'record: owner, admin, finance');
SELECT pg_temp.check_true((SELECT array_agg(role_key ORDER BY role_key) FROM isp.role_permissions WHERE permission_key = 'billing.read') = ARRAY['admin', 'finance', 'owner', 'support'], 'billing.read roles');
SELECT pg_temp.check_true(NOT EXISTS (SELECT 1 FROM isp.role_permissions WHERE role_key IN ('technician', 'viewer')
    AND permission_key IN ('billing.read', 'payments.record', 'payments.reverse', 'wallet.adjust', 'payments.refund')), 'technician and viewer have no billing access');
SELECT pg_temp.check_true((SELECT tax_mode = 'none' AND tax_rate_bp = 0 AND invoice_lead_days = 5 AND max_prepaid_periods = 12
    AND finance_adjust_limit_minor = 0 AND auto_suspend_days IS NULL AND time_zone = 'Africa/Nairobi'
    FROM isp.service_settings WHERE tenant_id = pg_temp.u(1001)), 'billing setting defaults');
SELECT pg_temp.fails($q$UPDATE isp.service_settings SET time_zone = 'Mars/Olympus' WHERE tenant_id = pg_temp.u(1001)$q$, '22023', 'unknown time zone refused');
SELECT pg_temp.fails($q$UPDATE isp.service_settings SET tax_mode = 'inclusive' WHERE tenant_id = pg_temp.u(1001)$q$, '23514', 'tax mode needs a rate');
SELECT pg_temp.fails($q$UPDATE isp.service_settings SET tax_mode = 'none', tax_rate_bp = 5001 WHERE tenant_id = pg_temp.u(1001)$q$, '23514', 'tax rate above 50 percent refused');

-- ------------------------------------------------------------ tax arithmetic
SELECT pg_temp.check_true((SELECT (net_minor, tax_minor, gross_minor) = (100000, 0, 100000) FROM isp.invoice_amounts(100000, 'none', 0)), 'tax none');
SELECT pg_temp.check_true((SELECT (net_minor, tax_minor, gross_minor) = (100000, 16000, 116000) FROM isp.invoice_amounts(116000, 'inclusive', 1600)), 'tax inclusive 16 percent');
SELECT pg_temp.check_true((SELECT (net_minor, tax_minor, gross_minor) = (862, 138, 1000) FROM isp.invoice_amounts(1000, 'inclusive', 1600)), 'tax inclusive rounds half up');
SELECT pg_temp.check_true((SELECT (net_minor, tax_minor, gross_minor) = (100000, 16000, 116000) FROM isp.invoice_amounts(100000, 'exclusive', 1600)), 'tax exclusive 16 percent');
SELECT pg_temp.check_true((SELECT tax_minor = 1 FROM isp.invoice_amounts(5, 'exclusive', 1000)), 'exclusive exact half rounds up');
SELECT pg_temp.check_true((SELECT tax_minor = 1 FROM isp.invoice_amounts(4, 'exclusive', 1250)), 'exclusive exact half rounds up (second case)');
SELECT pg_temp.check_true((SELECT bool_and(net_minor + tax_minor = gross_minor AND net_minor >= 0 AND tax_minor >= 0)
    FROM generate_series(1, 5000, 7) price, unnest(ARRAY['inclusive', 'exclusive']) m, unnest(ARRAY[1, 800, 1600, 5000]) r,
         LATERAL isp.invoice_amounts(price, m, r)), 'amounts always add up');

-- -------------------------------------------------------- subscription rules
SELECT pg_temp.ctx(pg_temp.u(1001));
INSERT INTO isp.subscriptions (tenant_id, id, customer_id, plan_id, created_by)
VALUES (pg_temp.u(1001), pg_temp.u(5001), pg_temp.u(3001), pg_temp.u(4001), pg_temp.u(2001));
SELECT pg_temp.fails($q$INSERT INTO isp.subscriptions (tenant_id, customer_id, plan_id, created_by)
    VALUES (pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(4001), pg_temp.u(2001))$q$, '23505', 'one live subscription per customer');
SELECT pg_temp.fails($q$INSERT INTO isp.subscriptions (tenant_id, customer_id, plan_id, created_by)
    VALUES (pg_temp.u(1001), pg_temp.u(3002), pg_temp.u(4002), pg_temp.u(2001))$q$, '23514', 'a hotspot plan cannot back a subscription');
SELECT pg_temp.fails($q$INSERT INTO isp.subscriptions (tenant_id, customer_id, plan_id, created_by)
    VALUES (pg_temp.u(1001), pg_temp.u(3003), pg_temp.u(4001), pg_temp.u(2001))$q$, '23503', 'a subscription cannot cross ISPs');
SELECT pg_temp.fails($q$DELETE FROM isp.subscriptions$q$, '42501', 'subscriptions are never deleted');

-- ---------------------------------------------------------------- invoices
SELECT pg_temp.invoice(pg_temp.u(1001), pg_temp.u(6001), pg_temp.u(5001), pg_temp.u(2001));
SELECT pg_temp.check_true((SELECT invoice_number = 'INV-000001' AND gross_minor = 100000 AND sequence_no = 1
    FROM isp.invoices WHERE id = pg_temp.u(6001)), 'first invoice number and amounts');
SELECT pg_temp.invoice(pg_temp.u(1001), pg_temp.u(6002), pg_temp.u(5001), pg_temp.u(2001));
SELECT pg_temp.check_true((SELECT invoice_number = 'INV-000002' AND sequence_no = 2 FROM isp.invoices WHERE id = pg_temp.u(6002)), 'invoice numbers continue');
SELECT pg_temp.fails($q$SELECT isp.next_invoice_number(pg_temp.u(1002))$q$, '42501', 'invoice numbers only for the current ISP');
SELECT pg_temp.fails($q$INSERT INTO isp.invoices (tenant_id, invoice_number, customer_id, subscription_id, sequence_no, kind,
    period_months, plan_id, plan_revision, plan_name, price_minor, down_kbps, up_kbps, grace_days, tax_mode, tax_rate_bp,
    tax_name, tax_registration, net_minor, tax_minor, gross_minor, due_at, created_by)
    SELECT tenant_id, 'INV-009999', customer_id, id, 3, 'regular', 1, plan_id, 1, 'Home 10', 99999, 10000, 5000, 3, 'none', 0,
           'VAT', '', 99999, 0, 99999, now(), pg_temp.u(2001) FROM isp.subscriptions WHERE id = pg_temp.u(5001)$q$,
    '23514', 'invoice snapshot must match the plan revision', '%snapshot%');
SELECT pg_temp.fails($q$INSERT INTO isp.invoices (tenant_id, invoice_number, customer_id, subscription_id, sequence_no, kind,
    period_months, plan_id, plan_revision, plan_name, price_minor, down_kbps, up_kbps, grace_days, tax_mode, tax_rate_bp,
    tax_name, tax_registration, net_minor, tax_minor, gross_minor, due_at, created_by)
    SELECT s.tenant_id, 'INV-009998', s.customer_id, s.id, 4, 'regular', 1, p.id, p.revision, p.name, p.price_minor, p.down_kbps,
           p.up_kbps, p.grace_days, 'none', 0, 'VAT', '', p.price_minor, 0, p.price_minor, now(), pg_temp.u(2001)
      FROM isp.subscriptions s JOIN isp.service_plans p ON p.id = s.plan_id WHERE s.id = pg_temp.u(5001)$q$,
    '23514', 'invoice sequence has no gaps', '%sequence%');
SELECT pg_temp.fails($q$UPDATE isp.invoices SET gross_minor = 1 WHERE id = pg_temp.u(6001)$q$, '23514', 'invoice amounts are immutable');
SELECT pg_temp.fails($q$UPDATE isp.invoices SET voided_at = now() WHERE id = pg_temp.u(6001)$q$, '23514', 'void needs a reason');
SELECT pg_temp.fails($q$DELETE FROM isp.invoices$q$, '42501', 'invoices are never deleted');

-- A tax change must not touch existing invoices; a new invoice carries the new terms.
UPDATE isp.service_settings SET tax_mode = 'inclusive', tax_rate_bp = 1600, tax_name = 'VAT' WHERE tenant_id = pg_temp.u(1001);
SELECT pg_temp.check_true((SELECT tax_mode = 'none' AND tax_minor = 0 FROM isp.invoices WHERE id = pg_temp.u(6002)), 'a tax change leaves open invoices alone');
SELECT pg_temp.invoice(pg_temp.u(1001), pg_temp.u(6003), pg_temp.u(5001), pg_temp.u(2001));
SELECT pg_temp.check_true((SELECT tax_mode = 'inclusive' AND tax_minor = 13793 AND net_minor = 86207 AND gross_minor = 100000
    FROM isp.invoices WHERE id = pg_temp.u(6003)), 'a new invoice carries the new tax terms');
SELECT pg_temp.fails($q$UPDATE isp.invoices SET net_minor = 100000, tax_minor = 0 WHERE id = pg_temp.u(6003)$q$, '23514', 'tax cannot be edited on an invoice');
UPDATE isp.invoices SET voided_at = now(), voided_by = pg_temp.u(2001), void_reason = 'test void' WHERE id = pg_temp.u(6003);
SELECT pg_temp.check_true((SELECT voided_at IS NOT NULL FROM isp.invoices WHERE id = pg_temp.u(6003)), 'an unpaid invoice can be voided');
SELECT pg_temp.fails($q$UPDATE isp.invoices SET void_reason = 'again' WHERE id = pg_temp.u(6003)$q$, '23514', 'a voided invoice cannot change again');
UPDATE isp.service_settings SET tax_mode = 'none', tax_rate_bp = 0 WHERE tenant_id = pg_temp.u(1001);

-- ----------------------------------------------- payments, wallet, settlement
SELECT pg_temp.fails($q$SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(7000), 100, 'cash', NULL, 'k-bad', pg_temp.u(2002));
    INSERT INTO isp.payments (tenant_id, customer_id, amount_minor, method, idempotency_key, request_fingerprint, received_at, journal_entry_id)
    SELECT tenant_id, customer_id, 5, 'cash', 'k-future', request_fingerprint, now() + interval '1 day', journal_entry_id FROM isp.payments WHERE id = pg_temp.u(7000)$q$,
    '22023', 'a payment cannot be dated in the future');
SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(7001), 150000, 'mpesa', 'RCP0001', 'pay-1', pg_temp.u(2002));
SELECT pg_temp.check_true((SELECT request_fingerprint = isp.payment_fingerprint(customer_id, amount_minor, currency, method, external_ref, received_at)
    FROM isp.payments WHERE id = pg_temp.u(7001)), 'the database computes the payment fingerprint');
SELECT pg_temp.check_true((SELECT balance_minor = 150000 AND revision = 1 FROM isp.wallets WHERE customer_id = pg_temp.u(3001)), 'payment credits the wallet');
SELECT pg_temp.check_true((SELECT balance_after_minor = 150000 AND wallet_revision = 1 FROM isp.wallet_movements WHERE payment_id = pg_temp.u(7001)), 'movement records balance and revision');
SELECT pg_temp.check_true(isp.payment_fingerprint(pg_temp.u(3001), 150000, 'KES', 'mpesa', 'RCP0001', timestamptz '2026-01-01 08:00:00.9+03')
    = isp.payment_fingerprint(pg_temp.u(3001), 150000, 'KES', 'mpesa', 'RCP0001', timestamptz '2026-01-01 08:00:00.1+03'), 'fingerprint counts to the second');
SELECT pg_temp.check_true(isp.payment_fingerprint(pg_temp.u(3001), 150000, 'KES', 'mpesa', 'RCP0001', timestamptz '2026-01-01 08:00+03')
    <> isp.payment_fingerprint(pg_temp.u(3001), 150001, 'KES', 'mpesa', 'RCP0001', timestamptz '2026-01-01 08:00+03'), 'amount changes the fingerprint');
SELECT pg_temp.check_true(isp.payment_fingerprint(pg_temp.u(3001), 150000, 'KES', 'mpesa', 'RCP0001', timestamptz '2026-01-01 08:00+03')
    <> isp.payment_fingerprint(pg_temp.u(3002), 150000, 'KES', 'mpesa', 'RCP0001', timestamptz '2026-01-01 08:00+03'), 'customer changes the fingerprint');
SELECT pg_temp.fails($q$SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(7002), 150000, 'mpesa', 'RCP0001', 'pay-2', pg_temp.u(2002))$q$,
    '23505', 'one receipt number is one payment');
SELECT pg_temp.fails($q$SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(7002), 150000, 'mpesa', 'RCP0002', 'pay-1', pg_temp.u(2002))$q$,
    '23505', 'one idempotency key is one payment');
SELECT pg_temp.fails($q$UPDATE isp.payments SET amount_minor = 1$q$, '42501', 'payments are immutable');
SELECT pg_temp.fails($q$DELETE FROM isp.payments$q$, '42501', 'payments are never deleted');
SELECT pg_temp.fails($q$UPDATE isp.wallets SET balance_minor = 999999 WHERE customer_id = pg_temp.u(3001)$q$, '23514', 'a wallet balance cannot be edited directly', '%only through wallet movements%');
SELECT pg_temp.fails($q$UPDATE isp.wallet_movements SET amount_minor = 1$q$, '42501', 'movements are immutable');
SELECT pg_temp.fails($q$INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, payment_id)
    VALUES (pg_temp.u(1001), pg_temp.u(3001), 'payment', 150000, 0, 1, pg_temp.u(7001))$q$, '23505', 'one movement per payment');
SELECT pg_temp.fails($q$SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3002), pg_temp.u(7003), 500, 'cash', NULL, 'pay-bad', pg_temp.u(2002));
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, adjustment_id)
    VALUES (pg_temp.u(1001), pg_temp.u(3002), 'adjustment', -1, 0, 1, gen_random_uuid())$q$, '23514', 'a movement needs a real source');
SELECT pg_temp.fails($q$INSERT INTO isp.payments (tenant_id, id, customer_id, amount_minor, method, idempotency_key, request_fingerprint, received_at, recorded_by, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(7020), pg_temp.u(3001), 500, 'cash', 'pay-payer', decode(repeat('00', 32), 'hex'), timestamptz '2026-01-01',
            pg_temp.u(2002), pg_temp.entry(pg_temp.u(1001), 'payment:payer', '[["1010","d",500],["2100","c",500]]'));
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, payment_id)
    VALUES (pg_temp.u(1001), pg_temp.u(3002), 'payment', 500, 0, 1, pg_temp.u(7020))$q$, '23503', 'a movement must be for the payer');

-- backing rules: a payment without matching journal lines or movement is refused at commit
SELECT pg_temp.fails($q$INSERT INTO isp.payments (tenant_id, id, customer_id, amount_minor, method, idempotency_key, request_fingerprint, received_at, recorded_by, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(7010), pg_temp.u(3002), 1000, 'cash', 'pay-nomov', decode(repeat('00', 32), 'hex'), timestamptz '2026-01-01',
            pg_temp.u(2002), pg_temp.entry(pg_temp.u(1001), 'payment:nomov', '[["1010","d",1000],["2100","c",1000]]'))$q$,
    '23514', 'a payment needs its wallet movement', '%needs its wallet movement%');
SELECT pg_temp.fails($q$INSERT INTO isp.payments (tenant_id, id, customer_id, amount_minor, method, idempotency_key, request_fingerprint, received_at, recorded_by, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(7011), pg_temp.u(3002), 1000, 'cash', 'pay-wrong', decode(repeat('00', 32), 'hex'), timestamptz '2026-01-01',
            pg_temp.u(2002), pg_temp.entry(pg_temp.u(1001), 'payment:wrong', '[["1010","d",900],["4100","c",900]]'))$q$,
    '23514', 'a payment must credit customer wallets', '%payment journal entry%');

-- settlement
SELECT pg_temp.fails($q$SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6002), pg_temp.u(8002), '2026-02-01+03', '2026-03-01+03')$q$,
    '23514', 'older invoices must be settled first', '%older invoices%');
SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6001), pg_temp.u(8001), '2026-01-01+03', '2026-02-01+03');
SELECT pg_temp.ok($$SELECT 1$$, 'settlement of invoice 1 is fully backed');
SELECT pg_temp.check_true((SELECT balance_minor = 50000 FROM isp.wallets WHERE customer_id = pg_temp.u(3001)), 'settlement debits the wallet');
SELECT pg_temp.check_true((SELECT gross_minor = 100000 AND net_minor = 100000 AND attempt_no = 1 FROM isp.invoice_settlements WHERE id = pg_temp.u(8001)),
    'settlement amounts come from the invoice');
SELECT pg_temp.check_true((SELECT price_minor = 100000 AND plan_revision = 1 AND down_kbps = 10000 AND grace_days = 3
    FROM isp.subscription_periods WHERE settlement_id = pg_temp.u(8001)), 'the period snapshot is copied from the invoice');
SELECT pg_temp.fails($q$SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6001), pg_temp.u(8003), '2026-02-01+03', '2026-03-01+03')$q$,
    '23505', 'an invoice has one live settlement', '%live settlement%');
SELECT pg_temp.fails($q$SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6002), pg_temp.u(8004), '2026-02-01+03', '2026-03-01+03')$q$,
    '23514', 'the wallet cannot go below zero', '%below zero%');
SELECT pg_temp.check_true((SELECT balance_minor = 50000 FROM isp.wallets WHERE customer_id = pg_temp.u(3001)), 'a refused debit leaves the wallet unchanged');
SELECT pg_temp.fails($q$UPDATE isp.invoices SET voided_at = now(), void_reason = 'try' WHERE id = pg_temp.u(6001)$q$, '23514', 'a settled invoice cannot be voided', '%settled invoice%');
SELECT pg_temp.fails($q$UPDATE isp.invoice_settlements SET gross_minor = 1$q$, '42501', 'settlements are immutable');
SELECT pg_temp.fails($q$UPDATE isp.subscription_periods SET ends_at = now()$q$, '42501', 'periods are immutable');
-- a settlement with a wrong journal entry, a missing period or a missing movement is refused at commit
SELECT pg_temp.fails($q$INSERT INTO isp.invoice_settlements (tenant_id, id, invoice_id, customer_id, subscription_id, attempt_no, gross_minor, net_minor, tax_minor, journal_entry_id)
    SELECT tenant_id, pg_temp.u(8005), id, customer_id, subscription_id, 1, 1, 0, 1,
           pg_temp.entry(pg_temp.u(1001), 'settle:bad', '[["2100","d",100000],["4100","c",99999],["1010","c",1]]')
      FROM isp.invoices WHERE id = pg_temp.u(6002)$q$, '23514', 'settlement journal lines must match the invoice', '%settlement journal entry%');
-- overlapping effective periods are refused at commit
SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(7004), 100000, 'cash', NULL, 'pay-4', pg_temp.u(2002));
SELECT pg_temp.fails($q$SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6002), pg_temp.u(8006), '2026-01-15+03', '2026-02-15+03')$q$,
    '23P01', 'effective periods must not overlap', '%must not overlap%');
SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6002), pg_temp.u(8002), '2026-02-01+03', '2026-03-01+03');
SELECT pg_temp.ok($$SELECT 1$$, 'back-to-back periods are allowed');
SELECT pg_temp.check_true((SELECT balance_minor = 50000 FROM isp.wallets WHERE customer_id = pg_temp.u(3001)), 'two settlements, wallet as expected');

-- --------------------------------------------------------------- access intent
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-01-15+03') = 'full', 'running period gives full access');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-03-02+03') = 'grace', 'inside grace after the last period');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-03-04+03') = 'blocked', 'after grace access is blocked');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2025-12-31+03') = 'blocked', 'before any period is blocked');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3002), timestamptz '2026-01-15+03') = 'blocked', 'a customer with no period is blocked');
UPDATE isp.customers SET status = 'suspended', suspension_kind = 'administrative', suspended_at = now() WHERE id = pg_temp.u(3001);
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-01-15+03') = 'blocked', 'a suspended customer is blocked even with a paid period');
UPDATE isp.customers SET status = 'active', suspension_kind = NULL, suspended_at = NULL WHERE id = pg_temp.u(3001);
SELECT pg_temp.fails($q$UPDATE isp.customers SET status = 'suspended' WHERE id = pg_temp.u(3001)$q$, '23514', 'a suspension needs a kind');
SELECT pg_temp.fails($q$UPDATE isp.customers SET suspension_kind = 'payment', suspended_at = now() WHERE id = pg_temp.u(3001)$q$, '23514', 'a kind needs a suspended customer');

-- ------------------------------------------- refund, then reverse the payment
-- Refund 10 unused days of invoice 2's period (not started: use a running one).
-- Refund the running January period from 11 January: 21 of 31 days = 67741, split 100% revenue.
SELECT pg_temp.fails($q$SELECT pg_temp.refund(pg_temp.u(1001), pg_temp.u(9001), pg_temp.u(8001), timestamptz '2026-01-11+03', 21, 67741, 0, pg_temp.u(2002))$q$,
    '23514', 'the refund is not the last period', '%last period%');
SELECT pg_temp.fails($q$SELECT pg_temp.refund(pg_temp.u(1001), pg_temp.u(9001), pg_temp.u(8002), timestamptz '2026-02-11+03', 18, 58065, 0, pg_temp.u(2002))$q$,
    '42501', 'finance cannot refund above the limit without an owner', '%needs an owner%');
UPDATE isp.service_settings SET finance_adjust_limit_minor = 100000 WHERE tenant_id = pg_temp.u(1001);
SELECT pg_temp.refund(pg_temp.u(1001), pg_temp.u(9001), pg_temp.u(8002), timestamptz '2026-02-11+03', 18, 58065, 0, pg_temp.u(2002));
SELECT pg_temp.ok($$SELECT 1$$, 'the refund is fully backed');
SELECT pg_temp.check_true((SELECT balance_minor = 108065 FROM isp.wallets WHERE customer_id = pg_temp.u(3001)), 'a refund credits the wallet');
SELECT pg_temp.check_true((SELECT eff_ends_at = timestamptz '2026-02-11+03' FROM isp.effective_periods WHERE settlement_id = pg_temp.u(8002)), 'a refund cuts the period');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-02-12+03') = 'grace', 'after the refunded cut access falls to grace');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-02-20+03') = 'blocked', 'and to blocked once grace is over');
SELECT pg_temp.fails($q$SELECT pg_temp.refund(pg_temp.u(1001), pg_temp.u(9002), pg_temp.u(8002), timestamptz '2026-02-12+03', 17, 54839, 0, pg_temp.u(2002))$q$,
    '23505', 'a period can be refunded once');
SELECT pg_temp.fails($q$UPDATE isp.period_refunds SET reason = 'x'$q$, '42501', 'refunds are immutable');
SELECT pg_temp.fails($q$INSERT INTO isp.period_refunds (tenant_id, id, period_id, settlement_id, customer_id, effective_at, days_credited,
    credit_minor, revenue_part_minor, tax_part_minor, reason, requested_by, idempotency_key, request_fingerprint, journal_entry_id)
    SELECT p.tenant_id, pg_temp.u(9003), p.id, p.settlement_id, s.customer_id, timestamptz '2026-01-20+03', 5, 100, 100, 0, 'x1x', pg_temp.u(2001), 'r3',
           decode(repeat('00', 32), 'hex'), pg_temp.entry(pg_temp.u(1001), 'refund:wrong', '[["2100","c",100],["4100","d",100]]')
      FROM isp.subscription_periods p JOIN isp.invoice_settlements s ON s.id = p.settlement_id WHERE p.settlement_id = pg_temp.u(8001)$q$,
    '23514', 'an earlier period cannot be refunded while a later one is live', '%last period%');

-- Reverse payment 7001 (150000, recorded by finance 2002): the settlements made after it are unwound newest first.
SELECT pg_temp.fails($q$SELECT pg_temp.reverse_payment(pg_temp.u(1001), pg_temp.u(7001), pg_temp.u(9100), pg_temp.u(2002), 'self reversal')$q$,
    '42501', 'a recorder cannot reverse their own payment', '%owner may reverse%');
SELECT pg_temp.fails($q$SELECT pg_temp.reverse_payment(pg_temp.u(1001), pg_temp.u(7001), pg_temp.u(9100), pg_temp.u(2003), 'ab')$q$,
    '23514', 'a reversal needs a real reason');
SELECT pg_temp.reverse_payment(pg_temp.u(1001), pg_temp.u(7001), pg_temp.u(9100), pg_temp.u(2004), 'customer paid by mistake');
SELECT pg_temp.unwind(pg_temp.u(1001), pg_temp.u(8002), pg_temp.u(9101), pg_temp.u(9100), timestamptz '2026-02-15+03');
SELECT pg_temp.unwind(pg_temp.u(1001), pg_temp.u(8001), pg_temp.u(9102), pg_temp.u(9100), timestamptz '2026-02-15+03');
SELECT pg_temp.check_true((SELECT unwound_gross_minor = 41935 AND unwound_net_minor = 41935 FROM isp.settlement_reversals WHERE id = pg_temp.u(9101)),
    'unwinding a refunded settlement returns only what it still holds');
SELECT pg_temp.check_true((SELECT unwound_gross_minor = 100000 FROM isp.settlement_reversals WHERE id = pg_temp.u(9102)), 'an unrefunded settlement unwinds in full');
SELECT pg_temp.finish_payment_reversal(pg_temp.u(1001), pg_temp.u(7001), pg_temp.u(9100));
SELECT pg_temp.ok($$SELECT 1$$, 'the whole reversal is backed by the journal');
SELECT pg_temp.check_true((SELECT balance_minor = 100000 FROM isp.wallets WHERE customer_id = pg_temp.u(3001)), 'reversal leaves the second payment in the wallet');
SELECT pg_temp.fails($q$SELECT pg_temp.reverse_payment(pg_temp.u(1001), pg_temp.u(7001), pg_temp.u(9103), pg_temp.u(2004), 'again')$q$,
    '23505', 'a payment is reversed once');
SELECT pg_temp.check_true((SELECT eff_ends_at = planned_ends_at FROM isp.effective_periods WHERE settlement_id = pg_temp.u(8001)),
    'a period that had already ended is not touched by the reversal');
SELECT pg_temp.check_true((SELECT count(*) = 0 FROM isp.period_adjustments WHERE settlement_reversal_id IS NOT NULL),
    'no reversal adjustment was needed (one period ended, the other was already refunded)');
SELECT pg_temp.check_true((SELECT eff_ends_at = timestamptz '2026-02-11+03' FROM isp.effective_periods WHERE settlement_id = pg_temp.u(8002)),
    'a period already cut by a refund is not adjusted twice');
-- Re-settle invoice 1 under a new settlement id.
SELECT pg_temp.settle(pg_temp.u(1001), pg_temp.u(6001), pg_temp.u(8010), '2026-03-01+03', '2026-04-01+03');
SELECT pg_temp.ok($$SELECT 1$$, 're-settlement is backed');
SELECT pg_temp.check_true((SELECT attempt_no = 2 FROM isp.invoice_settlements WHERE id = pg_temp.u(8010)), 'a reversed invoice settles again as attempt 2');
SELECT pg_temp.check_true((SELECT count(DISTINCT idempotency_key) = count(*) FROM isp.journal_entries WHERE tenant_id = pg_temp.u(1001)), 'every journal key is distinct');
SELECT pg_temp.check_true(isp.access_intent(pg_temp.u(3001), timestamptz '2026-03-15+03') = 'full', 'access follows the new settlement');

-- ----------------------------------------------------- wallet adjustments
SELECT pg_temp.fails($q$INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, reason, created_by, idempotency_key, request_fingerprint, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(9200), pg_temp.u(3002), 200000, 'goodwill', pg_temp.u(2002), 'adj-1', decode(repeat('00', 32), 'hex'),
            pg_temp.entry(pg_temp.u(1001), 'adjust:1', '[["4900","d",200000],["2100","c",200000]]'))$q$, '42501', 'finance cannot adjust above its limit', '%needs an owner%');
SELECT pg_temp.fails($q$INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, reason, created_by, approved_by, idempotency_key, request_fingerprint, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(9200), pg_temp.u(3002), 200000, 'goodwill', pg_temp.u(2002), pg_temp.u(2004), 'adj-1', decode(repeat('00', 32), 'hex'),
            pg_temp.entry(pg_temp.u(1001), 'adjust:1', '[["4900","d",200000],["2100","c",200000]]'))$q$, '42501', 'only an owner can approve', '%needs an owner%');
SELECT pg_temp.ok($q$INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, reason, created_by, approved_by, idempotency_key, request_fingerprint, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(9200), pg_temp.u(3002), 200000, 'goodwill', pg_temp.u(2002), pg_temp.u(2001), 'adj-1', decode(repeat('00', 32), 'hex'),
            pg_temp.entry(pg_temp.u(1001), 'adjust:1', '[["4900","d",200000],["2100","c",200000]]'));
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, adjustment_id)
    VALUES (pg_temp.u(1001), pg_temp.u(3002), 'adjustment', 200000, 0, 1, pg_temp.u(9200))$q$, 'owner approval allows a large adjustment');
SELECT pg_temp.ok($q$INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, reason, created_by, idempotency_key, request_fingerprint, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(9201), pg_temp.u(3002), -50000, 'correction', pg_temp.u(2002), 'adj-2', decode(repeat('00', 32), 'hex'),
            pg_temp.entry(pg_temp.u(1001), 'adjust:2', '[["2100","d",50000],["4900","c",50000]]'));
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision, adjustment_id)
    VALUES (pg_temp.u(1001), pg_temp.u(3002), 'adjustment', -50000, 0, 1, pg_temp.u(9201))$q$, 'finance may adjust within its limit');
SELECT pg_temp.check_true((SELECT balance_minor = 150000 FROM isp.wallets WHERE customer_id = pg_temp.u(3002)), 'adjustments move the wallet');
SELECT pg_temp.fails($q$INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, reason, created_by, idempotency_key, request_fingerprint, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(9202), pg_temp.u(3002), -10, 'x', pg_temp.u(2001), 'adj-3', decode(repeat('00', 32), 'hex'),
            pg_temp.entry(pg_temp.u(1001), 'adjust:3', '[["2100","d",10],["4900","c",10]]'))$q$, '23514', 'an adjustment needs a real reason');

-- A full mirror of a settlement that was already partly refunded would count the
-- refund twice (revenue, tax and the wallet account). The database refuses it.
CREATE FUNCTION pg_temp.bad_full_mirror() RETURNS void LANGUAGE plpgsql AS $$
DECLARE v_entry uuid; v_mov uuid; v_settle_entry uuid;
BEGIN
    PERFORM pg_temp.pay(pg_temp.u(1001), pg_temp.u(3002), pg_temp.u(7030), 100000, 'cash', NULL, 'pay-c2', pg_temp.u(2002));
    INSERT INTO isp.subscriptions (tenant_id, id, customer_id, plan_id, created_by)
    VALUES (pg_temp.u(1001), pg_temp.u(5002), pg_temp.u(3002), pg_temp.u(4001), pg_temp.u(2001));
    PERFORM pg_temp.invoice(pg_temp.u(1001), pg_temp.u(6010), pg_temp.u(5002), pg_temp.u(2001));
    PERFORM pg_temp.settle(pg_temp.u(1001), pg_temp.u(6010), pg_temp.u(8020), '2026-01-01+03', '2026-02-01+03');
    PERFORM pg_temp.refund(pg_temp.u(1001), pg_temp.u(9010), pg_temp.u(8020), timestamptz '2026-01-11+03', 21, 67742, 0, pg_temp.u(2001));
    PERFORM pg_temp.reverse_payment(pg_temp.u(1001), pg_temp.u(7030), pg_temp.u(9110), pg_temp.u(2004), 'wrong full mirror');
    SELECT journal_entry_id INTO v_settle_entry FROM isp.invoice_settlements WHERE id = pg_temp.u(8020);
    v_entry := pg_temp.entry(pg_temp.u(1001), 'reversal:' || v_settle_entry,
        '[["2100","c",100000],["4100","d",100000]]', v_settle_entry);
    INSERT INTO isp.settlement_reversals (tenant_id, id, settlement_id, payment_reversal_id, customer_id,
        unwound_gross_minor, unwound_net_minor, unwound_tax_minor, journal_entry_id)
    VALUES (pg_temp.u(1001), pg_temp.u(9111), pg_temp.u(8020), pg_temp.u(9110), pg_temp.u(3002), 0, 0, 0, v_entry);
    SELECT id INTO v_mov FROM isp.wallet_movements WHERE tenant_id = pg_temp.u(1001) AND settlement_id = pg_temp.u(8020);
    INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, balance_after_minor, wallet_revision,
        settlement_reversal_id, compensates_movement_id)
    VALUES (pg_temp.u(1001), pg_temp.u(3002), 'reversal', 32258, 0, 1, pg_temp.u(9111), v_mov);
    PERFORM pg_temp.finish_payment_reversal(pg_temp.u(1001), pg_temp.u(7030), pg_temp.u(9110));
END $$;
SELECT pg_temp.fails($q$SELECT pg_temp.bad_full_mirror()$q$, '23514', 'a full mirror of a refunded settlement is refused', '%settlement reversal journal entry must reverse what the settlement still holds%');

-- --------------------------------------------------------- reconciliation
SELECT pg_temp.check_true((
    SELECT (SELECT coalesce(sum(balance_minor), 0) FROM isp.wallets WHERE tenant_id = pg_temp.u(1001))
         = (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0) FROM isp.journal_lines l
              JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id
             WHERE l.tenant_id = pg_temp.u(1001) AND a.code = '2100')), 'wallet balances equal the Customer wallets journal balance');
SELECT pg_temp.check_true((
    SELECT (SELECT coalesce(sum(m.amount_minor), 0) FROM isp.wallet_movements m WHERE m.tenant_id = pg_temp.u(1001))
         = (SELECT coalesce(sum(balance_minor), 0) FROM isp.wallets WHERE tenant_id = pg_temp.u(1001))), 'wallet balances equal the sum of their movements');
-- Revenue earned is what is still settled: invoice 1 re-settled (100000) plus the part of invoice 2's settlement
-- that the reversal left behind: nothing, because the refund and the unwinding together returned all of it.
SELECT pg_temp.check_true((
    SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0) = 100000 FROM isp.journal_lines l
      JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id
     WHERE l.tenant_id = pg_temp.u(1001) AND a.code = '4100'), 'subscription revenue equals what stays settled (no double counting)');

-- ----------------------------------------------------------- tenant isolation
SELECT pg_temp.pay(pg_temp.u(1002), pg_temp.u(3003), pg_temp.u(7500), 1000, 'cash', NULL, 'pay-b', pg_temp.u(2001)) WHERE false;
SELECT pg_temp.ctx(pg_temp.u(1002));
SELECT pg_temp.pay(pg_temp.u(1002), pg_temp.u(3003), pg_temp.u(7500), 1000, 'cash', NULL, 'pay-b', pg_temp.u(2001));
SELECT pg_temp.fails($q$SELECT pg_temp.pay(pg_temp.u(1001), pg_temp.u(3001), pg_temp.u(7501), 1000, 'cash', NULL, 'pay-x', pg_temp.u(2001))$q$,
    '42501', 'a movement for another ISP is refused');
SELECT pg_temp.ctx(pg_temp.u(1001));
SET LOCAL ROLE isp_app;
SELECT set_config('app.user_id', pg_temp.u(2002)::text, true);
DO $$
BEGIN
    IF (SELECT count(*) FROM isp.payments) = 0
       OR EXISTS (SELECT 1 FROM isp.payments WHERE tenant_id <> '00000000-0000-0000-0000-000000001001') THEN
        RAISE EXCEPTION 'FAIL: tenant A sees the wrong payments';
    END IF;
END $$;
RESET ROLE;
SELECT pg_temp.ctx(pg_temp.u(1002));
SET LOCAL ROLE isp_app;
DO $$
DECLARE v_state text;
BEGIN
    IF (SELECT count(*) FROM isp.payments) <> 1 OR (SELECT count(*) FROM isp.invoices) <> 0
       OR (SELECT count(*) FROM isp.wallets) <> 1 OR (SELECT count(*) FROM isp.wallet_movements) <> 1
       OR (SELECT count(*) FROM isp.subscriptions) <> 0 OR (SELECT count(*) FROM isp.invoice_settlements) <> 0 THEN
        RAISE EXCEPTION 'FAIL: tenant B sees tenant A billing rows';
    END IF;
    IF has_table_privilege('isp.payments', 'UPDATE') OR has_table_privilege('isp.payments', 'DELETE')
       OR has_table_privilege('isp.wallet_movements', 'UPDATE') OR has_table_privilege('isp.wallet_movements', 'DELETE')
       OR has_table_privilege('isp.wallets', 'INSERT') OR has_table_privilege('isp.wallets', 'DELETE')
       OR has_column_privilege('isp.wallets', 'balance_minor', 'UPDATE')
       OR has_table_privilege('isp.invoice_counters', 'SELECT')
       OR has_table_privilege('isp.invoice_settlements', 'UPDATE') OR has_table_privilege('isp.subscription_periods', 'UPDATE')
       OR has_table_privilege('isp.period_adjustments', 'UPDATE') OR has_table_privilege('isp.period_refunds', 'UPDATE') THEN
        RAISE EXCEPTION 'FAIL: runtime role has write privileges it must not have';
    END IF;
    BEGIN
        INSERT INTO isp.payments (tenant_id, customer_id, amount_minor, method, idempotency_key, request_fingerprint, received_at, journal_entry_id)
        SELECT tenant_id, customer_id, 5, 'cash', 'forged', request_fingerprint, received_at, journal_entry_id FROM isp.payments LIMIT 1;
        RAISE EXCEPTION 'FAIL: a payment with no recorder was accepted from a request';
    EXCEPTION WHEN insufficient_privilege THEN NULL; END;
    BEGIN
        UPDATE isp.wallets SET balance_minor = 5;
        RAISE EXCEPTION 'FAIL: runtime role edited a wallet balance';
    EXCEPTION WHEN insufficient_privilege THEN NULL; END;
END $$;
RESET ROLE;

-- Reserved keys: roles and counts.
SELECT pg_temp.check_true((SELECT count(*) = 2 FROM isp.invoice_counters), 'one invoice counter per ISP that issued numbers') WHERE false;
ROLLBACK;
SELECT 'PASS: billing schema (migration 0017)';
