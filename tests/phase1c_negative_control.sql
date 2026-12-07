-- Phase 1C negative control for the database-level fixes.
--
-- Run as the database admin with -v expect=vulnerable against a schema at
-- version 7 (before migration 0008): the attacks must SUCCEED, proving the
-- holes were real. Run with -v expect=fixed after 0008: they must FAIL.
--
-- Attacks, each as the runtime role isp_app inside a valid tenant scope:
--   1. add a later balanced pair of lines to an already committed entry
--   2. overwrite a member's global password hash
-- Seed rows stay behind (journal rows are immutable); use a throwaway database.
\set ON_ERROR_STOP on

-- Seed in its own committed transaction (as admin; RLS does not apply).
SELECT gen_random_uuid() AS tenant_id, gen_random_uuid() AS cash_id, gen_random_uuid() AS income_id,
       gen_random_uuid() AS entry_id, gen_random_uuid() AS user_id \gset
BEGIN;
INSERT INTO isp.tenants (id, slug, display_name)
VALUES (:'tenant_id', 'neg-' || left(replace(:'tenant_id', '-', ''), 12), 'Negative control');
INSERT INTO isp.accounts (tenant_id, id, code, name, kind) VALUES
    (:'tenant_id', :'cash_id', '1000', 'Cash', 'asset'),
    (:'tenant_id', :'income_id', '4000', 'Income', 'income');
INSERT INTO isp.journal_entries (tenant_id, id, idempotency_key) VALUES (:'tenant_id', :'entry_id', 'neg-control');
INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor) VALUES
    (:'tenant_id', :'entry_id', 1, :'cash_id', 5000, 0),
    (:'tenant_id', :'entry_id', 2, :'income_id', 0, 5000);
INSERT INTO isp.users (id, email, display_name, password_hash)
VALUES (:'user_id', 'neg-' || :'user_id' || '@control.test', 'Neg', '$argon2id$v=19$original');
INSERT INTO isp.memberships (tenant_id, user_id, role_key) VALUES (:'tenant_id', :'user_id', 'viewer');
COMMIT;

-- Attack in a later transaction, as the runtime role.
BEGIN;
SELECT set_config('neg.expect', :'expect', true),
       set_config('neg.tenant', :'tenant_id', true),
       set_config('neg.entry', :'entry_id', true),
       set_config('neg.cash', :'cash_id', true),
       set_config('neg.income', :'income_id', true),
       set_config('neg.user', :'user_id', true);
SET LOCAL ROLE isp_app;
SELECT set_config('app.tenant_id', :'tenant_id', true);
DO $$
DECLARE
    v_expect text := current_setting('neg.expect');
    late_lines_accepted boolean;
    password_update_accepted boolean;
    legacy_late_lines_accepted boolean := false;
    legacy_entry uuid;
    affected integer;
BEGIN
    BEGIN
        INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor) VALUES
            (current_setting('neg.tenant')::uuid, current_setting('neg.entry')::uuid, 3, current_setting('neg.cash')::uuid, 100, 0),
            (current_setting('neg.tenant')::uuid, current_setting('neg.entry')::uuid, 4, current_setting('neg.income')::uuid, 0, 100);
        late_lines_accepted := true;
    EXCEPTION WHEN OTHERS THEN
        late_lines_accepted := false;
    END;

    BEGIN
        UPDATE isp.users SET password_hash = '$argon2id$v=19$attacker'
        WHERE id = current_setting('neg.user')::uuid;
        GET DIAGNOSTICS affected = ROW_COUNT;
        password_update_accepted := affected = 1;
    EXCEPTION WHEN OTHERS THEN
        password_update_accepted := false;
    END;

    IF v_expect = 'vulnerable' AND NOT (late_lines_accepted AND password_update_accepted) THEN
        RAISE EXCEPTION 'negative control did not reproduce the holes: late_lines=% password=%',
            late_lines_accepted, password_update_accepted;
    END IF;
    IF v_expect = 'fixed' AND (late_lines_accepted OR password_update_accepted) THEN
        RAISE EXCEPTION 'fix not effective: late_lines=% password=%', late_lines_accepted, password_update_accepted;
    END IF;
    RAISE NOTICE 'negative control (%): late_lines_accepted=%, password_update_accepted=%',
        v_expect, late_lines_accepted, password_update_accepted;
END
$$;
ROLLBACK;

-- After 0008, entries posted before the migration (posting_xid IS NULL) are sealed too.
BEGIN;
SELECT set_config('neg.expect', :'expect', true);
SELECT CASE WHEN :'expect' = 'fixed' THEN 1 ELSE 0 END AS check_legacy \gset
\if :check_legacy
SELECT set_config('neg.legacy', e.id::text, true), set_config('neg.legacy_tenant', e.tenant_id::text, true),
       set_config('neg.legacy_account', l.account_id::text, true)
FROM isp.journal_entries e JOIN isp.journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id
WHERE e.posting_xid IS NULL LIMIT 1;
SELECT current_setting('neg.legacy_tenant', true) AS legacy_tenant \gset
SET LOCAL ROLE isp_app;
SELECT set_config('app.tenant_id', :'legacy_tenant', true);
DO $$
DECLARE accepted boolean;
BEGIN
    IF coalesce(current_setting('neg.legacy', true), '') = '' THEN
        RAISE EXCEPTION 'no pre-0008 entry found to test';
    END IF;
    BEGIN
        INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor) VALUES
            (current_setting('neg.legacy_tenant')::uuid, current_setting('neg.legacy')::uuid, 90, current_setting('neg.legacy_account')::uuid, 7, 0),
            (current_setting('neg.legacy_tenant')::uuid, current_setting('neg.legacy')::uuid, 91, current_setting('neg.legacy_account')::uuid, 0, 7);
        accepted := true;
    EXCEPTION WHEN OTHERS THEN
        accepted := false;
    END;
    IF accepted THEN
        RAISE EXCEPTION 'pre-0008 entry accepted late lines';
    END IF;
    RAISE NOTICE 'negative control (fixed): pre-0008 entry rejects late lines';
END
$$;
\endif
ROLLBACK;

SELECT 'PASS: Phase 1C negative control (' || :'expect' || ')' AS result;
