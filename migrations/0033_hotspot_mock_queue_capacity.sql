-- Global cap on queued MOCK jobs only. The single counter row serializes
-- all admissions/releases transactionally across tenants. No new advisory
-- lock key and no runtime/HTTP grant. The existing tenant key stays 280028.
-- Migration must run transactionally; block concurrent writes during backfill.
LOCK TABLE isp.hotspot_access_mock_jobs IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE isp.hotspot_mock_queue_capacity (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    queued_count integer NOT NULL CHECK (queued_count BETWEEN 0 AND 1000)
);
-- FORCE RLS otherwise hides other tenants from the migration owner. This
-- temporary policy is removed in the same migration transaction.
CREATE POLICY hotspot_mock_capacity_backfill ON isp.hotspot_access_mock_jobs
    FOR SELECT TO isp_migrator USING (true);
INSERT INTO isp.hotspot_mock_queue_capacity(singleton,queued_count)
    SELECT true,count(*)::integer FROM isp.hotspot_access_mock_jobs WHERE state='queued';
DROP POLICY hotspot_mock_capacity_backfill ON isp.hotspot_access_mock_jobs;
-- Existing queues above the proposed limit fail migration rather than silently
-- drop jobs. The operator must explicitly drain mock jobs first.
REVOKE ALL ON isp.hotspot_mock_queue_capacity FROM PUBLIC,isp_app;

CREATE FUNCTION isp.hotspot_mock_capacity_transition() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE
    v_delta integer := 0;
    v_queued integer;
BEGIN
    IF TG_OP='UPDATE' THEN
        IF (OLD.tenant_id,OLD.pass_id) IS DISTINCT FROM (NEW.tenant_id,NEW.pass_id)
            OR (OLD.state<>'queued' AND NEW.state IS DISTINCT FROM OLD.state) THEN
            RAISE EXCEPTION 'terminal mock job cannot be reopened' USING ERRCODE='23514';
        END IF;
    END IF;
    IF TG_OP<>'INSERT' THEN
        IF OLD.state='queued' THEN v_delta := v_delta-1; END IF;
    END IF;
    IF TG_OP<>'DELETE' THEN
        IF NEW.state='queued' THEN v_delta := v_delta+1; END IF;
    END IF;
    IF v_delta<>0 THEN
        SELECT queued_count INTO v_queued FROM isp.hotspot_mock_queue_capacity
            WHERE singleton FOR UPDATE;
        IF NOT FOUND OR v_queued+v_delta<0 THEN
            RAISE EXCEPTION 'mock queue capacity invariant violated' USING ERRCODE='23514';
        END IF;
        IF v_queued+v_delta>1000 THEN
            RAISE EXCEPTION 'mock queue capacity exhausted' USING ERRCODE='P0033';
        END IF;
        UPDATE isp.hotspot_mock_queue_capacity SET queued_count=v_queued+v_delta
            WHERE singleton;
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION isp.hotspot_mock_capacity_transition() FROM PUBLIC,isp_app;
-- AFTER ROW avoids counting a suppressed insert or failed transition.
CREATE TRIGGER hotspot_mock_capacity_transition AFTER INSERT OR UPDATE OR DELETE
    ON isp.hotspot_access_mock_jobs FOR EACH ROW EXECUTE FUNCTION isp.hotspot_mock_capacity_transition();
CREATE TRIGGER hotspot_mock_no_truncate BEFORE TRUNCATE ON isp.hotspot_access_mock_jobs
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

CREATE OR REPLACE FUNCTION isp.hotspot_mock_stage(p_pass uuid,p_device bytea,p_key_version integer)
RETURNS text LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_pass isp.hotspot_passes%ROWTYPE;
    v_source_key text;
    v_debit_account text;
    v_face bigint;
    v_net bigint;
    v_tax bigint;
    v_commission bigint := 0;
    v_entry uuid;
    v_totals record;
    v_due timestamptz;
    v_state text;
BEGIN
    IF v_tenant IS NULL OR NOT isp.is_system_worker() OR p_pass IS NULL
        OR p_device IS NULL OR octet_length(p_device)<>32
        OR p_key_version IS NULL OR p_key_version<=0 THEN
        RAISE EXCEPTION 'invalid mock entitlement scope or input' USING ERRCODE='22023';
    END IF;
    -- Serialize tenant-local admission and duplicate device binding.
    IF NOT pg_try_advisory_xact_lock(hashtextextended(v_tenant::text,280028)) THEN
        RETURN 'busy'; END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.tenants WHERE id=v_tenant AND status='active') THEN
        RETURN 'blocked'; END IF;
    SELECT * INTO v_pass FROM isp.hotspot_passes WHERE tenant_id=v_tenant AND id=p_pass;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    IF v_pass.order_id IS NOT NULL THEN
        SELECT gross_minor,net_minor,tax_minor INTO v_face,v_net,v_tax
        FROM isp.hotspot_orders WHERE tenant_id=v_tenant AND id=v_pass.order_id
            AND status='paid' AND paid_at=v_pass.created_at AND phone=v_pass.phone
            AND duration_minutes=v_pass.duration_minutes;
        IF NOT FOUND THEN RETURN 'unverified'; END IF;
        v_source_key := 'hotspot:'||v_pass.order_id::text;
        v_debit_account := '1020';
    ELSE
        SELECT b.face_minor,b.net_minor,b.tax_minor,
            floor((b.face_minor::numeric*b.commission_bp+5000)/10000)::bigint
        INTO v_face,v_net,v_tax,v_commission
        FROM isp.vouchers v JOIN isp.voucher_batches b
            ON (v.tenant_id,v.batch_id)=(b.tenant_id,b.id)
        WHERE v.tenant_id=v_tenant AND v.id=v_pass.voucher_id AND v.state='redeemed'
            AND v.redeemed_at=v_pass.created_at AND v.redeemed_at<=b.expires_at
            AND v.redeemed_phone=v_pass.phone AND b.duration_minutes=v_pass.duration_minutes;
        IF NOT FOUND THEN RETURN 'unverified'; END IF;
        v_source_key := 'voucher:'||v_pass.voucher_id::text;
        v_debit_account := '2400';
    END IF;
    SELECT e.id INTO v_entry FROM isp.journal_entries e
        WHERE e.tenant_id=v_tenant AND e.idempotency_key=v_source_key AND e.currency='KES'
            AND e.reverses_entry_id IS NULL AND NOT EXISTS (
                SELECT 1 FROM isp.journal_entries r WHERE r.tenant_id=v_tenant
                    AND r.reverses_entry_id=e.id);
    IF NOT FOUND THEN RETURN 'unverified'; END IF;
    SELECT coalesce(sum(l.debit_minor) FILTER (WHERE a.code=v_debit_account),0) AS face,
        coalesce(sum(l.credit_minor) FILTER (WHERE a.code='4100'),0) AS net,
        coalesce(sum(l.credit_minor) FILTER (WHERE a.code='2200'),0) AS tax,
        coalesce(sum(l.debit_minor) FILTER (WHERE a.code='5200'),0) AS commission_debit,
        coalesce(sum(l.credit_minor) FILTER (WHERE a.code='2300'),0) AS commission_credit,
        coalesce(sum(l.debit_minor),0) AS total_debit,
        coalesce(sum(l.credit_minor),0) AS total_credit
    INTO v_totals FROM isp.journal_lines l JOIN isp.accounts a
        ON (l.tenant_id,l.account_id)=(a.tenant_id,a.id)
    WHERE l.tenant_id=v_tenant AND l.entry_id=v_entry;
    IF v_totals.face<>v_face OR v_totals.net<>v_net OR v_totals.tax<>v_tax
        OR v_totals.commission_debit<>v_commission OR v_totals.commission_credit<>v_commission
        OR v_totals.total_debit<>v_face::numeric+v_commission
        OR v_totals.total_credit<>v_face::numeric+v_commission THEN
        RETURN 'unverified'; END IF;
    v_due := v_pass.created_at+interval '24 hours';
    IF NOT EXISTS (SELECT 1 FROM isp.hotspot_access_intents
                   WHERE tenant_id=v_tenant AND pass_id=p_pass) THEN
        IF clock_timestamp()<v_due AND (SELECT count(*) FROM isp.hotspot_access_mock_jobs
                WHERE tenant_id=v_tenant AND state='queued')>=100 THEN RETURN 'full'; END IF;
        INSERT INTO isp.hotspot_access_intents
            (tenant_id,pass_id,order_id,voucher_id,duration_minutes,entitlement_at,redeem_by)
        VALUES(v_tenant,p_pass,v_pass.order_id,v_pass.voucher_id,v_pass.duration_minutes,
               v_pass.created_at,v_due);
        IF clock_timestamp()>=v_due THEN
            INSERT INTO isp.hotspot_access_mock_jobs(tenant_id,pass_id,state,finished_at)
                VALUES(v_tenant,p_pass,'expired',clock_timestamp());
            RETURN 'expired';
        END IF;
        INSERT INTO isp.hotspot_access_device_bindings(tenant_id,pass_id,device_key,key_version,purge_after)
            VALUES(v_tenant,p_pass,p_device,p_key_version,v_due+interval '30 days');
        INSERT INTO isp.hotspot_access_mock_jobs(tenant_id,pass_id) VALUES(v_tenant,p_pass);
        INSERT INTO isp.audit_log(tenant_id,action,outcome,target_type,target_id,details)
            VALUES(v_tenant,'hotspot.mock_stage','success','pass',p_pass::text,'{"mock_only":true}');
        RETURN 'queued';
    END IF;
    IF clock_timestamp()>=v_due THEN RETURN 'expired'; END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.hotspot_access_device_bindings
        WHERE tenant_id=v_tenant AND pass_id=p_pass AND device_key=p_device
            AND key_version=p_key_version) THEN RETURN 'device_mismatch'; END IF;
    SELECT state INTO v_state FROM isp.hotspot_access_mock_jobs
        WHERE tenant_id=v_tenant AND pass_id=p_pass;
    RETURN coalesce(v_state,'blocked');
EXCEPTION WHEN SQLSTATE 'P0033' THEN
    -- The exception rolls back the entire stage call, including its intent,
    -- binding and audit; the caller can retry without partial admission.
    RETURN 'full';
END
$$;

INSERT INTO isp.schema_version(version) VALUES (33);
