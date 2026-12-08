-- Phase 6B: subscriptions, invoices, payments, wallets, settlement, reversal
-- and refund records. See docs/phase-6b-subscriptions-invoicing-design.md.
--
-- This is the only 6B migration. It creates the schema and the rules the
-- database enforces by itself: no money moves here, no router is contacted
-- and no payment provider is involved. The posting logic lives in the API
-- (6B-1 and 6B-2); this schema makes the important mistakes impossible even
-- if that code is wrong:
--
--   * a wallet balance can never be negative and changes only through an
--     immutable wallet movement, under the wallet row lock;
--   * payments, settlements, periods, movements, reversals, adjustments and
--     refunds are append-only: corrections are new compensating rows;
--   * an invoice has at most one live settlement; a reversed one can be
--     settled again under a new settlement id;
--   * the effective periods of a subscription never overlap;
--   * every money record must be backed, at COMMIT, by a journal entry with
--     exactly the expected lines (this also keeps the sum of wallet
--     balances equal to the "Customer wallets" journal balance).
--
-- Tenant isolation follows 6A: tenant_id leads every key, composite foreign
-- keys, RLS enabled and forced, column-level grants, no DELETE.

------------------------------------------------------------------------------
-- Permissions (five new; Permission::ALL grows from 18 to 23)
------------------------------------------------------------------------------
INSERT INTO isp.permissions (key, description) VALUES
    ('billing.read', 'View invoices, payments, wallets and subscription periods'),
    ('payments.record', 'Record payments, buy periods, void unpaid invoices and manage subscriptions'),
    ('payments.reverse', 'Reverse a recorded payment'),
    ('wallet.adjust', 'Credit or debit a customer wallet by hand'),
    ('payments.refund', 'Credit a wallet for unused subscription time');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('owner', 'billing.read'), ('owner', 'payments.record'), ('owner', 'payments.reverse'),
    ('owner', 'wallet.adjust'), ('owner', 'payments.refund'),
    ('admin', 'billing.read'), ('admin', 'payments.record'),
    ('finance', 'billing.read'), ('finance', 'payments.record'), ('finance', 'payments.reverse'),
    ('finance', 'wallet.adjust'), ('finance', 'payments.refund'),
    ('support', 'billing.read');

------------------------------------------------------------------------------
-- Per-ISP billing settings (columns on the 6A service_settings row)
------------------------------------------------------------------------------
ALTER TABLE isp.service_settings
    ADD COLUMN invoice_lead_days smallint NOT NULL DEFAULT 5
        CONSTRAINT service_settings_lead CHECK (invoice_lead_days BETWEEN 0 AND 30),
    ADD COLUMN max_prepaid_periods smallint NOT NULL DEFAULT 12
        CONSTRAINT service_settings_prepaid CHECK (max_prepaid_periods BETWEEN 1 AND 24),
    ADD COLUMN finance_adjust_limit_minor bigint NOT NULL DEFAULT 0
        CONSTRAINT service_settings_limit CHECK (finance_adjust_limit_minor BETWEEN 0 AND 1000000000000),
    ADD COLUMN auto_suspend_days smallint
        CONSTRAINT service_settings_auto_suspend CHECK (auto_suspend_days IS NULL OR auto_suspend_days BETWEEN 1 AND 365),
    ADD COLUMN time_zone text NOT NULL DEFAULT 'Africa/Nairobi'
        CONSTRAINT service_settings_tz_len CHECK (length(time_zone) BETWEEN 1 AND 64),
    -- Tax is configured by each ISP. The default of "none" is a development
    -- default, not a statement about what a production ISP owes.
    ADD COLUMN tax_mode text NOT NULL DEFAULT 'none'
        CONSTRAINT service_settings_tax_mode CHECK (tax_mode IN ('none', 'inclusive', 'exclusive')),
    ADD COLUMN tax_rate_bp integer NOT NULL DEFAULT 0
        CONSTRAINT service_settings_tax_rate CHECK (tax_rate_bp BETWEEN 0 AND 5000),
    ADD COLUMN tax_name text NOT NULL DEFAULT 'VAT'
        CONSTRAINT service_settings_tax_name CHECK (length(btrim(tax_name)) BETWEEN 1 AND 30),
    ADD COLUMN tax_registration text NOT NULL DEFAULT ''
        CONSTRAINT service_settings_tax_reg CHECK (length(tax_registration) <= 50),
    ADD CONSTRAINT service_settings_tax_consistent CHECK (tax_mode = 'none' OR tax_rate_bp > 0);
GRANT UPDATE (invoice_lead_days, max_prepaid_periods, finance_adjust_limit_minor,
              auto_suspend_days, time_zone, tax_mode, tax_rate_bp, tax_name, tax_registration)
    ON isp.service_settings TO isp_app;

CREATE FUNCTION isp.validate_service_settings() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_timezone_names WHERE name = NEW.time_zone) THEN
        RAISE EXCEPTION 'unknown time zone' USING ERRCODE = '22023';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_service_settings() FROM PUBLIC;
CREATE TRIGGER service_settings_validate BEFORE INSERT OR UPDATE OF time_zone ON isp.service_settings
    FOR EACH ROW EXECUTE FUNCTION isp.validate_service_settings();

------------------------------------------------------------------------------
-- Suspensions (customer status stays a human decision; the kind says who may lift it)
------------------------------------------------------------------------------
ALTER TABLE isp.customers
    ADD COLUMN suspension_kind text
        CONSTRAINT customers_suspension_kind CHECK (suspension_kind IN ('payment', 'administrative', 'security')),
    ADD COLUMN suspended_at timestamptz,
    ADD COLUMN suspended_by uuid REFERENCES isp.users (id),
    ADD COLUMN suspension_reason text
        CONSTRAINT customers_suspension_reason CHECK (suspension_reason IS NULL OR length(btrim(suspension_reason)) BETWEEN 3 AND 200);

-- One-time backfill of customers suspended before billing existed. They count
-- as administrative suspensions: only staff may lift them. The migration owner
-- is subject to forced RLS, so the policy is lifted for this statement only
-- (the whole migration is one transaction).
ALTER TABLE isp.customers NO FORCE ROW LEVEL SECURITY;
UPDATE isp.customers
   SET suspension_kind = 'administrative', suspended_at = updated_at
 WHERE status = 'suspended';
ALTER TABLE isp.customers
    ADD CONSTRAINT customers_suspension_consistent CHECK (
        (status = 'suspended' AND suspension_kind IS NOT NULL AND suspended_at IS NOT NULL)
        OR (status <> 'suspended' AND suspension_kind IS NULL AND suspended_at IS NULL
            AND suspended_by IS NULL AND suspension_reason IS NULL));
-- (re-forced after the wallet backfill below)
GRANT UPDATE (suspension_kind, suspended_at, suspended_by, suspension_reason)
    ON isp.customers TO isp_app;

------------------------------------------------------------------------------
-- Shared helpers
------------------------------------------------------------------------------
-- Tax arithmetic, integer only, rounded half up once per invoice. Mirrors
-- isp_domain::billing so the database can refuse an invoice whose amounts
-- disagree with the ISP's tax settings.
CREATE FUNCTION isp.invoice_amounts(p_price bigint, p_mode text, p_rate integer)
RETURNS TABLE (net_minor bigint, tax_minor bigint, gross_minor bigint)
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE SET search_path = pg_catalog AS $$
DECLARE
    v_tax bigint;
BEGIN
    IF p_price IS NULL OR p_price < 0 OR p_mode IS NULL OR p_rate IS NULL OR p_rate < 0 THEN
        RAISE EXCEPTION 'invalid invoice amount inputs' USING ERRCODE = '22023';
    END IF;
    IF p_mode = 'none' THEN
        RETURN QUERY SELECT p_price, 0::bigint, p_price;
    ELSIF p_mode = 'inclusive' THEN
        v_tax := (2 * p_price * p_rate + (10000 + p_rate)) / (2 * (10000 + p_rate));
        RETURN QUERY SELECT p_price - v_tax, v_tax, p_price;
    ELSIF p_mode = 'exclusive' THEN
        v_tax := (2 * p_price * p_rate + 10000) / 20000;
        RETURN QUERY SELECT p_price, v_tax, p_price + v_tax;
    ELSE
        RAISE EXCEPTION 'invalid tax mode' USING ERRCODE = '22023';
    END IF;
END $$;
REVOKE ALL ON FUNCTION isp.invoice_amounts(bigint, text, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.invoice_amounts(bigint, text, integer) TO isp_app;

-- A payment's identity: the same tuple always gives the same fingerprint, and
-- who typed it in and the idempotency key are not part of it. Computed here
-- so the API cannot disagree with the database about what "the same payment"
-- means. received_at counts to the second.
CREATE FUNCTION isp.payment_fingerprint(
    p_customer uuid, p_amount bigint, p_currency text, p_method text,
    p_ref text, p_received_at timestamptz
) RETURNS bytea
LANGUAGE sql STABLE PARALLEL SAFE SET search_path = pg_catalog AS $$
    SELECT sha256(convert_to(jsonb_build_array('payment.v1', p_customer::text, p_amount,
        p_currency, p_method, p_ref, floor(extract(epoch FROM p_received_at))::bigint)::text, 'UTF8'))
$$;
REVOKE ALL ON FUNCTION isp.payment_fingerprint(uuid, bigint, text, text, text, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.payment_fingerprint(uuid, bigint, text, text, text, timestamptz) TO isp_app;

-- Journal lines of one entry as {"<account code>": {"d": debit, "c": credit}},
-- zero sides omitted. The billing record triggers below compare this with the
-- exact lines each kind of record must have.
CREATE FUNCTION isp.journal_totals(p_tenant uuid, p_entry uuid) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, isp AS $$
    SELECT coalesce(jsonb_object_agg(t.code,
        (CASE WHEN t.d > 0 THEN jsonb_build_object('d', t.d) ELSE '{}'::jsonb END)
        || (CASE WHEN t.c > 0 THEN jsonb_build_object('c', t.c) ELSE '{}'::jsonb END)), '{}'::jsonb)
    FROM (
        SELECT a.code, sum(l.debit_minor)::bigint AS d, sum(l.credit_minor)::bigint AS c
          FROM isp.journal_lines l
          JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id
         WHERE l.tenant_id = p_tenant AND l.entry_id = p_entry
         GROUP BY a.code
    ) t
$$;
REVOKE ALL ON FUNCTION isp.journal_totals(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.journal_totals(uuid, uuid) TO isp_app;

-- The same totals with debit and credit swapped (what a mirror entry holds).
CREATE FUNCTION isp.journal_swap(p_totals jsonb) RETURNS jsonb
LANGUAGE sql IMMUTABLE PARALLEL SAFE SET search_path = pg_catalog AS $$
    SELECT coalesce(jsonb_object_agg(e.key,
        (CASE WHEN e.value ? 'c' THEN jsonb_build_object('d', e.value -> 'c') ELSE '{}'::jsonb END)
        || (CASE WHEN e.value ? 'd' THEN jsonb_build_object('c', e.value -> 'd') ELSE '{}'::jsonb END)),
        '{}'::jsonb)
    FROM jsonb_each(p_totals) e
$$;
REVOKE ALL ON FUNCTION isp.journal_swap(jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.journal_swap(jsonb) TO isp_app;

-- Whether a user is an active owner of the ISP (for approvals and the
-- one separation-of-duties exception).
CREATE FUNCTION isp.is_active_owner(p_tenant uuid, p_user uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT EXISTS (SELECT 1 FROM isp.memberships m
        WHERE m.tenant_id = p_tenant AND m.user_id = p_user
          AND m.role_key = 'owner' AND m.status = 'active')
$$;
REVOKE ALL ON FUNCTION isp.is_active_owner(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.is_active_owner(uuid, uuid) TO isp_app;

------------------------------------------------------------------------------
-- Invoice numbers: one gap-free counter per ISP (INV-000123), never reused.
-- Reachable only through the function; an aborted transaction burns nothing.
------------------------------------------------------------------------------
CREATE TABLE isp.invoice_counters (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    last_number bigint NOT NULL DEFAULT 0 CHECK (last_number >= 0)
);
ALTER TABLE isp.invoice_counters ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON isp.invoice_counters FROM PUBLIC, isp_app;

CREATE FUNCTION isp.next_invoice_number(p_tenant uuid) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_number bigint;
BEGIN
    IF p_tenant IS NULL OR p_tenant IS DISTINCT FROM isp.current_tenant_id() THEN
        RAISE EXCEPTION 'not allowed' USING ERRCODE = '42501';
    END IF;
    INSERT INTO isp.invoice_counters (tenant_id) VALUES (p_tenant) ON CONFLICT (tenant_id) DO NOTHING;
    UPDATE isp.invoice_counters SET last_number = last_number + 1
     WHERE tenant_id = p_tenant RETURNING last_number INTO v_number;
    RETURN 'INV-' || repeat('0', greatest(6 - length(v_number::text), 0)) || v_number::text;
END $$;
REVOKE ALL ON FUNCTION isp.next_invoice_number(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.next_invoice_number(uuid) TO isp_app;

------------------------------------------------------------------------------
-- Subscriptions: one live PPPoE subscription per customer
------------------------------------------------------------------------------
CREATE TABLE isp.subscriptions (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    customer_id uuid NOT NULL,
    plan_id uuid NOT NULL,
    next_plan_id uuid,
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'cancelled')),
    anchor_day smallint CHECK (anchor_day BETWEEN 1 AND 31),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    cancelled_at timestamptz,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, plan_id) REFERENCES isp.service_plans (tenant_id, id),
    FOREIGN KEY (tenant_id, next_plan_id) REFERENCES isp.service_plans (tenant_id, id),
    CONSTRAINT subscriptions_cancelled_consistent CHECK ((status = 'cancelled') = (cancelled_at IS NOT NULL)),
    CONSTRAINT subscriptions_next_plan CHECK (next_plan_id IS NULL OR (status = 'active' AND next_plan_id <> plan_id))
);
CREATE UNIQUE INDEX subscriptions_one_live ON isp.subscriptions (tenant_id, customer_id) WHERE status = 'active';
CREATE INDEX subscriptions_customer_idx ON isp.subscriptions (tenant_id, customer_id);
ALTER TABLE isp.subscriptions ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.subscriptions FORCE ROW LEVEL SECURITY;
CREATE POLICY subscriptions_select ON isp.subscriptions FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY subscriptions_insert ON isp.subscriptions FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY subscriptions_update ON isp.subscriptions FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND status = 'active')
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.subscriptions TO isp_app;
GRANT UPDATE (plan_id, next_plan_id, status, anchor_day, revision, cancelled_at, updated_at)
    ON isp.subscriptions TO isp_app;

CREATE FUNCTION isp.validate_subscription() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_plan RECORD;
    v_customer_status text;
BEGIN
    IF TG_OP = 'UPDATE' AND (NEW.tenant_id, NEW.id, NEW.customer_id, NEW.created_by, NEW.created_at)
        IS DISTINCT FROM (OLD.tenant_id, OLD.id, OLD.customer_id, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'subscription identity is immutable' USING ERRCODE = '23514';
    END IF;
    IF TG_OP = 'INSERT' THEN
        SELECT status INTO v_customer_status FROM isp.customers
         WHERE tenant_id = NEW.tenant_id AND id = NEW.customer_id;
        IF v_customer_status IS NULL THEN
            RAISE EXCEPTION 'unknown customer' USING ERRCODE = '23503';
        END IF;
        IF v_customer_status NOT IN ('active', 'suspended') THEN
            RAISE EXCEPTION 'a closed customer cannot have a subscription' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF TG_OP = 'INSERT' OR NEW.plan_id IS DISTINCT FROM OLD.plan_id THEN
        SELECT kind, retired_at INTO v_plan FROM isp.service_plans
         WHERE tenant_id = NEW.tenant_id AND id = NEW.plan_id;
        IF v_plan.kind IS DISTINCT FROM 'pppoe' OR v_plan.retired_at IS NOT NULL THEN
            RAISE EXCEPTION 'a subscription needs a live PPPoE plan' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.next_plan_id IS NOT NULL AND (TG_OP = 'INSERT' OR NEW.next_plan_id IS DISTINCT FROM OLD.next_plan_id) THEN
        SELECT kind, retired_at INTO v_plan FROM isp.service_plans
         WHERE tenant_id = NEW.tenant_id AND id = NEW.next_plan_id;
        IF v_plan.kind IS DISTINCT FROM 'pppoe' OR v_plan.retired_at IS NOT NULL THEN
            RAISE EXCEPTION 'the next plan must be a live PPPoE plan' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_subscription() FROM PUBLIC;
CREATE TRIGGER subscriptions_validate BEFORE INSERT OR UPDATE ON isp.subscriptions
    FOR EACH ROW EXECUTE FUNCTION isp.validate_subscription();
CREATE TRIGGER subscriptions_no_delete BEFORE DELETE ON isp.subscriptions
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER subscriptions_no_truncate BEFORE TRUNCATE ON isp.subscriptions
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

------------------------------------------------------------------------------
-- Invoices: a demand with a snapshot of the terms it was sold under.
-- No paid flag and no period dates: paid means "has a live settlement", and
-- dates are fixed when it is settled. Only the void marker may be set, once.
------------------------------------------------------------------------------
CREATE TABLE isp.invoices (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    invoice_number text NOT NULL CHECK (invoice_number ~ '^INV-[0-9]{6,}$'),
    customer_id uuid NOT NULL,
    subscription_id uuid NOT NULL,
    sequence_no integer NOT NULL CHECK (sequence_no >= 1),
    kind text NOT NULL CHECK (kind IN ('regular', 'prepaid')),
    period_months smallint NOT NULL CHECK (period_months BETWEEN 1 AND 12),
    -- Snapshot of the plan terms at issue time.
    plan_id uuid NOT NULL,
    plan_revision bigint NOT NULL CHECK (plan_revision > 0),
    plan_name text NOT NULL CHECK (length(btrim(plan_name)) BETWEEN 1 AND 100),
    price_minor bigint NOT NULL CHECK (price_minor BETWEEN 1 AND 1000000000),
    down_kbps integer NOT NULL CHECK (down_kbps > 0),
    up_kbps integer NOT NULL CHECK (up_kbps > 0),
    data_cap_mb integer,
    fup_down_kbps integer,
    fup_up_kbps integer,
    grace_days smallint NOT NULL CHECK (grace_days BETWEEN 0 AND 30),
    grace_down_kbps integer,
    grace_up_kbps integer,
    -- Tax as applied to this invoice; later settings changes never touch it.
    tax_mode text NOT NULL CHECK (tax_mode IN ('none', 'inclusive', 'exclusive')),
    tax_rate_bp integer NOT NULL CHECK (tax_rate_bp BETWEEN 0 AND 5000),
    tax_name text NOT NULL CHECK (length(btrim(tax_name)) BETWEEN 1 AND 30),
    tax_registration text NOT NULL CHECK (length(tax_registration) <= 50),
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    tax_minor bigint NOT NULL CHECK (tax_minor >= 0),
    gross_minor bigint NOT NULL CHECK (gross_minor >= 1),
    currency char(3) NOT NULL DEFAULT 'KES' CHECK (currency = 'KES'),
    due_at timestamptz NOT NULL,
    issued_at timestamptz NOT NULL DEFAULT now(),
    -- Buying N periods at once: one key for the whole batch, so a repeated
    -- request returns the same invoices and a different N is a conflict.
    batch_key text CHECK (batch_key IS NULL OR length(batch_key) BETWEEN 1 AND 200),
    batch_fingerprint bytea CHECK (batch_fingerprint IS NULL OR octet_length(batch_fingerprint) = 32),
    created_by uuid REFERENCES isp.users (id),
    voided_at timestamptz,
    voided_by uuid REFERENCES isp.users (id),
    void_reason text CHECK (void_reason IS NULL OR length(btrim(void_reason)) BETWEEN 3 AND 200),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, invoice_number),
    UNIQUE (tenant_id, subscription_id, sequence_no),
    UNIQUE (tenant_id, id, customer_id),
    UNIQUE (tenant_id, id, subscription_id),
    UNIQUE (tenant_id, id, customer_id, subscription_id),
    FOREIGN KEY (tenant_id, subscription_id, customer_id)
        REFERENCES isp.subscriptions (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, plan_id) REFERENCES isp.service_plans (tenant_id, id),
    CONSTRAINT invoices_gross CHECK (gross_minor = net_minor + tax_minor),
    CONSTRAINT invoices_tax_mode CHECK (tax_mode = 'none' OR tax_rate_bp > 0),
    CONSTRAINT invoices_tax_none CHECK (tax_mode <> 'none' OR (tax_minor = 0 AND tax_rate_bp = 0)),
    CONSTRAINT invoices_batch CHECK ((batch_key IS NULL) = (batch_fingerprint IS NULL)),
    CONSTRAINT invoices_prepaid_batch CHECK (kind <> 'prepaid' OR batch_key IS NOT NULL),
    CONSTRAINT invoices_void_consistent CHECK ((voided_at IS NULL) = (void_reason IS NULL)
        AND (voided_by IS NULL OR voided_at IS NOT NULL))
);
CREATE UNIQUE INDEX invoices_batch_unique ON isp.invoices (tenant_id, batch_key, sequence_no)
    WHERE batch_key IS NOT NULL;
CREATE INDEX invoices_customer_idx ON isp.invoices (tenant_id, customer_id, sequence_no DESC);
CREATE INDEX invoices_due_idx ON isp.invoices (tenant_id, due_at, id) WHERE voided_at IS NULL;
CREATE INDEX invoices_listing_idx ON isp.invoices (tenant_id, issued_at DESC, id DESC);
ALTER TABLE isp.invoices ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.invoices FORCE ROW LEVEL SECURITY;
CREATE POLICY invoices_select ON isp.invoices FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY invoices_insert ON isp.invoices FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id()
        AND (created_by = isp.current_user_id() OR (created_by IS NULL AND isp.is_system_worker()))
        AND voided_at IS NULL);
CREATE POLICY invoices_void ON isp.invoices FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND voided_at IS NULL)
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.invoices TO isp_app;
GRANT UPDATE (voided_at, voided_by, void_reason) ON isp.invoices TO isp_app;

CREATE FUNCTION isp.validate_invoice() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_plan isp.service_plans%ROWTYPE;
    v_sub RECORD;
    v_expected RECORD;
    v_last integer;
BEGIN
    SELECT s.status, s.plan_id INTO v_sub FROM isp.subscriptions s
     WHERE s.tenant_id = NEW.tenant_id AND s.id = NEW.subscription_id;
    IF v_sub.status IS DISTINCT FROM 'active' THEN
        RAISE EXCEPTION 'invoices need an active subscription' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.customers c WHERE c.tenant_id = NEW.tenant_id
                   AND c.id = NEW.customer_id AND c.status <> 'closed') THEN
        RAISE EXCEPTION 'a closed customer cannot be invoiced' USING ERRCODE = '23514';
    END IF;
    -- Share-lock the plan row for the rest of the transaction, so the plan
    -- cannot change between this check and COMMIT: the snapshot is the truth.
    SELECT * INTO v_plan FROM isp.service_plans
     WHERE tenant_id = NEW.tenant_id AND id = NEW.plan_id FOR SHARE;
    IF NOT FOUND OR v_plan.kind <> 'pppoe' OR v_plan.retired_at IS NOT NULL THEN
        RAISE EXCEPTION 'invoices need a live PPPoE plan' USING ERRCODE = '23514';
    END IF;
    IF (NEW.plan_revision, NEW.plan_name, NEW.price_minor, NEW.period_months, NEW.down_kbps, NEW.up_kbps,
        NEW.data_cap_mb, NEW.fup_down_kbps, NEW.fup_up_kbps, NEW.grace_days, NEW.grace_down_kbps, NEW.grace_up_kbps)
       IS DISTINCT FROM
       (v_plan.revision, v_plan.name, v_plan.price_minor, v_plan.period_months, v_plan.down_kbps, v_plan.up_kbps,
        v_plan.data_cap_mb, v_plan.fup_down_kbps, v_plan.fup_up_kbps, v_plan.grace_days, v_plan.grace_down_kbps,
        v_plan.grace_up_kbps) THEN
        RAISE EXCEPTION 'invoice snapshot does not match the plan revision' USING ERRCODE = '23514';
    END IF;
    SELECT * INTO v_expected FROM isp.invoice_amounts(NEW.price_minor, NEW.tax_mode, NEW.tax_rate_bp);
    IF (NEW.net_minor, NEW.tax_minor, NEW.gross_minor)
       IS DISTINCT FROM (v_expected.net_minor, v_expected.tax_minor, v_expected.gross_minor) THEN
        RAISE EXCEPTION 'invoice amounts do not match the tax settings' USING ERRCODE = '23514';
    END IF;
    SELECT coalesce(max(sequence_no), 0) INTO v_last FROM isp.invoices
     WHERE tenant_id = NEW.tenant_id AND subscription_id = NEW.subscription_id;
    IF NEW.sequence_no <> v_last + 1 THEN
        RAISE EXCEPTION 'invoice sequence must continue from %', v_last USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_invoice() FROM PUBLIC;
CREATE TRIGGER invoices_validate BEFORE INSERT ON isp.invoices
    FOR EACH ROW EXECUTE FUNCTION isp.validate_invoice();

-- Update guard: nothing but a one-time void marker, and never on an invoice
-- that has a live settlement (reverse the payment instead). The settlement
-- table is defined below; the function is resolved when it first runs.
CREATE FUNCTION isp.guard_invoice_update() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF OLD.voided_at IS NOT NULL THEN
        RAISE EXCEPTION 'a voided invoice cannot change' USING ERRCODE = '23514';
    END IF;
    IF NEW.voided_at IS NULL OR NEW.void_reason IS NULL THEN
        RAISE EXCEPTION 'an invoice can only be voided with a reason' USING ERRCODE = '23514';
    END IF;
    IF (to_jsonb(NEW) - 'voided_at' - 'voided_by' - 'void_reason')
       IS DISTINCT FROM (to_jsonb(OLD) - 'voided_at' - 'voided_by' - 'void_reason') THEN
        RAISE EXCEPTION 'invoices are immutable' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (SELECT 1 FROM isp.invoice_settlements s
                WHERE s.tenant_id = OLD.tenant_id AND s.invoice_id = OLD.id
                  AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r
                                   WHERE r.tenant_id = s.tenant_id AND r.settlement_id = s.id)) THEN
        RAISE EXCEPTION 'a settled invoice cannot be voided; reverse the payment' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_invoice_update() FROM PUBLIC;
CREATE TRIGGER invoices_guard_update BEFORE UPDATE ON isp.invoices
    FOR EACH ROW EXECUTE FUNCTION isp.guard_invoice_update();
CREATE TRIGGER invoices_no_delete BEFORE DELETE ON isp.invoices
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER invoices_no_truncate BEFORE TRUNCATE ON isp.invoices
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

------------------------------------------------------------------------------
-- Payments: one row per money received. Immutable.
------------------------------------------------------------------------------
CREATE TABLE isp.payments (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    customer_id uuid NOT NULL,
    amount_minor bigint NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000000),
    currency char(3) NOT NULL DEFAULT 'KES' CHECK (currency = 'KES'),
    method text NOT NULL CHECK (method IN ('cash', 'mpesa', 'bank', 'other')),
    external_ref text CHECK (external_ref IS NULL OR length(external_ref) BETWEEN 1 AND 100),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    request_fingerprint bytea NOT NULL CHECK (octet_length(request_fingerprint) = 32),
    received_at timestamptz NOT NULL,
    recorded_by uuid REFERENCES isp.users (id),
    journal_entry_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    UNIQUE (tenant_id, method, external_ref),
    UNIQUE (tenant_id, journal_entry_id),
    UNIQUE (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id)
);
CREATE INDEX payments_customer_idx ON isp.payments (tenant_id, customer_id, received_at DESC, id DESC);
CREATE INDEX payments_listing_idx ON isp.payments (tenant_id, received_at DESC, id DESC);
ALTER TABLE isp.payments ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.payments FORCE ROW LEVEL SECURITY;
CREATE POLICY payments_select ON isp.payments FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
-- A payment with no human recorder (the 6C provider callback) is inserted by
-- the system worker only.
CREATE POLICY payments_insert ON isp.payments FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id()
        AND (recorded_by = isp.current_user_id() OR (recorded_by IS NULL AND isp.is_system_worker())));
GRANT SELECT, INSERT ON isp.payments TO isp_app;

CREATE FUNCTION isp.stamp_payment() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NEW.received_at > now() + interval '5 minutes' THEN
        RAISE EXCEPTION 'received_at is in the future' USING ERRCODE = '22023';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.customers c WHERE c.tenant_id = NEW.tenant_id
                   AND c.id = NEW.customer_id AND c.status <> 'closed') THEN
        RAISE EXCEPTION 'a closed customer cannot receive a payment' USING ERRCODE = '23514';
    END IF;
    NEW.request_fingerprint := isp.payment_fingerprint(NEW.customer_id, NEW.amount_minor,
        NEW.currency, NEW.method, NEW.external_ref, NEW.received_at);
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.stamp_payment() FROM PUBLIC;
CREATE TRIGGER payments_stamp BEFORE INSERT ON isp.payments
    FOR EACH ROW EXECUTE FUNCTION isp.stamp_payment();
CREATE TRIGGER payments_immutable BEFORE UPDATE OR DELETE ON isp.payments
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER payments_no_truncate BEFORE TRUNCATE ON isp.payments
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

------------------------------------------------------------------------------
-- Wallets: one per customer, created with the customer. The balance is a
-- cache of the movements, maintained by the movement trigger under the row
-- lock; nothing else can change it.
------------------------------------------------------------------------------
CREATE TABLE isp.wallets (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    customer_id uuid NOT NULL,
    balance_minor bigint NOT NULL DEFAULT 0 CHECK (balance_minor >= 0),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id)
);

-- Backfill before RLS is switched on for the new table, while customers is
-- still readable by the migration owner (see above).
INSERT INTO isp.wallets (tenant_id, customer_id) SELECT tenant_id, id FROM isp.customers;
ALTER TABLE isp.customers FORCE ROW LEVEL SECURITY;

ALTER TABLE isp.wallets ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.wallets FORCE ROW LEVEL SECURITY;
CREATE POLICY wallets_select ON isp.wallets FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
-- The definer triggers below act as the table owner, for the current tenant only.
CREATE POLICY wallets_owner_select ON isp.wallets FOR SELECT TO isp_migrator
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY wallets_owner_insert ON isp.wallets FOR INSERT TO isp_migrator
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY wallets_owner_update ON isp.wallets FOR UPDATE TO isp_migrator
    USING (tenant_id = isp.current_tenant_id()) WITH CHECK (tenant_id = isp.current_tenant_id());
-- isp_app may lock the row (SELECT ... FOR UPDATE needs a column UPDATE
-- privilege) but can change only updated_at; the guard below rejects the rest.
CREATE POLICY wallets_lock ON isp.wallets FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id()) WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT ON isp.wallets TO isp_app;
GRANT UPDATE (updated_at) ON isp.wallets TO isp_app;

CREATE FUNCTION isp.guard_wallet() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    -- Depth 2 means "called from inside the movement trigger". A direct
    -- statement runs at depth 1 and may not touch the balance.
    IF (NEW.tenant_id, NEW.customer_id, NEW.created_at) IS DISTINCT FROM (OLD.tenant_id, OLD.customer_id, OLD.created_at)
       OR ((NEW.balance_minor, NEW.revision) IS DISTINCT FROM (OLD.balance_minor, OLD.revision)
           AND pg_trigger_depth() < 2) THEN
        RAISE EXCEPTION 'a wallet balance changes only through wallet movements' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_wallet() FROM PUBLIC;
CREATE TRIGGER wallets_guard BEFORE UPDATE ON isp.wallets
    FOR EACH ROW EXECUTE FUNCTION isp.guard_wallet();
CREATE TRIGGER wallets_no_delete BEFORE DELETE ON isp.wallets
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wallets_no_truncate BEFORE TRUNCATE ON isp.wallets
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

CREATE FUNCTION isp.create_customer_wallet() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_previous text := coalesce(current_setting('app.tenant_id', true), '');
BEGIN
    -- Acts for the new customer's own ISP only, whoever created the customer.
    PERFORM set_config('app.tenant_id', NEW.tenant_id::text, true);
    INSERT INTO isp.wallets (tenant_id, customer_id) VALUES (NEW.tenant_id, NEW.id);
    PERFORM set_config('app.tenant_id', v_previous, true);
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.create_customer_wallet() FROM PUBLIC;
CREATE TRIGGER customers_create_wallet AFTER INSERT ON isp.customers
    FOR EACH ROW EXECUTE FUNCTION isp.create_customer_wallet();

------------------------------------------------------------------------------
-- Settlements and periods
------------------------------------------------------------------------------
-- Each time an invoice is paid from the wallet. The id is new every time, so
-- the journal key settle:{id} can never collide with a reversed settlement's.
-- A reversal is a row in settlement_reversals, not an edit of this row.
CREATE TABLE isp.invoice_settlements (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    invoice_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    subscription_id uuid NOT NULL,
    -- 1 for the first settlement of the invoice, 2 after a reversal, ...
    attempt_no integer NOT NULL CHECK (attempt_no >= 1),
    gross_minor bigint NOT NULL CHECK (gross_minor >= 1),
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    tax_minor bigint NOT NULL CHECK (tax_minor >= 0),
    journal_entry_id uuid NOT NULL,
    settled_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, invoice_id, attempt_no),
    UNIQUE (tenant_id, journal_entry_id),
    UNIQUE (tenant_id, id, invoice_id),
    UNIQUE (tenant_id, id, customer_id),
    UNIQUE (tenant_id, id, invoice_id, customer_id),
    FOREIGN KEY (tenant_id, invoice_id, customer_id, subscription_id)
        REFERENCES isp.invoices (tenant_id, id, customer_id, subscription_id),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    CONSTRAINT invoice_settlements_gross CHECK (gross_minor = net_minor + tax_minor)
);
CREATE INDEX invoice_settlements_customer_idx
    ON isp.invoice_settlements (tenant_id, customer_id, settled_at DESC, id DESC);
ALTER TABLE isp.invoice_settlements ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.invoice_settlements FORCE ROW LEVEL SECURITY;
CREATE POLICY invoice_settlements_select ON isp.invoice_settlements FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY invoice_settlements_insert ON isp.invoice_settlements FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.invoice_settlements TO isp_app;

CREATE FUNCTION isp.validate_settlement() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_invoice isp.invoices%ROWTYPE;
    v_prior integer;
BEGIN
    -- Lock the invoice: two settlements of one invoice serialise here.
    SELECT * INTO v_invoice FROM isp.invoices
     WHERE tenant_id = NEW.tenant_id AND id = NEW.invoice_id FOR UPDATE;
    IF NOT FOUND OR v_invoice.voided_at IS NOT NULL THEN
        RAISE EXCEPTION 'a voided invoice cannot be settled' USING ERRCODE = '23514';
    END IF;
    -- The amounts are the invoice's, whatever the caller sent.
    NEW.gross_minor := v_invoice.gross_minor;
    NEW.net_minor := v_invoice.net_minor;
    NEW.tax_minor := v_invoice.tax_minor;
    SELECT count(*) INTO v_prior FROM isp.invoice_settlements
     WHERE tenant_id = NEW.tenant_id AND invoice_id = NEW.invoice_id;
    IF NEW.attempt_no <> v_prior + 1 THEN
        RAISE EXCEPTION 'settlement attempt must be %', v_prior + 1 USING ERRCODE = '23514';
    END IF;
    -- Every earlier settlement of this invoice must have been reversed.
    IF EXISTS (SELECT 1 FROM isp.invoice_settlements s
                WHERE s.tenant_id = NEW.tenant_id AND s.invoice_id = NEW.invoice_id
                  AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r
                                   WHERE r.tenant_id = s.tenant_id AND r.settlement_id = s.id)) THEN
        RAISE EXCEPTION 'the invoice already has a live settlement' USING ERRCODE = '23505';
    END IF;
    -- Oldest first: an earlier invoice of the subscription must be settled
    -- (live) or voided before a later one.
    IF EXISTS (SELECT 1 FROM isp.invoices i
                WHERE i.tenant_id = NEW.tenant_id AND i.subscription_id = NEW.subscription_id
                  AND i.sequence_no < v_invoice.sequence_no AND i.voided_at IS NULL
                  AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements s
                                   WHERE s.tenant_id = i.tenant_id AND s.invoice_id = i.id
                                     AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r
                                                      WHERE r.tenant_id = s.tenant_id AND r.settlement_id = s.id))) THEN
        RAISE EXCEPTION 'older invoices must be settled first' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_settlement() FROM PUBLIC;
CREATE TRIGGER invoice_settlements_validate BEFORE INSERT ON isp.invoice_settlements
    FOR EACH ROW EXECUTE FUNCTION isp.validate_settlement();
CREATE TRIGGER invoice_settlements_immutable BEFORE UPDATE OR DELETE ON isp.invoice_settlements
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER invoice_settlements_no_truncate BEFORE TRUNCATE ON isp.invoice_settlements
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

-- Append-only: a period is never updated. Its snapshot is copied from the
-- invoice by the trigger, so it cannot differ from what was sold.
CREATE TABLE isp.subscription_periods (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    subscription_id uuid NOT NULL,
    invoice_id uuid NOT NULL,
    settlement_id uuid NOT NULL,
    starts_at timestamptz NOT NULL,
    ends_at timestamptz NOT NULL,
    plan_id uuid NOT NULL,
    plan_revision bigint NOT NULL,
    price_minor bigint NOT NULL,
    down_kbps integer NOT NULL,
    up_kbps integer NOT NULL,
    data_cap_mb integer,
    fup_down_kbps integer,
    fup_up_kbps integer,
    grace_days smallint NOT NULL,
    grace_down_kbps integer,
    grace_up_kbps integer,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, settlement_id),
    UNIQUE (tenant_id, id, subscription_id),
    UNIQUE (tenant_id, id, settlement_id),
    FOREIGN KEY (tenant_id, invoice_id, subscription_id)
        REFERENCES isp.invoices (tenant_id, id, subscription_id),
    FOREIGN KEY (tenant_id, settlement_id, invoice_id)
        REFERENCES isp.invoice_settlements (tenant_id, id, invoice_id),
    CONSTRAINT subscription_periods_range CHECK (ends_at > starts_at)
);
CREATE INDEX subscription_periods_sub_idx ON isp.subscription_periods (tenant_id, subscription_id, starts_at);
ALTER TABLE isp.subscription_periods ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.subscription_periods FORCE ROW LEVEL SECURITY;
CREATE POLICY subscription_periods_select ON isp.subscription_periods FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY subscription_periods_insert ON isp.subscription_periods FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.subscription_periods TO isp_app;

CREATE FUNCTION isp.stamp_period() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_invoice isp.invoices%ROWTYPE;
BEGIN
    SELECT * INTO v_invoice FROM isp.invoices
     WHERE tenant_id = NEW.tenant_id AND id = NEW.invoice_id;
    NEW.plan_id := v_invoice.plan_id;
    NEW.plan_revision := v_invoice.plan_revision;
    NEW.price_minor := v_invoice.price_minor;
    NEW.down_kbps := v_invoice.down_kbps;
    NEW.up_kbps := v_invoice.up_kbps;
    NEW.data_cap_mb := v_invoice.data_cap_mb;
    NEW.fup_down_kbps := v_invoice.fup_down_kbps;
    NEW.fup_up_kbps := v_invoice.fup_up_kbps;
    NEW.grace_days := v_invoice.grace_days;
    NEW.grace_down_kbps := v_invoice.grace_down_kbps;
    NEW.grace_up_kbps := v_invoice.grace_up_kbps;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.stamp_period() FROM PUBLIC;
CREATE TRIGGER subscription_periods_stamp BEFORE INSERT ON isp.subscription_periods
    FOR EACH ROW EXECUTE FUNCTION isp.stamp_period();
CREATE TRIGGER subscription_periods_immutable BEFORE UPDATE OR DELETE ON isp.subscription_periods
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER subscription_periods_no_truncate BEFORE TRUNCATE ON isp.subscription_periods
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

------------------------------------------------------------------------------
-- Reversals (compensating records)
------------------------------------------------------------------------------
CREATE TABLE isp.payment_reversals (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    payment_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 3 AND 500),
    reversed_by uuid NOT NULL REFERENCES isp.users (id),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    request_fingerprint bytea NOT NULL CHECK (octet_length(request_fingerprint) = 32),
    journal_entry_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, payment_id),
    UNIQUE (tenant_id, idempotency_key),
    UNIQUE (tenant_id, journal_entry_id),
    UNIQUE (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, payment_id, customer_id) REFERENCES isp.payments (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id)
);
ALTER TABLE isp.payment_reversals ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.payment_reversals FORCE ROW LEVEL SECURITY;
CREATE POLICY payment_reversals_select ON isp.payment_reversals FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY payment_reversals_insert ON isp.payment_reversals FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND reversed_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.payment_reversals TO isp_app;

CREATE FUNCTION isp.validate_payment_reversal() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_recorded_by uuid;
BEGIN
    -- Separation of duties, from the stored recorder, never from the request:
    -- nobody reverses a payment they recorded, except an active owner.
    SELECT recorded_by INTO v_recorded_by FROM isp.payments
     WHERE tenant_id = NEW.tenant_id AND id = NEW.payment_id;
    IF v_recorded_by IS NOT NULL AND v_recorded_by = NEW.reversed_by
       AND NOT isp.is_active_owner(NEW.tenant_id, NEW.reversed_by) THEN
        RAISE EXCEPTION 'only an owner may reverse a payment they recorded' USING ERRCODE = '42501';
    END IF;
    NEW.request_fingerprint := sha256(convert_to(
        jsonb_build_array('payment_reversal.v1', NEW.payment_id::text, NEW.reason)::text, 'UTF8'));
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_payment_reversal() FROM PUBLIC;
CREATE TRIGGER payment_reversals_validate BEFORE INSERT ON isp.payment_reversals
    FOR EACH ROW EXECUTE FUNCTION isp.validate_payment_reversal();
CREATE TRIGGER payment_reversals_immutable BEFORE UPDATE OR DELETE ON isp.payment_reversals
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER payment_reversals_no_truncate BEFORE TRUNCATE ON isp.payment_reversals
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

-- Unwinding one settlement during a payment reversal. The amounts are what
-- the settlement still holds: its gross less any prorated refund already
-- credited for its period. When a refund returned all of it, there is
-- nothing to unwind in the wallet or journal and both are null.
CREATE TABLE isp.settlement_reversals (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    settlement_id uuid NOT NULL,
    payment_reversal_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    unwound_gross_minor bigint NOT NULL CHECK (unwound_gross_minor >= 0),
    unwound_net_minor bigint NOT NULL CHECK (unwound_net_minor >= 0),
    unwound_tax_minor bigint NOT NULL CHECK (unwound_tax_minor >= 0),
    journal_entry_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, settlement_id),
    UNIQUE (tenant_id, journal_entry_id),
    UNIQUE (tenant_id, id, customer_id),
    UNIQUE (tenant_id, id, settlement_id),
    FOREIGN KEY (tenant_id, settlement_id, customer_id)
        REFERENCES isp.invoice_settlements (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, payment_reversal_id, customer_id)
        REFERENCES isp.payment_reversals (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    CONSTRAINT settlement_reversals_parts CHECK (unwound_gross_minor = unwound_net_minor + unwound_tax_minor),
    CONSTRAINT settlement_reversals_journal CHECK ((journal_entry_id IS NOT NULL) = (unwound_gross_minor > 0))
);
CREATE INDEX settlement_reversals_payment_idx ON isp.settlement_reversals (tenant_id, payment_reversal_id);
ALTER TABLE isp.settlement_reversals ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.settlement_reversals FORCE ROW LEVEL SECURITY;
CREATE POLICY settlement_reversals_select ON isp.settlement_reversals FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY settlement_reversals_insert ON isp.settlement_reversals FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.settlement_reversals TO isp_app;

------------------------------------------------------------------------------
-- Wallet adjustments (staff credit or debit) and prorated refunds
------------------------------------------------------------------------------
CREATE TABLE isp.wallet_adjustments (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    customer_id uuid NOT NULL,
    -- Positive credits the wallet, negative debits it.
    amount_minor bigint NOT NULL CHECK (amount_minor <> 0 AND abs(amount_minor) <= 1000000000000),
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 3 AND 500),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    approved_by uuid REFERENCES isp.users (id),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    request_fingerprint bytea NOT NULL CHECK (octet_length(request_fingerprint) = 32),
    journal_entry_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    UNIQUE (tenant_id, journal_entry_id),
    UNIQUE (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    CONSTRAINT wallet_adjustments_approver CHECK (approved_by IS NULL OR approved_by <> created_by)
);
CREATE INDEX wallet_adjustments_customer_idx ON isp.wallet_adjustments (tenant_id, customer_id, created_at DESC);
ALTER TABLE isp.wallet_adjustments ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.wallet_adjustments FORCE ROW LEVEL SECURITY;
CREATE POLICY wallet_adjustments_select ON isp.wallet_adjustments FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY wallet_adjustments_insert ON isp.wallet_adjustments FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.wallet_adjustments TO isp_app;

-- The finance limit: the owner may adjust any amount; anyone else only up to
-- the ISP's limit (default 0), or with an active owner's approval.
CREATE FUNCTION isp.validate_wallet_adjustment() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_limit bigint;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM isp.customers c WHERE c.tenant_id = NEW.tenant_id
                   AND c.id = NEW.customer_id AND c.status <> 'closed') THEN
        RAISE EXCEPTION 'a closed customer cannot be adjusted' USING ERRCODE = '23514';
    END IF;
    SELECT coalesce((SELECT finance_adjust_limit_minor FROM isp.service_settings
                      WHERE tenant_id = NEW.tenant_id), 0) INTO v_limit;
    IF NOT isp.is_active_owner(NEW.tenant_id, NEW.created_by)
       AND abs(NEW.amount_minor) > v_limit
       AND (NEW.approved_by IS NULL OR NOT isp.is_active_owner(NEW.tenant_id, NEW.approved_by)) THEN
        RAISE EXCEPTION 'this adjustment needs an owner' USING ERRCODE = '42501';
    END IF;
    NEW.request_fingerprint := sha256(convert_to(jsonb_build_array('wallet_adjustment.v1',
        NEW.customer_id::text, NEW.amount_minor, NEW.reason)::text, 'UTF8'));
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_wallet_adjustment() FROM PUBLIC;
CREATE TRIGGER wallet_adjustments_validate BEFORE INSERT ON isp.wallet_adjustments
    FOR EACH ROW EXECUTE FUNCTION isp.validate_wallet_adjustment();
CREATE TRIGGER wallet_adjustments_immutable BEFORE UPDATE OR DELETE ON isp.wallet_adjustments
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wallet_adjustments_no_truncate BEFORE TRUNCATE ON isp.wallet_adjustments
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

-- Prorated wallet credit for unused time. Never money out.
CREATE TABLE isp.period_refunds (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    period_id uuid NOT NULL,
    settlement_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    effective_at timestamptz NOT NULL,
    days_credited integer NOT NULL CHECK (days_credited >= 1),
    credit_minor bigint NOT NULL CHECK (credit_minor >= 1),
    revenue_part_minor bigint NOT NULL CHECK (revenue_part_minor >= 0),
    tax_part_minor bigint NOT NULL CHECK (tax_part_minor >= 0),
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 3 AND 500),
    requested_by uuid NOT NULL REFERENCES isp.users (id),
    approved_by uuid REFERENCES isp.users (id),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    request_fingerprint bytea NOT NULL CHECK (octet_length(request_fingerprint) = 32),
    journal_entry_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, period_id),
    UNIQUE (tenant_id, idempotency_key),
    UNIQUE (tenant_id, journal_entry_id),
    UNIQUE (tenant_id, id, customer_id),
    UNIQUE (tenant_id, id, period_id),
    FOREIGN KEY (tenant_id, period_id, settlement_id)
        REFERENCES isp.subscription_periods (tenant_id, id, settlement_id),
    FOREIGN KEY (tenant_id, settlement_id, customer_id)
        REFERENCES isp.invoice_settlements (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    CONSTRAINT period_refunds_parts CHECK (credit_minor = revenue_part_minor + tax_part_minor),
    CONSTRAINT period_refunds_approver CHECK (approved_by IS NULL OR approved_by <> requested_by)
);
ALTER TABLE isp.period_refunds ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.period_refunds FORCE ROW LEVEL SECURITY;
CREATE POLICY period_refunds_select ON isp.period_refunds FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY period_refunds_insert ON isp.period_refunds FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND requested_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.period_refunds TO isp_app;

CREATE FUNCTION isp.validate_refund() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_settlement isp.invoice_settlements%ROWTYPE;
    v_period isp.subscription_periods%ROWTYPE;
    v_limit bigint;
BEGIN
    SELECT * INTO v_settlement FROM isp.invoice_settlements
     WHERE tenant_id = NEW.tenant_id AND id = NEW.settlement_id;
    IF EXISTS (SELECT 1 FROM isp.settlement_reversals r
                WHERE r.tenant_id = NEW.tenant_id AND r.settlement_id = NEW.settlement_id) THEN
        RAISE EXCEPTION 'a reversed settlement cannot be refunded' USING ERRCODE = '23514';
    END IF;
    IF NEW.credit_minor > v_settlement.gross_minor
       OR NEW.revenue_part_minor > v_settlement.net_minor
       OR NEW.tax_part_minor > v_settlement.tax_minor THEN
        RAISE EXCEPTION 'a refund cannot exceed what was settled' USING ERRCODE = '23514';
    END IF;
    SELECT * INTO v_period FROM isp.subscription_periods
     WHERE tenant_id = NEW.tenant_id AND id = NEW.period_id;
    IF NEW.effective_at >= v_period.ends_at THEN
        RAISE EXCEPTION 'a period that has ended has nothing to refund' USING ERRCODE = '23514';
    END IF;
    -- Only the last effective period of a subscription may be refunded.
    IF EXISTS (SELECT 1 FROM isp.effective_periods e
                WHERE e.tenant_id = NEW.tenant_id AND e.subscription_id = v_period.subscription_id
                  AND e.period_id <> NEW.period_id AND e.eff_ends_at > e.starts_at
                  AND e.starts_at >= v_period.ends_at) THEN
        RAISE EXCEPTION 'only the last period of a subscription can be refunded' USING ERRCODE = '23514';
    END IF;
    SELECT coalesce((SELECT finance_adjust_limit_minor FROM isp.service_settings
                      WHERE tenant_id = NEW.tenant_id), 0) INTO v_limit;
    IF NOT isp.is_active_owner(NEW.tenant_id, NEW.requested_by)
       AND NEW.credit_minor > v_limit
       AND (NEW.approved_by IS NULL OR NOT isp.is_active_owner(NEW.tenant_id, NEW.approved_by)) THEN
        RAISE EXCEPTION 'this refund needs an owner' USING ERRCODE = '42501';
    END IF;
    NEW.request_fingerprint := sha256(convert_to(jsonb_build_array('period_refund.v1',
        NEW.period_id::text, floor(extract(epoch FROM NEW.effective_at))::bigint, NEW.reason)::text, 'UTF8'));
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_refund() FROM PUBLIC;
CREATE TRIGGER period_refunds_validate BEFORE INSERT ON isp.period_refunds
    FOR EACH ROW EXECUTE FUNCTION isp.validate_refund();
CREATE TRIGGER period_refunds_immutable BEFORE UPDATE OR DELETE ON isp.period_refunds
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER period_refunds_no_truncate BEFORE TRUNCATE ON isp.period_refunds
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

-- A period's own range is never edited. A refund or a reversal cuts it with
-- one adjustment row: `voided` (the period had not started) or `truncated`.
CREATE TABLE isp.period_adjustments (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    period_id uuid NOT NULL,
    subscription_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('truncated', 'voided')),
    effective_at timestamptz NOT NULL,
    settlement_reversal_id uuid,
    refund_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, period_id),
    FOREIGN KEY (tenant_id, period_id, subscription_id)
        REFERENCES isp.subscription_periods (tenant_id, id, subscription_id),
    FOREIGN KEY (tenant_id, settlement_reversal_id) REFERENCES isp.settlement_reversals (tenant_id, id),
    FOREIGN KEY (tenant_id, refund_id, period_id) REFERENCES isp.period_refunds (tenant_id, id, period_id),
    CONSTRAINT period_adjustments_cause CHECK ((settlement_reversal_id IS NULL) <> (refund_id IS NULL))
);
ALTER TABLE isp.period_adjustments ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.period_adjustments FORCE ROW LEVEL SECURITY;
CREATE POLICY period_adjustments_select ON isp.period_adjustments FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY period_adjustments_insert ON isp.period_adjustments FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.period_adjustments TO isp_app;

CREATE FUNCTION isp.validate_period_adjustment() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_period isp.subscription_periods%ROWTYPE;
BEGIN
    SELECT * INTO v_period FROM isp.subscription_periods
     WHERE tenant_id = NEW.tenant_id AND id = NEW.period_id;
    IF NEW.kind = 'voided' AND NEW.effective_at > v_period.starts_at THEN
        RAISE EXCEPTION 'only a period that has not started can be voided' USING ERRCODE = '23514';
    END IF;
    IF NEW.kind = 'truncated'
       AND NOT (NEW.effective_at > v_period.starts_at AND NEW.effective_at < v_period.ends_at) THEN
        RAISE EXCEPTION 'a truncation must fall inside the period' USING ERRCODE = '23514';
    END IF;
    IF NEW.settlement_reversal_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM isp.settlement_reversals r
         WHERE r.tenant_id = NEW.tenant_id AND r.id = NEW.settlement_reversal_id
           AND r.settlement_id = v_period.settlement_id) THEN
        RAISE EXCEPTION 'the reversal is for a different settlement' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_period_adjustment() FROM PUBLIC;
CREATE TRIGGER period_adjustments_validate BEFORE INSERT ON isp.period_adjustments
    FOR EACH ROW EXECUTE FUNCTION isp.validate_period_adjustment();
CREATE TRIGGER period_adjustments_immutable BEFORE UPDATE OR DELETE ON isp.period_adjustments
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER period_adjustments_no_truncate BEFORE TRUNCATE ON isp.period_adjustments
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

-- A period's effective range: its own range cut by its adjustment, if any.
-- A voided period is empty (it ends where it starts).
CREATE VIEW isp.effective_periods WITH (security_invoker = true) AS
SELECT p.tenant_id,
       p.id AS period_id,
       p.subscription_id,
       p.settlement_id,
       p.starts_at,
       p.ends_at AS planned_ends_at,
       CASE a.kind
           WHEN 'voided' THEN p.starts_at
           WHEN 'truncated' THEN greatest(p.starts_at, least(p.ends_at, a.effective_at))
           ELSE p.ends_at
       END AS eff_ends_at,
       p.grace_days
  FROM isp.subscription_periods p
  LEFT JOIN isp.period_adjustments a ON a.tenant_id = p.tenant_id AND a.period_id = p.id;
GRANT SELECT ON isp.effective_periods TO isp_app;

-- Two effective periods of one subscription never overlap, checked at COMMIT
-- so the rule holds even if application code is wrong.
CREATE FUNCTION isp.check_period_overlap() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM isp.effective_periods a
          JOIN isp.effective_periods b
            ON b.tenant_id = a.tenant_id AND b.subscription_id = a.subscription_id
           AND b.period_id > a.period_id
         WHERE a.tenant_id = NEW.tenant_id AND a.subscription_id = NEW.subscription_id
           AND tstzrange(a.starts_at, a.eff_ends_at, '[)') && tstzrange(b.starts_at, b.eff_ends_at, '[)')
    ) THEN
        RAISE EXCEPTION 'effective subscription periods must not overlap' USING ERRCODE = 'exclusion_violation';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_period_overlap() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER subscription_periods_no_overlap
    AFTER INSERT ON isp.subscription_periods
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION isp.check_period_overlap();
CREATE CONSTRAINT TRIGGER period_adjustments_no_overlap
    AFTER INSERT ON isp.period_adjustments
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION isp.check_period_overlap();

------------------------------------------------------------------------------
-- Wallet movements: the only way a wallet changes. Append-only.
------------------------------------------------------------------------------
CREATE TABLE isp.wallet_movements (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    customer_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('payment', 'invoice_settlement', 'adjustment', 'reversal', 'refund')),
    amount_minor bigint NOT NULL CHECK (amount_minor <> 0),
    -- Set by the trigger: the balance after this movement and its place in
    -- the wallet's history.
    balance_after_minor bigint NOT NULL CHECK (balance_after_minor >= 0),
    wallet_revision bigint NOT NULL CHECK (wallet_revision >= 1),
    payment_id uuid,
    settlement_id uuid,
    adjustment_id uuid,
    payment_reversal_id uuid,
    settlement_reversal_id uuid,
    refund_id uuid,
    compensates_movement_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, customer_id, wallet_revision),
    UNIQUE (tenant_id, compensates_movement_id),
    UNIQUE (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.wallets (tenant_id, customer_id),
    FOREIGN KEY (tenant_id, payment_id, customer_id) REFERENCES isp.payments (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, settlement_id, customer_id)
        REFERENCES isp.invoice_settlements (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, adjustment_id, customer_id)
        REFERENCES isp.wallet_adjustments (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, payment_reversal_id, customer_id)
        REFERENCES isp.payment_reversals (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, settlement_reversal_id, customer_id)
        REFERENCES isp.settlement_reversals (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, refund_id, customer_id) REFERENCES isp.period_refunds (tenant_id, id, customer_id),
    FOREIGN KEY (tenant_id, compensates_movement_id, customer_id)
        REFERENCES isp.wallet_movements (tenant_id, id, customer_id),
    -- Exactly the source that matches the kind, and the right sign.
    CONSTRAINT wallet_movements_source CHECK (
        (kind = 'payment' AND amount_minor > 0 AND payment_id IS NOT NULL
            AND settlement_id IS NULL AND adjustment_id IS NULL AND payment_reversal_id IS NULL
            AND settlement_reversal_id IS NULL AND refund_id IS NULL AND compensates_movement_id IS NULL)
        OR (kind = 'invoice_settlement' AND amount_minor < 0 AND settlement_id IS NOT NULL
            AND payment_id IS NULL AND adjustment_id IS NULL AND payment_reversal_id IS NULL
            AND settlement_reversal_id IS NULL AND refund_id IS NULL AND compensates_movement_id IS NULL)
        OR (kind = 'adjustment' AND adjustment_id IS NOT NULL
            AND payment_id IS NULL AND settlement_id IS NULL AND payment_reversal_id IS NULL
            AND settlement_reversal_id IS NULL AND refund_id IS NULL AND compensates_movement_id IS NULL)
        OR (kind = 'refund' AND amount_minor > 0 AND refund_id IS NOT NULL
            AND payment_id IS NULL AND settlement_id IS NULL AND adjustment_id IS NULL
            AND payment_reversal_id IS NULL AND settlement_reversal_id IS NULL AND compensates_movement_id IS NULL)
        OR (kind = 'reversal' AND compensates_movement_id IS NOT NULL
            AND payment_id IS NULL AND settlement_id IS NULL AND adjustment_id IS NULL AND refund_id IS NULL
            AND ((payment_reversal_id IS NOT NULL AND settlement_reversal_id IS NULL AND amount_minor < 0)
              OR (settlement_reversal_id IS NOT NULL AND payment_reversal_id IS NULL AND amount_minor > 0)))
    )
);
CREATE UNIQUE INDEX wallet_movements_one_per_payment ON isp.wallet_movements (tenant_id, payment_id) WHERE payment_id IS NOT NULL;
CREATE UNIQUE INDEX wallet_movements_one_per_settlement ON isp.wallet_movements (tenant_id, settlement_id) WHERE settlement_id IS NOT NULL;
CREATE UNIQUE INDEX wallet_movements_one_per_adjustment ON isp.wallet_movements (tenant_id, adjustment_id) WHERE adjustment_id IS NOT NULL;
CREATE UNIQUE INDEX wallet_movements_one_per_payment_reversal ON isp.wallet_movements (tenant_id, payment_reversal_id) WHERE payment_reversal_id IS NOT NULL;
CREATE UNIQUE INDEX wallet_movements_one_per_settlement_reversal ON isp.wallet_movements (tenant_id, settlement_reversal_id) WHERE settlement_reversal_id IS NOT NULL;
CREATE UNIQUE INDEX wallet_movements_one_per_refund ON isp.wallet_movements (tenant_id, refund_id) WHERE refund_id IS NOT NULL;
CREATE INDEX wallet_movements_history_idx ON isp.wallet_movements (tenant_id, customer_id, wallet_revision DESC);
ALTER TABLE isp.wallet_movements ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.wallet_movements FORCE ROW LEVEL SECURITY;
CREATE POLICY wallet_movements_select ON isp.wallet_movements FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY wallet_movements_insert ON isp.wallet_movements FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.wallet_movements TO isp_app;

-- Step 1 (runs first, as the caller): the movement must equal its source.
CREATE FUNCTION isp.validate_wallet_movement() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_expected bigint;
    v_original isp.wallet_movements%ROWTYPE;
    v_settlement_id uuid;
BEGIN
    IF NEW.kind = 'payment' THEN
        SELECT amount_minor INTO v_expected FROM isp.payments
         WHERE tenant_id = NEW.tenant_id AND id = NEW.payment_id;
    ELSIF NEW.kind = 'invoice_settlement' THEN
        SELECT -gross_minor INTO v_expected FROM isp.invoice_settlements
         WHERE tenant_id = NEW.tenant_id AND id = NEW.settlement_id;
    ELSIF NEW.kind = 'adjustment' THEN
        SELECT amount_minor INTO v_expected FROM isp.wallet_adjustments
         WHERE tenant_id = NEW.tenant_id AND id = NEW.adjustment_id;
    ELSIF NEW.kind = 'refund' THEN
        SELECT credit_minor INTO v_expected FROM isp.period_refunds
         WHERE tenant_id = NEW.tenant_id AND id = NEW.refund_id;
    ELSIF NEW.payment_reversal_id IS NOT NULL THEN
        SELECT -p.amount_minor INTO v_expected FROM isp.payment_reversals r
          JOIN isp.payments p ON p.tenant_id = r.tenant_id AND p.id = r.payment_id
         WHERE r.tenant_id = NEW.tenant_id AND r.id = NEW.payment_reversal_id;
    ELSE
        SELECT unwound_gross_minor, settlement_id INTO v_expected, v_settlement_id
          FROM isp.settlement_reversals
         WHERE tenant_id = NEW.tenant_id AND id = NEW.settlement_reversal_id;
    END IF;
    IF v_expected IS DISTINCT FROM NEW.amount_minor THEN
        RAISE EXCEPTION 'the movement does not match its source' USING ERRCODE = '23514';
    END IF;
    IF NEW.kind = 'reversal' THEN
        SELECT * INTO v_original FROM isp.wallet_movements
         WHERE tenant_id = NEW.tenant_id AND id = NEW.compensates_movement_id;
        IF NEW.payment_reversal_id IS NOT NULL THEN
            IF v_original.payment_id IS NULL OR NOT EXISTS (
                SELECT 1 FROM isp.payment_reversals r
                 WHERE r.tenant_id = NEW.tenant_id AND r.id = NEW.payment_reversal_id
                   AND r.payment_id = v_original.payment_id) THEN
                RAISE EXCEPTION 'a payment reversal compensates that payment''s movement' USING ERRCODE = '23514';
            END IF;
        ELSIF v_original.settlement_id IS DISTINCT FROM v_settlement_id THEN
            RAISE EXCEPTION 'a settlement reversal compensates that settlement''s movement' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.validate_wallet_movement() FROM PUBLIC;
CREATE TRIGGER wallet_movements_1_validate BEFORE INSERT ON isp.wallet_movements
    FOR EACH ROW EXECUTE FUNCTION isp.validate_wallet_movement();

-- Step 2 (runs second, as the table owner): apply it to the wallet under the
-- row lock. The balance can never go below zero, so a debit that the wallet
-- cannot cover fails the whole transaction.
CREATE FUNCTION isp.apply_wallet_movement() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_balance bigint;
    v_revision bigint;
BEGIN
    IF NEW.tenant_id IS DISTINCT FROM isp.current_tenant_id() THEN
        RAISE EXCEPTION 'not allowed' USING ERRCODE = '42501';
    END IF;
    SELECT balance_minor, revision INTO v_balance, v_revision FROM isp.wallets
     WHERE tenant_id = NEW.tenant_id AND customer_id = NEW.customer_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the customer has no wallet' USING ERRCODE = '23503';
    END IF;
    IF v_balance + NEW.amount_minor < 0 THEN
        RAISE EXCEPTION 'the wallet cannot go below zero' USING ERRCODE = '23514';
    END IF;
    NEW.balance_after_minor := v_balance + NEW.amount_minor;
    NEW.wallet_revision := v_revision + 1;
    UPDATE isp.wallets SET balance_minor = NEW.balance_after_minor, revision = NEW.wallet_revision,
           updated_at = now()
     WHERE tenant_id = NEW.tenant_id AND customer_id = NEW.customer_id;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.apply_wallet_movement() FROM PUBLIC;
CREATE TRIGGER wallet_movements_2_apply BEFORE INSERT ON isp.wallet_movements
    FOR EACH ROW EXECUTE FUNCTION isp.apply_wallet_movement();
CREATE TRIGGER wallet_movements_immutable BEFORE UPDATE OR DELETE ON isp.wallet_movements
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER wallet_movements_no_truncate BEFORE TRUNCATE ON isp.wallet_movements
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

------------------------------------------------------------------------------
-- Journal backing, checked at COMMIT.
--
-- Every money record needs a journal entry with exactly the lines its kind
-- requires, and its wallet movement. Together with the movement rules above
-- this keeps the sum of wallet balances equal to the "Customer wallets"
-- journal balance (account 2100) by construction.
------------------------------------------------------------------------------
CREATE FUNCTION isp.check_payment_backing() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_totals jsonb;
    v_asset jsonb;
BEGIN
    v_totals := isp.journal_totals(NEW.tenant_id, NEW.journal_entry_id);
    v_asset := v_totals - '2100';
    IF v_totals -> '2100' IS DISTINCT FROM jsonb_build_object('c', NEW.amount_minor)
       OR (SELECT count(*) FROM jsonb_object_keys(v_asset)) <> 1
       OR NOT (v_asset ?| ARRAY['1010', '1020', '1030'])
       OR (SELECT e.value FROM jsonb_each(v_asset) e) IS DISTINCT FROM jsonb_build_object('d', NEW.amount_minor) THEN
        RAISE EXCEPTION 'the payment journal entry must debit cash, M-Pesa or bank and credit customer wallets by the amount'
            USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.wallet_movements m WHERE m.tenant_id = NEW.tenant_id
                   AND m.payment_id = NEW.id AND m.amount_minor = NEW.amount_minor) THEN
        RAISE EXCEPTION 'a payment needs its wallet movement' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_payment_backing() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER payments_backing AFTER INSERT ON isp.payments
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_payment_backing();

CREATE FUNCTION isp.check_settlement_backing() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_expected jsonb;
BEGIN
    v_expected := jsonb_build_object('2100', jsonb_build_object('d', NEW.gross_minor));
    IF NEW.net_minor > 0 THEN
        v_expected := v_expected || jsonb_build_object('4100', jsonb_build_object('c', NEW.net_minor));
    END IF;
    IF NEW.tax_minor > 0 THEN
        v_expected := v_expected || jsonb_build_object('2200', jsonb_build_object('c', NEW.tax_minor));
    END IF;
    IF isp.journal_totals(NEW.tenant_id, NEW.journal_entry_id) IS DISTINCT FROM v_expected THEN
        RAISE EXCEPTION 'the settlement journal entry must debit customer wallets and credit revenue and tax'
            USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.subscription_periods p
                    WHERE p.tenant_id = NEW.tenant_id AND p.settlement_id = NEW.id) THEN
        RAISE EXCEPTION 'a settlement needs its period' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.wallet_movements m WHERE m.tenant_id = NEW.tenant_id
                   AND m.settlement_id = NEW.id AND m.amount_minor = -NEW.gross_minor) THEN
        RAISE EXCEPTION 'a settlement needs its wallet movement' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_settlement_backing() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER invoice_settlements_backing AFTER INSERT ON isp.invoice_settlements
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_settlement_backing();

CREATE FUNCTION isp.check_adjustment_backing() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_expected jsonb;
BEGIN
    IF NEW.amount_minor > 0 THEN
        v_expected := jsonb_build_object('2100', jsonb_build_object('c', NEW.amount_minor),
                                         '4900', jsonb_build_object('d', NEW.amount_minor));
    ELSE
        v_expected := jsonb_build_object('2100', jsonb_build_object('d', -NEW.amount_minor),
                                         '4900', jsonb_build_object('c', -NEW.amount_minor));
    END IF;
    IF isp.journal_totals(NEW.tenant_id, NEW.journal_entry_id) IS DISTINCT FROM v_expected THEN
        RAISE EXCEPTION 'the adjustment journal entry must move customer wallets against adjustments'
            USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.wallet_movements m WHERE m.tenant_id = NEW.tenant_id
                   AND m.adjustment_id = NEW.id AND m.amount_minor = NEW.amount_minor) THEN
        RAISE EXCEPTION 'an adjustment needs its wallet movement' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_adjustment_backing() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER wallet_adjustments_backing AFTER INSERT ON isp.wallet_adjustments
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_adjustment_backing();

-- A refund is a wallet credit only: debit revenue and tax, credit customer
-- wallets. It can never touch cash, M-Pesa or bank, and it always cuts its
-- period in the same transaction.
CREATE FUNCTION isp.check_refund_backing() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_expected jsonb;
BEGIN
    v_expected := jsonb_build_object('2100', jsonb_build_object('c', NEW.credit_minor));
    IF NEW.revenue_part_minor > 0 THEN
        v_expected := v_expected || jsonb_build_object('4100', jsonb_build_object('d', NEW.revenue_part_minor));
    END IF;
    IF NEW.tax_part_minor > 0 THEN
        v_expected := v_expected || jsonb_build_object('2200', jsonb_build_object('d', NEW.tax_part_minor));
    END IF;
    IF isp.journal_totals(NEW.tenant_id, NEW.journal_entry_id) IS DISTINCT FROM v_expected THEN
        RAISE EXCEPTION 'the refund journal entry must credit customer wallets against revenue and tax'
            USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.wallet_movements m WHERE m.tenant_id = NEW.tenant_id
                   AND m.refund_id = NEW.id AND m.amount_minor = NEW.credit_minor) THEN
        RAISE EXCEPTION 'a refund needs its wallet movement' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.period_adjustments a WHERE a.tenant_id = NEW.tenant_id
                   AND a.refund_id = NEW.id AND a.period_id = NEW.period_id) THEN
        RAISE EXCEPTION 'a refund needs its period adjustment' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_refund_backing() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER period_refunds_backing AFTER INSERT ON isp.period_refunds
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_refund_backing();

-- Reversing a payment mirrors its journal entry exactly.
CREATE FUNCTION isp.check_payment_reversal_backing() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_payment isp.payments%ROWTYPE;
BEGIN
    SELECT * INTO v_payment FROM isp.payments
     WHERE tenant_id = NEW.tenant_id AND id = NEW.payment_id;
    IF NOT EXISTS (SELECT 1 FROM isp.journal_entries e WHERE e.tenant_id = NEW.tenant_id
                   AND e.id = NEW.journal_entry_id AND e.reverses_entry_id = v_payment.journal_entry_id)
       OR isp.journal_totals(NEW.tenant_id, NEW.journal_entry_id)
          IS DISTINCT FROM isp.journal_swap(isp.journal_totals(NEW.tenant_id, v_payment.journal_entry_id)) THEN
        RAISE EXCEPTION 'the reversal journal entry must mirror the payment entry' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.wallet_movements m WHERE m.tenant_id = NEW.tenant_id
                   AND m.payment_reversal_id = NEW.id) THEN
        RAISE EXCEPTION 'a payment reversal needs its wallet movement' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_payment_reversal_backing() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER payment_reversals_backing AFTER INSERT ON isp.payment_reversals
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_payment_reversal_backing();

-- Unwinding a settlement reverses what it still holds: its gross less any
-- refund already credited for its period. (A full mirror would double-count
-- the refund in revenue, tax and the wallet account.) The amounts are fixed
-- here from the data, whatever the caller sent.
CREATE FUNCTION isp.stamp_settlement_reversal() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_settlement isp.invoice_settlements%ROWTYPE;
    v_refund RECORD;
BEGIN
    SELECT * INTO v_settlement FROM isp.invoice_settlements
     WHERE tenant_id = NEW.tenant_id AND id = NEW.settlement_id;
    SELECT f.credit_minor, f.revenue_part_minor, f.tax_part_minor INTO v_refund
      FROM isp.period_refunds f WHERE f.tenant_id = NEW.tenant_id AND f.settlement_id = NEW.settlement_id;
    NEW.unwound_gross_minor := v_settlement.gross_minor - coalesce(v_refund.credit_minor, 0);
    NEW.unwound_net_minor := v_settlement.net_minor - coalesce(v_refund.revenue_part_minor, 0);
    NEW.unwound_tax_minor := v_settlement.tax_minor - coalesce(v_refund.tax_part_minor, 0);
    IF NOT EXISTS (SELECT 1 FROM isp.payment_reversals r WHERE r.tenant_id = NEW.tenant_id
                   AND r.id = NEW.payment_reversal_id AND r.customer_id = v_settlement.customer_id) THEN
        RAISE EXCEPTION 'the settlement belongs to another customer' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.stamp_settlement_reversal() FROM PUBLIC;
CREATE TRIGGER settlement_reversals_stamp BEFORE INSERT ON isp.settlement_reversals
    FOR EACH ROW EXECUTE FUNCTION isp.stamp_settlement_reversal();
CREATE TRIGGER settlement_reversals_immutable BEFORE UPDATE OR DELETE ON isp.settlement_reversals
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER settlement_reversals_no_truncate BEFORE TRUNCATE ON isp.settlement_reversals
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

CREATE FUNCTION isp.check_settlement_reversal_backing() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_settlement isp.invoice_settlements%ROWTYPE;
    v_expected jsonb;
BEGIN
    IF NEW.unwound_gross_minor = 0 THEN
        RETURN NULL;
    END IF;
    SELECT * INTO v_settlement FROM isp.invoice_settlements
     WHERE tenant_id = NEW.tenant_id AND id = NEW.settlement_id;
    v_expected := jsonb_build_object('2100', jsonb_build_object('c', NEW.unwound_gross_minor));
    IF NEW.unwound_net_minor > 0 THEN
        v_expected := v_expected || jsonb_build_object('4100', jsonb_build_object('d', NEW.unwound_net_minor));
    END IF;
    IF NEW.unwound_tax_minor > 0 THEN
        v_expected := v_expected || jsonb_build_object('2200', jsonb_build_object('d', NEW.unwound_tax_minor));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.journal_entries e WHERE e.tenant_id = NEW.tenant_id
                   AND e.id = NEW.journal_entry_id AND e.reverses_entry_id = v_settlement.journal_entry_id)
       OR isp.journal_totals(NEW.tenant_id, NEW.journal_entry_id) IS DISTINCT FROM v_expected THEN
        RAISE EXCEPTION 'the settlement reversal journal entry must reverse what the settlement still holds'
            USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.wallet_movements m WHERE m.tenant_id = NEW.tenant_id
                   AND m.settlement_reversal_id = NEW.id) THEN
        RAISE EXCEPTION 'a settlement reversal needs its wallet movement' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_settlement_reversal_backing() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER settlement_reversals_backing AFTER INSERT ON isp.settlement_reversals
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_settlement_reversal_backing();

------------------------------------------------------------------------------
-- Access intent: what the service should be, computed in one place.
-- 6B only states it; Phase 5 applies it.
------------------------------------------------------------------------------
CREATE FUNCTION isp.access_intent(p_customer uuid, p_at timestamptz DEFAULT now()) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, isp AS $$
    WITH c AS (
        SELECT cu.tenant_id, cu.id, cu.status,
               coalesce((SELECT s.time_zone FROM isp.service_settings s WHERE s.tenant_id = cu.tenant_id),
                        'Africa/Nairobi') AS tz
          FROM isp.customers cu
         WHERE cu.tenant_id = isp.current_tenant_id() AND cu.id = p_customer
    ), periods AS (
        SELECT e.starts_at, e.eff_ends_at, e.grace_days
          FROM isp.effective_periods e
          JOIN isp.subscriptions sub ON sub.tenant_id = e.tenant_id AND sub.id = e.subscription_id
          JOIN c ON c.tenant_id = sub.tenant_id AND c.id = sub.customer_id
         WHERE e.eff_ends_at > e.starts_at
    )
    SELECT CASE
        WHEN c.status <> 'active' THEN 'blocked'
        WHEN EXISTS (SELECT 1 FROM periods p WHERE p.starts_at <= p_at AND p_at < p.eff_ends_at) THEN 'full'
        WHEN EXISTS (SELECT 1 FROM periods p
                      WHERE p.grace_days > 0 AND p.eff_ends_at <= p_at
                        AND p_at < ((p.eff_ends_at AT TIME ZONE c.tz) + make_interval(days => p.grace_days::int)) AT TIME ZONE c.tz)
            THEN 'grace'
        ELSE 'blocked'
    END
    FROM c
$$;
REVOKE ALL ON FUNCTION isp.access_intent(uuid, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.access_intent(uuid, timestamptz) TO isp_app;

------------------------------------------------------------------------------
-- Seeded ledger accounts per ISP (idempotent). New ISPs get them from a
-- trigger; existing ISPs are backfilled below. The definer acts as the table
-- owner for that one tenant only.
------------------------------------------------------------------------------
CREATE POLICY accounts_seed_insert ON isp.accounts FOR INSERT TO isp_migrator
    WITH CHECK (tenant_id = isp.current_tenant_id());
-- ON CONFLICT also checks the existing row against a SELECT policy.
CREATE POLICY accounts_seed_select ON isp.accounts FOR SELECT TO isp_migrator
    USING (tenant_id = isp.current_tenant_id());

CREATE FUNCTION isp.ensure_billing_accounts(p_tenant uuid) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_previous text := coalesce(current_setting('app.tenant_id', true), '');
BEGIN
    PERFORM set_config('app.tenant_id', p_tenant::text, true);
    INSERT INTO isp.accounts (tenant_id, code, name, kind) VALUES
        (p_tenant, '1010', 'Cash', 'asset'),
        (p_tenant, '1020', 'M-Pesa', 'asset'),
        (p_tenant, '1030', 'Bank', 'asset'),
        (p_tenant, '2100', 'Customer wallets', 'liability'),
        (p_tenant, '2200', 'Tax payable', 'liability'),
        (p_tenant, '4100', 'Subscription revenue', 'income'),
        (p_tenant, '4900', 'Adjustments', 'expense')
    ON CONFLICT (tenant_id, code) DO NOTHING;
    PERFORM set_config('app.tenant_id', v_previous, true);
END $$;
REVOKE ALL ON FUNCTION isp.ensure_billing_accounts(uuid) FROM PUBLIC;

CREATE FUNCTION isp.seed_billing_accounts() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    PERFORM isp.ensure_billing_accounts(NEW.id);
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.seed_billing_accounts() FROM PUBLIC;
CREATE TRIGGER tenants_seed_billing_accounts AFTER INSERT ON isp.tenants
    FOR EACH ROW EXECUTE FUNCTION isp.seed_billing_accounts();

DO $$
DECLARE
    v_tenant uuid;
BEGIN
    FOR v_tenant IN SELECT id FROM isp.tenants LOOP
        PERFORM isp.ensure_billing_accounts(v_tenant);
    END LOOP;
END $$;

INSERT INTO isp.schema_version (version) VALUES (17);
