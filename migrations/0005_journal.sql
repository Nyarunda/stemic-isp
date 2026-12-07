-- Financial journal: simple double entry, atomic, balanced and immutable.
--
-- * Amounts are integer minor units (cents); one currency per entry.
-- * Every entry has two or more lines; each line is a debit or a credit.
-- * Debits must equal credits; checked at COMMIT by deferred constraint
--   triggers, so an entry and its lines are posted together or not at all.
-- * Posted rows can never be updated or deleted; mistakes are corrected with
--   a reversing entry, and an entry can be reversed only once.
-- * idempotency_key is unique per ISP, so a retried payment cannot post twice.
-- * Composite (tenant_id, ...) foreign keys stop a line from pointing at
--   another ISP's entry or account.

CREATE TABLE isp.accounts (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    code text NOT NULL CHECK (code ~ '^[0-9A-Za-z._-]{1,32}$'),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 120),
    kind text NOT NULL CHECK (kind IN ('asset', 'liability', 'equity', 'income', 'expense')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, code)
);

CREATE TABLE isp.journal_entries (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    currency char(3) NOT NULL DEFAULT 'KES' CHECK (currency ~ '^[A-Z]{3}$'),
    memo text NOT NULL DEFAULT '' CHECK (length(memo) <= 500),
    reverses_entry_id uuid,
    posted_at timestamptz NOT NULL DEFAULT now(),
    posted_by uuid REFERENCES isp.users (id),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    UNIQUE (tenant_id, reverses_entry_id),
    FOREIGN KEY (tenant_id, reverses_entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    CHECK (reverses_entry_id IS NULL OR reverses_entry_id <> id)
);
CREATE INDEX journal_entries_posted_idx ON isp.journal_entries (tenant_id, posted_at DESC);

CREATE TABLE isp.journal_lines (
    tenant_id uuid NOT NULL,
    entry_id uuid NOT NULL,
    line_no smallint NOT NULL CHECK (line_no BETWEEN 1 AND 500),
    account_id uuid NOT NULL,
    debit_minor bigint NOT NULL DEFAULT 0 CHECK (debit_minor >= 0),
    credit_minor bigint NOT NULL DEFAULT 0 CHECK (credit_minor >= 0),
    CHECK ((debit_minor > 0) <> (credit_minor > 0)),
    PRIMARY KEY (tenant_id, entry_id, line_no),
    FOREIGN KEY (tenant_id, entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    FOREIGN KEY (tenant_id, account_id) REFERENCES isp.accounts (tenant_id, id)
);
CREATE INDEX journal_lines_account_idx ON isp.journal_lines (tenant_id, account_id);

CREATE FUNCTION isp.check_entry_balanced()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    v_tenant uuid := NEW.tenant_id;
    v_entry uuid;
    v_lines integer;
    v_debit numeric;
    v_credit numeric;
BEGIN
    IF TG_TABLE_NAME = 'journal_entries' THEN
        v_entry := NEW.id;
    ELSE
        v_entry := NEW.entry_id;
    END IF;

    SELECT count(*), coalesce(sum(debit_minor), 0), coalesce(sum(credit_minor), 0)
    INTO v_lines, v_debit, v_credit
    FROM isp.journal_lines
    WHERE tenant_id = v_tenant AND entry_id = v_entry;

    IF v_lines < 2 THEN
        RAISE EXCEPTION 'journal entry % has % line(s); at least 2 are required', v_entry, v_lines
            USING ERRCODE = 'check_violation';
    END IF;
    IF v_debit <> v_credit THEN
        RAISE EXCEPTION 'journal entry % is unbalanced: debits % <> credits %', v_entry, v_debit, v_credit
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION isp.check_entry_balanced() FROM PUBLIC;

CREATE CONSTRAINT TRIGGER journal_entry_balanced
    AFTER INSERT ON isp.journal_entries
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION isp.check_entry_balanced();
CREATE CONSTRAINT TRIGGER journal_lines_balanced
    AFTER INSERT ON isp.journal_lines
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION isp.check_entry_balanced();

CREATE TRIGGER journal_entries_immutable
    BEFORE UPDATE OR DELETE ON isp.journal_entries
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER journal_entries_no_truncate
    BEFORE TRUNCATE ON isp.journal_entries
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER journal_lines_immutable
    BEFORE UPDATE OR DELETE ON isp.journal_lines
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER journal_lines_no_truncate
    BEFORE TRUNCATE ON isp.journal_lines
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

ALTER TABLE isp.accounts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.accounts FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.journal_entries ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.journal_entries FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.journal_lines ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.journal_lines FORCE ROW LEVEL SECURITY;

CREATE POLICY accounts_tenant ON isp.accounts FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY journal_entries_tenant ON isp.journal_entries FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY journal_lines_tenant ON isp.journal_lines FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());

GRANT SELECT, INSERT ON isp.accounts TO isp_app;
GRANT UPDATE (name) ON isp.accounts TO isp_app;
GRANT SELECT, INSERT ON isp.journal_entries, isp.journal_lines TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (5);
