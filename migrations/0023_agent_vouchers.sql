-- Phase 7, slice 1: agent vouchers. Agents buy batches of hotspot vouchers from
-- their prepaid float; a customer redeems a code once on the portal and gets a
-- pass (an access intent only, like a paid order). Nothing here reaches a router.
--
-- Money: top-up Dr cash/M-Pesa/bank, Cr 2300 Agent float. Batch Dr 2300, Cr 2400
-- Deferred voucher revenue (face value). Redemption Dr 2400, Cr 4100 and 2200 (face
-- value split by the tax settings at issue), then commission Dr 5200, Cr 2300.
-- Codes are never stored: only a keyed hash (key held as an encrypted ISP secret).

INSERT INTO isp.permissions (key, description) VALUES
    ('vouchers.read', 'View agents, voucher batches and redemption history'),
    ('vouchers.manage', 'Create agents, top up agent float and generate voucher batches');
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('owner', 'vouchers.read'), ('owner', 'vouchers.manage'),
    ('admin', 'vouchers.read'), ('admin', 'vouchers.manage'),
    ('finance', 'vouchers.read'), ('finance', 'vouchers.manage'),
    ('support', 'vouchers.read');

-- Ledger accounts for every ISP, existing and new.
CREATE FUNCTION isp.ensure_voucher_accounts(p_tenant uuid) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_previous text := coalesce(current_setting('app.tenant_id', true), '');
BEGIN
    PERFORM set_config('app.tenant_id', p_tenant::text, true);
    INSERT INTO isp.accounts (tenant_id, code, name, kind) VALUES
        (p_tenant, '2300', 'Agent float', 'liability'),
        (p_tenant, '2400', 'Deferred voucher revenue', 'liability'),
        (p_tenant, '5200', 'Agent commission', 'expense')
    ON CONFLICT (tenant_id, code) DO NOTHING;
    PERFORM set_config('app.tenant_id', v_previous, true);
END $$;
REVOKE ALL ON FUNCTION isp.ensure_voucher_accounts(uuid) FROM PUBLIC;

CREATE FUNCTION isp.seed_voucher_accounts() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    PERFORM isp.ensure_voucher_accounts(NEW.id);
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.seed_voucher_accounts() FROM PUBLIC;
CREATE TRIGGER tenants_seed_voucher_accounts AFTER INSERT ON isp.tenants
    FOR EACH ROW EXECUTE FUNCTION isp.seed_voucher_accounts();
DO $$
DECLARE
    v_tenant uuid;
BEGIN
    FOR v_tenant IN SELECT id FROM isp.tenants LOOP
        PERFORM isp.ensure_voucher_accounts(v_tenant);
    END LOOP;
END $$;

CREATE TABLE isp.agents (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 80),
    phone text NOT NULL DEFAULT '' CHECK (length(phone) <= 20),
    commission_bp integer NOT NULL CHECK (commission_bp BETWEEN 0 AND 5000),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended')),
    created_by uuid REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, name)
);
ALTER TABLE isp.agents ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.agents FORCE ROW LEVEL SECURITY;
CREATE POLICY agents_select ON isp.agents FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY agents_insert ON isp.agents FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY agents_update ON isp.agents FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.agents TO isp_app;
GRANT UPDATE (commission_bp, status, phone) ON isp.agents TO isp_app;

-- Append-only: a top-up adds, a batch purchase subtracts. The balance is the sum.
CREATE TABLE isp.agent_float_entries (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    agent_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('topup', 'batch', 'commission')),
    amount_minor bigint NOT NULL,
    reference text NOT NULL DEFAULT '' CHECK (length(reference) <= 64),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 8 AND 64),
    created_by uuid REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, agent_id) REFERENCES isp.agents (tenant_id, id),
    CONSTRAINT float_entry_sign CHECK (
        (kind IN ('topup', 'commission') AND amount_minor > 0) OR (kind = 'batch' AND amount_minor < 0))
);
CREATE INDEX agent_float_entries_agent_idx ON isp.agent_float_entries (tenant_id, agent_id, created_at);
ALTER TABLE isp.agent_float_entries ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.agent_float_entries FORCE ROW LEVEL SECURITY;
CREATE POLICY float_select ON isp.agent_float_entries FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
-- Staff add top-ups and batch purchases; the redemption path (system worker)
-- adds the commission credit.
CREATE POLICY float_insert ON isp.agent_float_entries FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id()
        AND ((kind IN ('topup', 'batch') AND created_by = isp.current_user_id())
             OR (kind = 'commission' AND isp.is_system_worker())));
GRANT SELECT, INSERT ON isp.agent_float_entries TO isp_app;
CREATE TRIGGER agent_float_entries_immutable BEFORE UPDATE OR DELETE ON isp.agent_float_entries
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

CREATE TABLE isp.voucher_batches (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    agent_id uuid NOT NULL,
    plan_id uuid NOT NULL,
    plan_name text NOT NULL,
    duration_minutes integer NOT NULL CHECK (duration_minutes BETWEEN 1 AND 525600),
    -- Per voucher, fixed at issue with the tax settings of that day.
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    tax_minor bigint NOT NULL CHECK (tax_minor >= 0),
    face_minor bigint NOT NULL CHECK (face_minor >= 1),
    commission_bp integer NOT NULL CHECK (commission_bp BETWEEN 0 AND 5000),
    quantity integer NOT NULL CHECK (quantity BETWEEN 1 AND 500),
    expires_at timestamptz NOT NULL,
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 8 AND 64),
    created_by uuid REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, agent_id) REFERENCES isp.agents (tenant_id, id),
    FOREIGN KEY (tenant_id, plan_id) REFERENCES isp.service_plans (tenant_id, id),
    CONSTRAINT voucher_batch_amounts CHECK (net_minor + tax_minor = face_minor)
);
ALTER TABLE isp.voucher_batches ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.voucher_batches FORCE ROW LEVEL SECURITY;
CREATE POLICY batches_select ON isp.voucher_batches FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY batches_insert ON isp.voucher_batches FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.voucher_batches TO isp_app;
CREATE TRIGGER voucher_batches_immutable BEFORE UPDATE OR DELETE ON isp.voucher_batches
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

CREATE TABLE isp.vouchers (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    batch_id uuid NOT NULL,
    code_hash bytea NOT NULL CHECK (length(code_hash) = 32),
    last4 text NOT NULL CHECK (length(last4) = 4),
    state text NOT NULL DEFAULT 'issued' CHECK (state IN ('issued', 'redeemed', 'expired', 'voided')),
    redeemed_at timestamptz,
    redeemed_phone text,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, code_hash),
    FOREIGN KEY (tenant_id, batch_id) REFERENCES isp.voucher_batches (tenant_id, id),
    CONSTRAINT voucher_redeemed_fields CHECK (
        (state = 'redeemed') = (redeemed_at IS NOT NULL AND redeemed_phone IS NOT NULL))
);
CREATE INDEX vouchers_batch_idx ON isp.vouchers (tenant_id, batch_id);
ALTER TABLE isp.vouchers ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.vouchers FORCE ROW LEVEL SECURITY;
CREATE POLICY vouchers_select ON isp.vouchers FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY vouchers_insert ON isp.vouchers FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND state = 'issued');
-- Only the redemption path (system worker) changes a voucher, and only once.
CREATE POLICY vouchers_redeem ON isp.vouchers FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker() AND state = 'issued')
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.vouchers TO isp_app;
GRANT UPDATE (state, redeemed_at, redeemed_phone) ON isp.vouchers TO isp_app;

CREATE FUNCTION isp.guard_voucher() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'vouchers are not deleted' USING ERRCODE = '23514';
    END IF;
    IF OLD.state <> 'issued' OR NEW.state <> 'redeemed' THEN
        RAISE EXCEPTION 'a voucher can only go from issued to redeemed' USING ERRCODE = '23514';
    END IF;
    IF NEW.code_hash <> OLD.code_hash OR NEW.batch_id <> OLD.batch_id THEN
        RAISE EXCEPTION 'a voucher keeps its code and batch' USING ERRCODE = '23514';
    END IF;
    IF now() > (SELECT b.expires_at FROM isp.voucher_batches b
                 WHERE b.tenant_id = OLD.tenant_id AND b.id = OLD.batch_id) THEN
        RAISE EXCEPTION 'the voucher has expired' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_voucher() FROM PUBLIC;
CREATE TRIGGER vouchers_guard BEFORE UPDATE OR DELETE ON isp.vouchers
    FOR EACH ROW EXECUTE FUNCTION isp.guard_voucher();

-- Every try at a code, kept for rate limiting and later fraud review.
CREATE TABLE isp.voucher_attempts (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    phone text,
    ip text,
    ok boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);
CREATE INDEX voucher_attempts_phone_idx ON isp.voucher_attempts (tenant_id, phone, created_at DESC);
CREATE INDEX voucher_attempts_ip_idx ON isp.voucher_attempts (tenant_id, ip, created_at DESC);
ALTER TABLE isp.voucher_attempts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.voucher_attempts FORCE ROW LEVEL SECURITY;
CREATE POLICY attempts_select ON isp.voucher_attempts FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY attempts_insert ON isp.voucher_attempts FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.voucher_attempts TO isp_app;
CREATE TRIGGER voucher_attempts_immutable BEFORE UPDATE OR DELETE ON isp.voucher_attempts
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

-- A pass can now come from a voucher as well as a paid order, never both.
ALTER TABLE isp.hotspot_passes ALTER COLUMN order_id DROP NOT NULL;
ALTER TABLE isp.hotspot_passes ADD COLUMN voucher_id uuid;
ALTER TABLE isp.hotspot_passes
    ADD CONSTRAINT hotspot_passes_voucher_fk FOREIGN KEY (tenant_id, voucher_id)
        REFERENCES isp.vouchers (tenant_id, id),
    ADD CONSTRAINT hotspot_passes_voucher_unique UNIQUE (tenant_id, voucher_id),
    ADD CONSTRAINT hotspot_passes_one_source CHECK ((order_id IS NULL) <> (voucher_id IS NULL));

INSERT INTO isp.schema_version (version) VALUES (23);
