-- Phase 7: voucher voiding. Unused vouchers of an unexpired batch are taken out of
-- circulation and their face value goes back to the agent's float:
--   Dr 2400 Deferred voucher revenue / Cr 2300 Agent float, face x vouchers voided.
-- No revenue, tax, breakage or commission is touched. A void is requested by one
-- person and approved (and executed) by another; a sole-owner ISP may approve its
-- own, recorded as self-approved. Design: docs/phase-7-voucher-voiding-design.md.

INSERT INTO isp.permissions (key, description) VALUES
    ('vouchers.void', 'Request voiding of unused agent vouchers'),
    ('vouchers.void_approve', 'Approve and execute a voucher void, refunding the agent float');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('owner', 'vouchers.void'), ('owner', 'vouchers.void_approve'),
    ('admin', 'vouchers.void'),
    ('finance', 'vouchers.void'), ('finance', 'vouchers.void_approve');

-- The refund is a new kind of float entry, positive like a top-up.
ALTER TABLE isp.agent_float_entries DROP CONSTRAINT agent_float_entries_kind_check;
ALTER TABLE isp.agent_float_entries ADD CONSTRAINT agent_float_entries_kind_check
    CHECK (kind IN ('topup', 'batch', 'commission', 'void_refund'));
ALTER TABLE isp.agent_float_entries DROP CONSTRAINT float_entry_sign;
ALTER TABLE isp.agent_float_entries ADD CONSTRAINT float_entry_sign CHECK (
    (kind IN ('topup', 'commission', 'void_refund') AND amount_minor > 0)
    OR (kind = 'batch' AND amount_minor < 0));
DROP POLICY float_insert ON isp.agent_float_entries;
CREATE POLICY float_insert ON isp.agent_float_entries FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id()
        AND ((kind IN ('topup', 'batch') AND created_by = isp.current_user_id())
             OR (kind = 'commission' AND isp.is_system_worker())
             OR (kind = 'void_refund' AND isp.is_system_worker()
                 AND created_by = isp.current_user_id())));

CREATE TABLE isp.voucher_voids (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    batch_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    -- all: every unused voucher; count: the oldest n unused; codes: a chosen list
    mode text NOT NULL CHECK (mode IN ('all', 'count', 'codes')),
    requested_count integer CHECK (requested_count BETWEEN 1 AND 500),
    selected_ids uuid[] NOT NULL DEFAULT '{}' CHECK (cardinality(selected_ids) <= 500),
    -- skip: void what is still unused; fail: refuse if any chosen voucher is not
    on_conflict text NOT NULL CHECK (on_conflict IN ('skip', 'fail')),
    reason_code text NOT NULL CHECK (reason_code IN
        ('wrong_agent', 'wrong_plan', 'lost_or_stolen', 'printing_fault', 'dispute',
         'agent_ended', 'other')),
    reason_note text NOT NULL DEFAULT '' CHECK (length(reason_note) <= 200),
    -- Why a request was rejected (by the system when it can no longer be done).
    decision_note text NOT NULL DEFAULT '' CHECK (length(decision_note) <= 200),
    state text NOT NULL DEFAULT 'requested'
        CHECK (state IN ('requested', 'executed', 'rejected', 'cancelled')),
    requested_by uuid NOT NULL REFERENCES isp.users (id),
    decided_by uuid REFERENCES isp.users (id),
    self_approved boolean NOT NULL DEFAULT false,
    voided_count integer,
    skipped_count integer,
    refund_minor bigint,
    journal_entry_id uuid,
    float_entry_id uuid,
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 8 AND 64),
    created_at timestamptz NOT NULL DEFAULT now(),
    decided_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, batch_id) REFERENCES isp.voucher_batches (tenant_id, id),
    FOREIGN KEY (tenant_id, agent_id) REFERENCES isp.agents (tenant_id, id),
    CONSTRAINT void_mode_fields CHECK (
        (mode = 'count') = (requested_count IS NOT NULL)
        AND (mode = 'codes') = (cardinality(selected_ids) > 0)),
    -- A whole-batch void skips what was used; a pasted list is all or nothing.
    CONSTRAINT void_conflict_policy CHECK (
        (mode = 'all' AND on_conflict = 'skip') OR (mode = 'codes' AND on_conflict = 'fail')
        OR mode = 'count'),
    FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    FOREIGN KEY (tenant_id, float_entry_id) REFERENCES isp.agent_float_entries (tenant_id, id),
    CONSTRAINT void_other_needs_note CHECK (reason_code <> 'other' OR length(btrim(reason_note)) > 0),
    CONSTRAINT void_executed_fields CHECK (
        (state = 'executed') = (voided_count IS NOT NULL AND skipped_count IS NOT NULL
            AND refund_minor IS NOT NULL AND journal_entry_id IS NOT NULL
            AND float_entry_id IS NOT NULL)
        AND (state = 'requested') = (decided_by IS NULL AND decided_at IS NULL))
);
CREATE INDEX voucher_voids_batch_idx ON isp.voucher_voids (tenant_id, batch_id, created_at DESC);
CREATE INDEX voucher_voids_agent_idx ON isp.voucher_voids (tenant_id, agent_id, created_at DESC);
ALTER TABLE isp.voucher_voids ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.voucher_voids FORCE ROW LEVEL SECURITY;
CREATE POLICY voids_select ON isp.voucher_voids FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY voids_insert ON isp.voucher_voids FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND state = 'requested'
        AND requested_by = isp.current_user_id());
-- The decision (execute, reject, cancel) is made by the API after its checks,
-- through the system worker scope; the guard trigger allows one decision only.
CREATE POLICY voids_decide ON isp.voucher_voids FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.voucher_voids TO isp_app;
GRANT UPDATE (state, decided_by, self_approved, voided_count, skipped_count, refund_minor,
              journal_entry_id, float_entry_id, decided_at, decision_note) ON isp.voucher_voids TO isp_app;

-- Which vouchers each executed void took out. A voucher can be in at most one.
CREATE TABLE isp.voucher_void_items (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    void_id uuid NOT NULL,
    voucher_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, voucher_id),
    FOREIGN KEY (tenant_id, void_id) REFERENCES isp.voucher_voids (tenant_id, id),
    FOREIGN KEY (tenant_id, voucher_id) REFERENCES isp.vouchers (tenant_id, id)
);
CREATE INDEX voucher_void_items_void_idx ON isp.voucher_void_items (tenant_id, void_id);
ALTER TABLE isp.voucher_void_items ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.voucher_void_items FORCE ROW LEVEL SECURITY;
CREATE POLICY void_items_select ON isp.voucher_void_items FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY void_items_insert ON isp.voucher_void_items FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.voucher_void_items TO isp_app;
CREATE TRIGGER voucher_void_items_immutable BEFORE UPDATE OR DELETE ON isp.voucher_void_items
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

-- A request is decided once. Executing needs the vouchers recorded and the refund
-- to equal face x vouchers; nothing else about a request changes.
CREATE FUNCTION isp.guard_voucher_void() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_face bigint;
    v_items bigint;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'voids are not deleted' USING ERRCODE = '23514';
    END IF;
    IF OLD.state <> 'requested' OR NEW.state NOT IN ('executed', 'rejected', 'cancelled') THEN
        RAISE EXCEPTION 'a void is decided once' USING ERRCODE = '23514';
    END IF;
    IF (NEW.tenant_id, NEW.id, NEW.batch_id, NEW.agent_id, NEW.mode, NEW.requested_count,
        NEW.selected_ids, NEW.on_conflict, NEW.reason_code, NEW.reason_note,
        NEW.requested_by, NEW.idempotency_key, NEW.created_at)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.id, OLD.batch_id, OLD.agent_id, OLD.mode, OLD.requested_count,
        OLD.selected_ids, OLD.on_conflict, OLD.reason_code, OLD.reason_note,
        OLD.requested_by, OLD.idempotency_key, OLD.created_at) THEN
        RAISE EXCEPTION 'a void request cannot be edited' USING ERRCODE = '23514';
    END IF;
    IF NEW.state = 'cancelled' AND NEW.decided_by <> OLD.requested_by THEN
        RAISE EXCEPTION 'only the requester cancels' USING ERRCODE = '23514';
    END IF;
    IF NEW.state = 'executed' THEN
        IF NEW.decided_by = NEW.requested_by AND NOT NEW.self_approved THEN
            RAISE EXCEPTION 'a self-approved void must be recorded as such' USING ERRCODE = '23514';
        END IF;
        IF NEW.self_approved AND NEW.decided_by <> NEW.requested_by THEN
            RAISE EXCEPTION 'self-approved means the requester decided' USING ERRCODE = '23514';
        END IF;
        -- Self-approval is only for the sole active member, who must be the owner.
        IF NEW.self_approved AND (
            (SELECT count(*) FROM isp.memberships m
              WHERE m.tenant_id = NEW.tenant_id AND m.status = 'active') <> 1
            OR NOT EXISTS (SELECT 1 FROM isp.memberships m
                            WHERE m.tenant_id = NEW.tenant_id AND m.user_id = NEW.decided_by
                              AND m.status = 'active' AND m.role_key = 'owner')) THEN
            RAISE EXCEPTION 'only a sole owner approves their own void' USING ERRCODE = '23514';
        END IF;
        SELECT b.face_minor INTO v_face FROM isp.voucher_batches b
            WHERE b.tenant_id = NEW.tenant_id AND b.id = NEW.batch_id;
        SELECT count(*) INTO v_items FROM isp.voucher_void_items i
            WHERE i.tenant_id = NEW.tenant_id AND i.void_id = NEW.id;
        IF NEW.voided_count < 1 OR NEW.voided_count <> v_items
           OR NEW.refund_minor <> v_face * NEW.voided_count THEN
            RAISE EXCEPTION 'the refund must equal face x vouchers voided' USING ERRCODE = '23514';
        END IF;
        -- Every item is a voucher of this batch that is now voided.
        SELECT count(*) INTO v_items FROM isp.voucher_void_items i
            JOIN isp.vouchers v ON (v.tenant_id, v.id) = (i.tenant_id, i.voucher_id)
            WHERE i.tenant_id = NEW.tenant_id AND i.void_id = NEW.id
              AND v.state = 'voided' AND v.batch_id = NEW.batch_id;
        IF v_items <> NEW.voided_count THEN
            RAISE EXCEPTION 'every voided item must be a voided voucher of the batch'
                USING ERRCODE = '23514';
        END IF;
        IF NEW.mode = 'codes' AND (NEW.voided_count <> cardinality(NEW.selected_ids)
            OR NEW.skipped_count <> 0 OR EXISTS (
                SELECT 1 FROM isp.voucher_void_items i
                 WHERE i.tenant_id = NEW.tenant_id AND i.void_id = NEW.id
                   AND NOT (i.voucher_id = ANY (NEW.selected_ids)))) THEN
            RAISE EXCEPTION 'a pasted list is voided whole or not at all' USING ERRCODE = '23514';
        END IF;
        IF NEW.mode = 'count' AND NEW.voided_count > NEW.requested_count THEN
            RAISE EXCEPTION 'more vouchers voided than asked' USING ERRCODE = '23514';
        END IF;
        -- The float refund and the journal entry are this void's, for this amount.
        IF NOT EXISTS (SELECT 1 FROM isp.agent_float_entries f
                        WHERE f.tenant_id = NEW.tenant_id AND f.id = NEW.float_entry_id
                          AND f.agent_id = NEW.agent_id AND f.kind = 'void_refund'
                          AND f.amount_minor = NEW.refund_minor
                          AND f.reference = NEW.id::text) THEN
            RAISE EXCEPTION 'the float refund does not match the void' USING ERRCODE = '23514';
        END IF;
        IF NOT EXISTS (SELECT 1 FROM isp.journal_entries e
                        WHERE e.tenant_id = NEW.tenant_id AND e.id = NEW.journal_entry_id
                          AND e.idempotency_key = 'voucher-void:' || NEW.id::text
                          AND e.reverses_entry_id IS NULL)
           OR (SELECT count(*) FROM isp.journal_lines l
                WHERE l.tenant_id = NEW.tenant_id AND l.entry_id = NEW.journal_entry_id) <> 2
           OR NOT EXISTS (SELECT 1 FROM isp.journal_lines l
                           JOIN isp.accounts a ON (a.tenant_id, a.id) = (l.tenant_id, l.account_id)
                          WHERE l.tenant_id = NEW.tenant_id AND l.entry_id = NEW.journal_entry_id
                            AND a.code = '2400' AND l.debit_minor = NEW.refund_minor
                            AND l.credit_minor = 0)
           OR NOT EXISTS (SELECT 1 FROM isp.journal_lines l
                           JOIN isp.accounts a ON (a.tenant_id, a.id) = (l.tenant_id, l.account_id)
                          WHERE l.tenant_id = NEW.tenant_id AND l.entry_id = NEW.journal_entry_id
                            AND a.code = '2300' AND l.credit_minor = NEW.refund_minor
                            AND l.debit_minor = 0) THEN
            RAISE EXCEPTION 'the journal entry does not match the void' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_voucher_void() FROM PUBLIC;
CREATE TRIGGER voucher_voids_guard BEFORE UPDATE OR DELETE ON isp.voucher_voids
    FOR EACH ROW EXECUTE FUNCTION isp.guard_voucher_void();

-- A voucher goes issued -> redeemed or expired (as before) or voided. Voided only
-- for a voucher recorded in a void, of a batch that has not expired.
CREATE OR REPLACE FUNCTION isp.guard_voucher() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_expires timestamptz;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'vouchers are not deleted' USING ERRCODE = '23514';
    END IF;
    IF OLD.state <> 'issued' OR NEW.state NOT IN ('redeemed', 'expired', 'voided') THEN
        RAISE EXCEPTION 'a voucher can only go from issued to redeemed, expired or voided'
            USING ERRCODE = '23514';
    END IF;
    IF NEW.code_hash <> OLD.code_hash OR NEW.batch_id <> OLD.batch_id THEN
        RAISE EXCEPTION 'a voucher keeps its code and batch' USING ERRCODE = '23514';
    END IF;
    SELECT b.expires_at INTO v_expires FROM isp.voucher_batches b
        WHERE b.tenant_id = OLD.tenant_id AND b.id = OLD.batch_id;
    IF NEW.state = 'redeemed' AND now() > v_expires THEN
        RAISE EXCEPTION 'the voucher has expired' USING ERRCODE = '23514';
    END IF;
    IF NEW.state = 'expired' AND (clock_timestamp() <= v_expires
            OR NEW.redeemed_at IS NOT NULL OR NEW.redeemed_phone IS NOT NULL) THEN
        RAISE EXCEPTION 'a voucher expires only after its batch expiry' USING ERRCODE = '23514';
    END IF;
    IF NEW.state = 'voided' THEN
        IF clock_timestamp() > v_expires THEN
            RAISE EXCEPTION 'an expired batch cannot be voided' USING ERRCODE = '23514';
        END IF;
        IF NEW.redeemed_at IS NOT NULL OR NEW.redeemed_phone IS NOT NULL
           OR NOT EXISTS (SELECT 1 FROM isp.voucher_void_items i
                            JOIN isp.voucher_voids d ON (d.tenant_id, d.id) = (i.tenant_id, i.void_id)
                           WHERE i.tenant_id = OLD.tenant_id AND i.voucher_id = OLD.id
                             AND d.batch_id = OLD.batch_id AND d.state = 'requested') THEN
            RAISE EXCEPTION 'a voucher is voided only through a void' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END $$;

-- An item is only ever added for an unused voucher of the void's own batch, while
-- the void is still being decided.
CREATE FUNCTION isp.guard_voucher_void_item() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM isp.voucher_voids d
                    JOIN isp.vouchers v ON v.tenant_id = d.tenant_id
                   WHERE d.tenant_id = NEW.tenant_id AND d.id = NEW.void_id
                     AND d.state = 'requested' AND v.id = NEW.voucher_id
                     AND v.batch_id = d.batch_id AND v.state = 'issued') THEN
        RAISE EXCEPTION 'a void takes only unused vouchers of its own batch' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_voucher_void_item() FROM PUBLIC;
CREATE TRIGGER voucher_void_items_guard BEFORE INSERT ON isp.voucher_void_items
    FOR EACH ROW EXECUTE FUNCTION isp.guard_voucher_void_item();

-- One row per executed void, comparing the void with its items, the vouchers, the
-- float refund and the journal entry. `consistent` must always be true; the
-- billing report and tests read it. Rows are the caller's own ISP only.
CREATE VIEW isp.voucher_void_integrity WITH (security_invoker = true) AS
SELECT q.*, (q.items = q.voided_count AND q.voided_vouchers = q.voided_count
        AND q.refund_minor = q.expected_refund_minor AND q.float_refund_minor = q.refund_minor
        AND q.deferred_debit_minor = q.refund_minor AND q.float_credit_minor = q.refund_minor)
        AS consistent
  FROM (SELECT d.tenant_id, d.id AS void_id, d.batch_id, d.agent_id, d.refund_minor, d.voided_count,
       (SELECT count(*) FROM isp.voucher_void_items i
         WHERE i.tenant_id = d.tenant_id AND i.void_id = d.id) AS items,
       (SELECT count(*) FROM isp.voucher_void_items i
          JOIN isp.vouchers v ON (v.tenant_id, v.id) = (i.tenant_id, i.voucher_id)
         WHERE i.tenant_id = d.tenant_id AND i.void_id = d.id AND v.state = 'voided') AS voided_vouchers,
       b.face_minor * d.voided_count AS expected_refund_minor,
       coalesce((SELECT sum(f.amount_minor) FROM isp.agent_float_entries f
                  WHERE f.tenant_id = d.tenant_id AND f.id = d.float_entry_id
                    AND f.kind = 'void_refund'), 0)::bigint AS float_refund_minor,
       coalesce((SELECT sum(l.debit_minor) FROM isp.journal_lines l
                   JOIN isp.accounts a ON (a.tenant_id, a.id) = (l.tenant_id, l.account_id)
                  WHERE l.tenant_id = d.tenant_id AND l.entry_id = d.journal_entry_id
                    AND a.code = '2400'), 0)::bigint AS deferred_debit_minor,
       coalesce((SELECT sum(l.credit_minor) FROM isp.journal_lines l
                   JOIN isp.accounts a ON (a.tenant_id, a.id) = (l.tenant_id, l.account_id)
                  WHERE l.tenant_id = d.tenant_id AND l.entry_id = d.journal_entry_id
                    AND a.code = '2300'), 0)::bigint AS float_credit_minor
  FROM isp.voucher_voids d
  JOIN isp.voucher_batches b ON (b.tenant_id, b.id) = (d.tenant_id, d.batch_id)
 WHERE d.state = 'executed') q;
GRANT SELECT ON isp.voucher_void_integrity TO isp_app;
INSERT INTO isp.schema_version (version) VALUES (34);
