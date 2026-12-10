-- Phase 6C, slice 2 (0037A): M-Pesa receipt records, verification, allocation
-- and reconciliation, independent of any Safaricom wire format. Nothing here
-- parses a Daraja payload, calls Safaricom or registers a URL; the wire-format
-- parts (0037B) stay blocked until the official contracts are verified.
--
-- Two rules the constraints below enforce:
--   1. A stored receipt is never overwritten or deleted. A second receipt with
--      the same TransID that differs goes to quarantine.
--   2. Money moves only from a verified production receipt, once. Sandbox
--      receipts can never be linked to a customer or a payment.

INSERT INTO isp.permissions (key, description) VALUES
    ('payments.verify', 'Verify an M-Pesa receipt by hand, with evidence, and resolve receipt conflicts');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES ('owner', 'payments.verify');

------------------------------------------------------------------------------
-- Owner alerts by SMS: where to send them (owner decision D5), and a notice kind.
------------------------------------------------------------------------------
ALTER TABLE isp.mpesa_settings
    ADD COLUMN alert_phone text CHECK (alert_phone IS NULL OR alert_phone ~ '^\+254[17][0-9]{8}$');
GRANT UPDATE (alert_phone) ON isp.mpesa_settings TO isp_app;
ALTER TABLE isp.sms_notices DROP CONSTRAINT sms_notices_kind_check;
ALTER TABLE isp.sms_notices ADD CONSTRAINT sms_notices_kind_check CHECK (kind IN (
    'payment_receipt', 'hotspot_pass', 'test',
    'invoice_due', 'invoice_overdue', 'subscription_expiry', 'mpesa_alert'));

------------------------------------------------------------------------------
-- Receipts
------------------------------------------------------------------------------
CREATE TABLE isp.mpesa_receipts (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    environment text NOT NULL CHECK (environment IN ('sandbox', 'production')),
    source text NOT NULL CHECK (source = 'c2b'),
    shortcode text NOT NULL CHECK (shortcode ~ '^[0-9]{5,7}$'),
    trans_id text NOT NULL CHECK (trans_id ~ '^[A-Z0-9]{8,20}$'),
    trans_time timestamptz NOT NULL,
    amount_minor bigint NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000000),
    bill_ref text CHECK (bill_ref IS NULL OR length(bill_ref) <= 100),
    msisdn_hint text CHECK (msisdn_hint IS NULL OR length(msisdn_hint) <= 20),
    payload_sha256 bytea NOT NULL CHECK (octet_length(payload_sha256) = 32),

    -- Verification: how we know the money really arrived.
    verification text NOT NULL DEFAULT 'pending'
        CHECK (verification IN ('pending', 'verified', 'failed')),
    verified_via text CHECK (verified_via IN ('transaction_status', 'staff')),
    verified_by uuid REFERENCES isp.users (id),
    verification_reason text CHECK (verification_reason IS NULL
        OR length(btrim(verification_reason)) BETWEEN 3 AND 500),
    evidence_ref text CHECK (evidence_ref IS NULL OR length(btrim(evidence_ref)) BETWEEN 3 AND 200),
    verified_at timestamptz,
    -- What Safaricom's own status answer said (filled only by the status path).
    ts_receipt_no text,
    ts_amount_minor bigint,
    ts_shortcode text,
    ts_success boolean,
    ts_checked_at timestamptz,

    -- Allocation: which customer the money belongs to.
    allocation text NOT NULL DEFAULT 'unmatched'
        CHECK (allocation IN ('unmatched', 'matched', 'held', 'dismissed')),
    hold_reason text CHECK (hold_reason IS NULL OR length(btrim(hold_reason)) BETWEEN 3 AND 200),
    customer_id uuid,
    payment_id uuid,
    simulated_customer_id uuid,
    assigned_by uuid REFERENCES isp.users (id),
    allocation_reason text CHECK (allocation_reason IS NULL
        OR length(btrim(allocation_reason)) BETWEEN 3 AND 500),
    matched_at timestamptz,

    -- Recovery bookkeeping: short codes only, never payload text.
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 20),
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 40),
    created_at timestamptz NOT NULL DEFAULT now(),

    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, environment, trans_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, simulated_customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, payment_id, customer_id)
        REFERENCES isp.payments (tenant_id, id, customer_id),

    -- Matched means: a customer, a payment and a time, and nothing else does.
    CONSTRAINT mpesa_receipts_matched CHECK (
        (allocation = 'matched') = (payment_id IS NOT NULL AND customer_id IS NOT NULL
                                    AND matched_at IS NOT NULL)
        AND (allocation = 'matched' OR (payment_id IS NULL AND customer_id IS NULL
                                        AND matched_at IS NULL))),
    -- Money moves only for a verified production receipt.
    CONSTRAINT mpesa_receipts_matched_verified CHECK (
        allocation <> 'matched' OR (verification = 'verified' AND environment = 'production')),
    -- Sandbox is dry-run only: no customer, no payment, ever.
    CONSTRAINT mpesa_receipts_sandbox_no_money CHECK (
        environment = 'production' OR (payment_id IS NULL AND customer_id IS NULL)),
    CONSTRAINT mpesa_receipts_simulated_sandbox CHECK (
        simulated_customer_id IS NULL OR environment = 'sandbox'),
    CONSTRAINT mpesa_receipts_held_reason CHECK (
        (allocation = 'held') = (hold_reason IS NOT NULL)),
    -- Verified exactly when there is a time, a method and (for staff) a person.
    CONSTRAINT mpesa_receipts_verified_fields CHECK (
        (verification = 'verified') = (verified_at IS NOT NULL AND verified_via IS NOT NULL)),
    CONSTRAINT mpesa_receipts_unverified_clean CHECK (
        verification = 'verified' OR (verified_by IS NULL AND evidence_ref IS NULL
                                      AND verification_reason IS NULL)),
    -- Safaricom's own answer must agree with the stored receipt on every fact.
    CONSTRAINT mpesa_receipts_status_agrees CHECK (
        verified_via IS DISTINCT FROM 'transaction_status'
        OR (ts_success IS TRUE AND ts_receipt_no = trans_id
            AND ts_amount_minor = amount_minor AND ts_shortcode = shortcode)),
    CONSTRAINT mpesa_receipts_status_complete CHECK (
        (ts_checked_at IS NULL) = (ts_success IS NULL)
        AND (ts_success IS NULL OR (ts_receipt_no IS NOT NULL AND ts_amount_minor IS NOT NULL
                                    AND ts_shortcode IS NOT NULL))),
    -- A hand verification needs a named person, a reason and evidence, and the
    -- person who verified cannot be the person who assigned the receipt.
    CONSTRAINT mpesa_receipts_staff_verified CHECK (
        verified_via IS DISTINCT FROM 'staff'
        OR (verified_by IS NOT NULL AND evidence_ref IS NOT NULL
            AND verification_reason IS NOT NULL
            AND verified_by IS DISTINCT FROM assigned_by)),
    CONSTRAINT mpesa_receipts_status_unmanned CHECK (
        verified_via IS DISTINCT FROM 'transaction_status' OR verified_by IS NULL)
);
CREATE INDEX mpesa_receipts_queue_idx ON isp.mpesa_receipts
    (tenant_id, allocation, verification, created_at DESC, id DESC);
CREATE INDEX mpesa_receipts_work_idx ON isp.mpesa_receipts (next_attempt_at)
    WHERE allocation = 'unmatched' AND verification IN ('pending', 'verified');
CREATE UNIQUE INDEX mpesa_receipts_one_payment ON isp.mpesa_receipts (tenant_id, payment_id)
    WHERE payment_id IS NOT NULL;

ALTER TABLE isp.mpesa_receipts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_receipts FORCE ROW LEVEL SECURITY;
CREATE POLICY mpesa_receipts_select ON isp.mpesa_receipts FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_system_worker());
-- A receipt is stored by the system worker only (the future public callback),
-- always as pending and unmatched.
CREATE POLICY mpesa_receipts_insert ON isp.mpesa_receipts FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker()
        AND verification = 'pending' AND allocation = 'unmatched'
        AND payment_id IS NULL AND customer_id IS NULL AND simulated_customer_id IS NULL);
CREATE POLICY mpesa_receipts_update ON isp.mpesa_receipts FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.mpesa_receipts TO isp_app;
-- Identity columns (environment, shortcode, trans_id, trans_time, amount_minor,
-- bill_ref, msisdn_hint, payload_sha256) have no UPDATE grant. No DELETE grant.
GRANT UPDATE (verification, verified_via, verified_by, verification_reason, evidence_ref,
              verified_at, ts_receipt_no, ts_amount_minor, ts_shortcode, ts_success,
              ts_checked_at, allocation, hold_reason, customer_id, payment_id,
              simulated_customer_id, assigned_by, allocation_reason, matched_at,
              attempts, next_attempt_at, last_error)
    ON isp.mpesa_receipts TO isp_app;

-- Beyond column grants: history only moves forward, and a payment link must be
-- the very payment this receipt describes.
CREATE FUNCTION isp.mpesa_receipts_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF OLD.verification = 'verified' AND (
           NEW.verification <> 'verified'
        OR NEW.verified_via IS DISTINCT FROM OLD.verified_via
        OR NEW.verified_by IS DISTINCT FROM OLD.verified_by
        OR NEW.verified_at IS DISTINCT FROM OLD.verified_at
        OR NEW.evidence_ref IS DISTINCT FROM OLD.evidence_ref
        OR NEW.ts_receipt_no IS DISTINCT FROM OLD.ts_receipt_no
        OR NEW.ts_amount_minor IS DISTINCT FROM OLD.ts_amount_minor
        OR NEW.ts_shortcode IS DISTINCT FROM OLD.ts_shortcode) THEN
        RAISE EXCEPTION 'a verified receipt is not changed' USING ERRCODE = '23514';
    END IF;
    IF OLD.allocation = 'matched' AND (
           NEW.allocation <> 'matched'
        OR NEW.customer_id IS DISTINCT FROM OLD.customer_id
        OR NEW.payment_id IS DISTINCT FROM OLD.payment_id
        OR NEW.matched_at IS DISTINCT FROM OLD.matched_at
        OR NEW.assigned_by IS DISTINCT FROM OLD.assigned_by) THEN
        RAISE EXCEPTION 'a matched receipt is not changed' USING ERRCODE = '23514';
    END IF;
    IF OLD.allocation = 'dismissed' AND NEW.allocation <> 'dismissed' THEN
        RAISE EXCEPTION 'a dismissed receipt is not reopened' USING ERRCODE = '23514';
    END IF;
    IF NEW.payment_id IS NOT NULL AND OLD.payment_id IS NULL THEN
        IF NOT EXISTS (
            SELECT 1 FROM isp.payments p
             WHERE p.tenant_id = NEW.tenant_id AND p.id = NEW.payment_id
               AND p.customer_id = NEW.customer_id AND p.method = 'mpesa'
               AND p.external_ref = NEW.trans_id AND p.amount_minor = NEW.amount_minor) THEN
            RAISE EXCEPTION 'the payment does not match the receipt' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.mpesa_receipts_guard() FROM PUBLIC;
CREATE TRIGGER mpesa_receipts_guard BEFORE UPDATE ON isp.mpesa_receipts
    FOR EACH ROW EXECUTE FUNCTION isp.mpesa_receipts_guard();

------------------------------------------------------------------------------
-- Conflicts: a later receipt with a known TransID that disagrees with the
-- stored one. Quarantined; the first receipt stands until staff resolve it.
------------------------------------------------------------------------------
CREATE TABLE isp.mpesa_receipt_conflicts (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    environment text NOT NULL CHECK (environment IN ('sandbox', 'production')),
    trans_id text NOT NULL CHECK (trans_id ~ '^[A-Z0-9]{8,20}$'),
    receipt_id uuid NOT NULL,
    incoming_shortcode text NOT NULL CHECK (incoming_shortcode ~ '^[0-9]{5,7}$'),
    incoming_amount_minor bigint NOT NULL CHECK (incoming_amount_minor BETWEEN 1 AND 1000000000000),
    incoming_bill_ref text CHECK (incoming_bill_ref IS NULL OR length(incoming_bill_ref) <= 100),
    payload_sha256 bytea NOT NULL CHECK (octet_length(payload_sha256) = 32),
    seen_count integer NOT NULL DEFAULT 1 CHECK (seen_count >= 1),
    state text NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'resolved')),
    resolved_by uuid REFERENCES isp.users (id),
    resolution_reason text CHECK (resolution_reason IS NULL
        OR length(btrim(resolution_reason)) BETWEEN 3 AND 500),
    resolved_at timestamptz,
    first_seen_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    -- The same disagreeing payload twice is one row with a higher count.
    UNIQUE (tenant_id, environment, trans_id, payload_sha256),
    FOREIGN KEY (tenant_id, receipt_id) REFERENCES isp.mpesa_receipts (tenant_id, id),
    CONSTRAINT mpesa_conflicts_resolved CHECK (
        (state = 'resolved') = (resolved_by IS NOT NULL AND resolved_at IS NOT NULL
                                AND resolution_reason IS NOT NULL))
);
CREATE INDEX mpesa_conflicts_open_idx ON isp.mpesa_receipt_conflicts (tenant_id, first_seen_at DESC)
    WHERE state = 'open';
ALTER TABLE isp.mpesa_receipt_conflicts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_receipt_conflicts FORCE ROW LEVEL SECURITY;
CREATE POLICY mpesa_conflicts_select ON isp.mpesa_receipt_conflicts FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY mpesa_conflicts_insert ON isp.mpesa_receipt_conflicts FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker() AND state = 'open');
CREATE POLICY mpesa_conflicts_update ON isp.mpesa_receipt_conflicts FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.mpesa_receipt_conflicts TO isp_app;
GRANT UPDATE (seen_count, last_seen_at, state, resolved_by, resolution_reason, resolved_at)
    ON isp.mpesa_receipt_conflicts TO isp_app;

------------------------------------------------------------------------------
-- Alerts: one row per kind and reference, so a repeating fault is counted, not
-- repeated. The owner is told at most once an hour per row.
------------------------------------------------------------------------------
CREATE TABLE isp.mpesa_alerts (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    kind text NOT NULL CHECK (kind IN
        ('receipt_conflict', 'verification_failed', 'retries_exhausted', 'receipt_stuck')),
    reference text NOT NULL CHECK (length(reference) BETWEEN 1 AND 80),
    first_seen_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    occurrences integer NOT NULL DEFAULT 1 CHECK (occurrences >= 1),
    last_notified_at timestamptz,
    PRIMARY KEY (tenant_id, kind, reference)
);
ALTER TABLE isp.mpesa_alerts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.mpesa_alerts FORCE ROW LEVEL SECURITY;
CREATE POLICY mpesa_alerts_all ON isp.mpesa_alerts FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.mpesa_alerts TO isp_app;
GRANT UPDATE (last_seen_at, occurrences, last_notified_at) ON isp.mpesa_alerts TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (37);
