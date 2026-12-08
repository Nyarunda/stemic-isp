-- Phase 7, voucher expiry. An unredeemed voucher past its batch expiry becomes
-- 'expired' (a periodic job; redemption already refuses it). The agent paid face
-- value into deferred revenue (2400) when the batch was issued, so each expired
-- voucher moves its face value from 2400 to breakage income (4950): the ISP keeps
-- it, and no tax is recognised because no service was supplied (tax is recognised
-- at redemption). One journal entry per batch, once.

CREATE OR REPLACE FUNCTION isp.ensure_voucher_accounts(p_tenant uuid) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_previous text := coalesce(current_setting('app.tenant_id', true), '');
BEGIN
    PERFORM set_config('app.tenant_id', p_tenant::text, true);
    INSERT INTO isp.accounts (tenant_id, code, name, kind) VALUES
        (p_tenant, '2300', 'Agent float', 'liability'),
        (p_tenant, '2400', 'Deferred voucher revenue', 'liability'),
        (p_tenant, '4950', 'Voucher breakage income', 'income'),
        (p_tenant, '5200', 'Agent commission', 'expense')
    ON CONFLICT (tenant_id, code) DO NOTHING;
    PERFORM set_config('app.tenant_id', v_previous, true);
END $$;
DO $$
DECLARE
    v_tenant uuid;
BEGIN
    FOR v_tenant IN SELECT id FROM isp.tenants LOOP
        PERFORM isp.ensure_voucher_accounts(v_tenant);
    END LOOP;
END $$;

-- A voucher goes issued -> redeemed (before expiry) or issued -> expired (after).
CREATE OR REPLACE FUNCTION isp.guard_voucher() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_expires timestamptz;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'vouchers are not deleted' USING ERRCODE = '23514';
    END IF;
    IF OLD.state <> 'issued' OR NEW.state NOT IN ('redeemed', 'expired') THEN
        RAISE EXCEPTION 'a voucher can only go from issued to redeemed or expired' USING ERRCODE = '23514';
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
    RETURN NEW;
END $$;

-- The expiry job finds due batches across ISPs; like the SMS sender it runs as
-- the system worker and only reads these two tables outside a tenant scope.
CREATE POLICY batches_worker_select ON isp.voucher_batches FOR SELECT TO isp_app
    USING (isp.is_system_worker());
CREATE POLICY vouchers_worker_select ON isp.vouchers FOR SELECT TO isp_app
    USING (isp.is_system_worker());

INSERT INTO isp.schema_version (version) VALUES (31);
