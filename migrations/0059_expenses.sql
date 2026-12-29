-- ISP expenses: what an ISP pays out (bandwidth, rent, salaries, equipment). Each expense is a journal entry
-- (debit an expense account, credit cash, M-Pesa or bank) plus a register row for the date, supplier and note.
-- A mistake is voided by reversing the entry, never by editing it.

CREATE TABLE isp.expenses (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    entry_id uuid NOT NULL,
    account_id uuid NOT NULL,
    method text NOT NULL CHECK (method IN ('cash', 'mpesa', 'bank', 'other')),
    amount_minor bigint NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000000),
    paid_on date NOT NULL,
    supplier text NOT NULL DEFAULT '' CHECK (length(supplier) <= 120),
    note text NOT NULL DEFAULT '' CHECK (length(note) <= 500),
    recorded_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, entry_id),
    FOREIGN KEY (tenant_id, entry_id) REFERENCES isp.journal_entries (tenant_id, id),
    FOREIGN KEY (tenant_id, account_id) REFERENCES isp.accounts (tenant_id, id)
);
CREATE INDEX expenses_paid_on_idx ON isp.expenses (tenant_id, paid_on DESC);
ALTER TABLE isp.expenses ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.expenses FORCE ROW LEVEL SECURITY;
CREATE POLICY expenses_select ON isp.expenses FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY expenses_insert ON isp.expenses FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND recorded_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.expenses TO isp_app;
CREATE TRIGGER expenses_immutable BEFORE UPDATE OR DELETE ON isp.expenses
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

-- A starter set of expense categories for every ISP, old and new. ISPs add their own through accounts.
CREATE FUNCTION isp.ensure_expense_accounts(p_tenant uuid) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_previous text := coalesce(current_setting('app.tenant_id', true), '');
BEGIN
    PERFORM set_config('app.tenant_id', p_tenant::text, true);
    INSERT INTO isp.accounts (tenant_id, code, name, kind) VALUES
        (p_tenant, '5100', 'Bandwidth and upstream', 'expense'),
        (p_tenant, '5200', 'Rent and premises', 'expense'),
        (p_tenant, '5300', 'Salaries and wages', 'expense'),
        (p_tenant, '5400', 'Equipment and repairs', 'expense'),
        (p_tenant, '5500', 'Transport and fuel', 'expense'),
        (p_tenant, '5900', 'Other expenses', 'expense')
    ON CONFLICT (tenant_id, code) DO NOTHING;
    PERFORM set_config('app.tenant_id', v_previous, true);
END $$;
REVOKE ALL ON FUNCTION isp.ensure_expense_accounts(uuid) FROM PUBLIC;

CREATE FUNCTION isp.seed_expense_accounts() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    PERFORM isp.ensure_expense_accounts(NEW.id);
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.seed_expense_accounts() FROM PUBLIC;
CREATE TRIGGER tenants_seed_expense_accounts AFTER INSERT ON isp.tenants
    FOR EACH ROW EXECUTE FUNCTION isp.seed_expense_accounts();

DO $$
DECLARE
    v_tenant uuid;
BEGIN
    FOR v_tenant IN SELECT id FROM isp.tenants LOOP
        PERFORM isp.ensure_expense_accounts(v_tenant);
    END LOOP;
END $$;

INSERT INTO isp.schema_version(version) VALUES (59);
