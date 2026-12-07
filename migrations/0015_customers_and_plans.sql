-- Phase 6A: customers, service plans and per-ISP service setup.
--
-- Nothing here touches money, routers or messages. Creating a customer or
-- plan is a database write only. See docs/phase-6-customers-plans-design.md.
--
-- Every table is tenant-owned: tenant_id leads every key, RLS is enabled and
-- forced, writes are limited to named columns, and nothing can be deleted.

INSERT INTO isp.permissions (key, description) VALUES
    ('customers.read', 'View customers'),
    ('customers.manage', 'Create and edit customers, and change their status'),
    ('plans.read', 'View service plans'),
    ('plans.manage', 'Create, edit and retire service plans');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('owner', 'customers.read'), ('owner', 'customers.manage'),
    ('owner', 'plans.read'), ('owner', 'plans.manage'),
    ('admin', 'customers.read'), ('admin', 'customers.manage'),
    ('admin', 'plans.read'), ('admin', 'plans.manage'),
    ('finance', 'customers.read'), ('finance', 'plans.read'),
    ('support', 'customers.read'), ('support', 'plans.read'),
    ('technician', 'customers.read'), ('technician', 'plans.read'),
    ('viewer', 'customers.read'), ('viewer', 'plans.read');

-- Service setup: which services an ISP sells. Both start off.
CREATE TABLE isp.service_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    pppoe_enabled boolean NOT NULL DEFAULT false,
    hotspot_enabled boolean NOT NULL DEFAULT false,
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.service_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.service_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY service_settings_select ON isp.service_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY service_settings_insert ON isp.service_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id());
CREATE POLICY service_settings_update ON isp.service_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.service_settings TO isp_app;
GRANT UPDATE (pppoe_enabled, hotspot_enabled, updated_by, updated_at)
    ON isp.service_settings TO isp_app;

-- Service plans. Prices are integer minor units (KES cents).
CREATE TABLE isp.service_plans (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL,
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 100),
    kind text NOT NULL CHECK (kind IN ('pppoe', 'hotspot')),
    price_minor bigint NOT NULL CHECK (price_minor BETWEEN 0 AND 1000000000),
    period_months smallint,
    duration_minutes integer,
    down_kbps integer NOT NULL CHECK (down_kbps BETWEEN 64 AND 10000000),
    up_kbps integer NOT NULL CHECK (up_kbps BETWEEN 64 AND 10000000),
    data_cap_mb integer CHECK (data_cap_mb IS NULL OR data_cap_mb BETWEEN 1 AND 100000000),
    fup_down_kbps integer,
    fup_up_kbps integer,
    grace_days smallint NOT NULL DEFAULT 0 CHECK (grace_days BETWEEN 0 AND 30),
    grace_down_kbps integer,
    grace_up_kbps integer,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    retired_at timestamptz,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    -- A pppoe plan has a period in months and no duration; a hotspot plan the
    -- reverse, and no grace. Every test is explicit about NULL, because a CHECK
    -- passes when it evaluates to NULL.
    CONSTRAINT service_plans_kind_fields CHECK (
        (kind = 'pppoe'
            AND period_months IS NOT NULL AND period_months BETWEEN 1 AND 12
            AND duration_minutes IS NULL)
        OR
        (kind = 'hotspot'
            AND duration_minutes IS NOT NULL AND duration_minutes BETWEEN 1 AND 525600
            AND period_months IS NULL
            AND grace_days = 0 AND grace_down_kbps IS NULL AND grace_up_kbps IS NULL)
    ),
    -- Fair use: a cap needs a lower speed for after the cap, and no cap means
    -- no such speeds.
    CONSTRAINT service_plans_fup CHECK (
        (data_cap_mb IS NULL AND fup_down_kbps IS NULL AND fup_up_kbps IS NULL)
        OR
        (data_cap_mb IS NOT NULL
            AND fup_down_kbps IS NOT NULL AND fup_up_kbps IS NOT NULL
            AND fup_down_kbps >= 64 AND fup_down_kbps < down_kbps
            AND fup_up_kbps >= 64 AND fup_up_kbps < up_kbps)
    ),
    -- Reduced grace speed: both directions or neither, lower than the plan.
    CONSTRAINT service_plans_grace_speed CHECK (
        (grace_down_kbps IS NULL AND grace_up_kbps IS NULL)
        OR
        (grace_down_kbps IS NOT NULL AND grace_up_kbps IS NOT NULL
            AND grace_down_kbps >= 64 AND grace_down_kbps < down_kbps
            AND grace_up_kbps >= 64 AND grace_up_kbps < up_kbps)
    )
);
CREATE UNIQUE INDEX service_plans_live_name
    ON isp.service_plans (tenant_id, lower(name)) WHERE retired_at IS NULL;
ALTER TABLE isp.service_plans ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.service_plans FORCE ROW LEVEL SECURITY;
CREATE POLICY service_plans_select ON isp.service_plans FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY service_plans_insert ON isp.service_plans FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY service_plans_update ON isp.service_plans FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND retired_at IS NULL)
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.service_plans TO isp_app;
GRANT UPDATE (name, price_minor, period_months, duration_minutes, down_kbps, up_kbps,
              data_cap_mb, fup_down_kbps, fup_up_kbps, grace_days, grace_down_kbps,
              grace_up_kbps, revision, retired_at, updated_at)
    ON isp.service_plans TO isp_app;

-- Account numbers: six digits plus a Luhn check digit, so a mistyped number
-- is rejected instead of credited to the wrong customer.
CREATE FUNCTION isp.luhn_check_digit(p_payload text)
RETURNS integer LANGUAGE plpgsql IMMUTABLE STRICT SET search_path = pg_catalog AS $$
DECLARE
    v_sum integer := 0;
    v_digit integer;
    v_double boolean := true;
    i integer;
BEGIN
    IF p_payload !~ '^[0-9]+$' THEN
        RAISE EXCEPTION 'payload must be digits' USING ERRCODE = '22023';
    END IF;
    FOR i IN REVERSE length(p_payload)..1 LOOP
        v_digit := substr(p_payload, i, 1)::integer;
        IF v_double THEN
            v_digit := v_digit * 2;
            IF v_digit > 9 THEN v_digit := v_digit - 9; END IF;
        END IF;
        v_sum := v_sum + v_digit;
        v_double := NOT v_double;
    END LOOP;
    RETURN (10 - v_sum % 10) % 10;
END
$$;

CREATE FUNCTION isp.account_number_valid(p_number text)
RETURNS boolean LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, isp AS $$
    SELECT p_number ~ '^[0-9]{7}$'
       AND isp.luhn_check_digit(left(p_number, 6)) = right(p_number, 1)::integer
$$;
REVOKE ALL ON FUNCTION isp.luhn_check_digit(text) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.account_number_valid(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.luhn_check_digit(text) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.account_number_valid(text) TO isp_app;

-- One counter per ISP, starting at a random offset so numbers do not reveal
-- how many customers an ISP has. Reachable only through the function below.
CREATE TABLE isp.customer_account_counters (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    start_seq integer NOT NULL CHECK (start_seq BETWEEN 0 AND 999999),
    issued integer NOT NULL DEFAULT 0 CHECK (issued BETWEEN 0 AND 1000000)
);
ALTER TABLE isp.customer_account_counters ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON isp.customer_account_counters FROM PUBLIC;
REVOKE ALL ON isp.customer_account_counters FROM isp_app;

-- Issues the next account number for the caller's own ISP. The row lock
-- serialises concurrent creates; a number is consumed only if the creating
-- transaction commits, and is never issued twice.
CREATE FUNCTION isp.issue_account_number(p_tenant uuid)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_start integer;
    v_issued integer;
    v_payload text;
BEGIN
    IF p_tenant IS NULL OR p_tenant IS DISTINCT FROM isp.current_tenant_id() THEN
        RAISE EXCEPTION 'not allowed' USING ERRCODE = '42501';
    END IF;
    INSERT INTO isp.customer_account_counters (tenant_id, start_seq)
    VALUES (p_tenant, floor(random() * 1000000)::integer)
    ON CONFLICT (tenant_id) DO NOTHING;
    SELECT start_seq, issued INTO v_start, v_issued
      FROM isp.customer_account_counters WHERE tenant_id = p_tenant FOR UPDATE;
    IF v_issued >= 1000000 THEN
        RAISE EXCEPTION 'account numbers exhausted' USING ERRCODE = '54000';
    END IF;
    UPDATE isp.customer_account_counters SET issued = issued + 1 WHERE tenant_id = p_tenant;
    v_payload := lpad(((v_start + v_issued) % 1000000)::text, 6, '0');
    RETURN v_payload || isp.luhn_check_digit(v_payload)::text;
END
$$;
REVOKE ALL ON FUNCTION isp.issue_account_number(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.issue_account_number(uuid) TO isp_app;

-- Customers. They are records, not platform users: no login, no password.
CREATE TABLE isp.customers (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL,
    account_number text NOT NULL CHECK (isp.account_number_valid(account_number)),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 120),
    phone text CHECK (phone ~ '^\+[1-9][0-9]{7,14}$'),
    email text CHECK (email IS NULL OR (length(email) <= 254 AND email ~ '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$')),
    site text NOT NULL DEFAULT '' CHECK (length(site) <= 200),
    notes text NOT NULL DEFAULT '' CHECK (length(notes) <= 1000),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended', 'closed')),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    closed_at timestamptz,
    erased_at timestamptz,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, account_number),
    CONSTRAINT customers_closed_consistent CHECK ((status = 'closed') = (closed_at IS NOT NULL)),
    CONSTRAINT customers_erased_closed CHECK (erased_at IS NULL OR closed_at IS NOT NULL),
    -- A live customer always has a phone; only a closed record may lack one.
    CONSTRAINT customers_live_phone CHECK (phone IS NOT NULL OR closed_at IS NOT NULL)
);
CREATE UNIQUE INDEX customers_live_phone_unique
    ON isp.customers (tenant_id, phone) WHERE closed_at IS NULL;
CREATE INDEX customers_phone_search ON isp.customers (tenant_id, phone text_pattern_ops);
CREATE INDEX customers_account_search ON isp.customers (tenant_id, account_number text_pattern_ops);
CREATE INDEX customers_name_search ON isp.customers (tenant_id, lower(name) text_pattern_ops);
ALTER TABLE isp.customers ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.customers FORCE ROW LEVEL SECURITY;
CREATE POLICY customers_select ON isp.customers FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY customers_insert ON isp.customers FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY customers_update ON isp.customers FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND erased_at IS NULL)
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.customers TO isp_app;
GRANT UPDATE (name, phone, email, site, notes, status, revision, closed_at, erased_at, updated_at)
    ON isp.customers TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (15);
