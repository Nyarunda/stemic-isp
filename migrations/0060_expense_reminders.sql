-- Expense reminders: bills an ISP pays every month (rent, bandwidth, salaries). A reminder holds no money; it
-- only says "this is usually due on day N". Whether it is paid this month is worked out from the expense register.

CREATE TABLE isp.expense_reminders (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    account_id uuid NOT NULL,
    label text NOT NULL CHECK (length(btrim(label)) BETWEEN 1 AND 80),
    supplier text NOT NULL DEFAULT '' CHECK (length(supplier) <= 120),
    amount_minor bigint CHECK (amount_minor BETWEEN 1 AND 1000000000000),
    day_of_month integer NOT NULL CHECK (day_of_month BETWEEN 1 AND 28),
    active boolean NOT NULL DEFAULT true,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, account_id) REFERENCES isp.accounts (tenant_id, id)
);
ALTER TABLE isp.expense_reminders ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.expense_reminders FORCE ROW LEVEL SECURITY;
CREATE POLICY expense_reminders_select ON isp.expense_reminders FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY expense_reminders_insert ON isp.expense_reminders FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY expense_reminders_update ON isp.expense_reminders FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.expense_reminders TO isp_app;
-- Only the on/off switch changes; to change anything else, switch it off and add a new one.
GRANT UPDATE (active) ON isp.expense_reminders TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (60);
