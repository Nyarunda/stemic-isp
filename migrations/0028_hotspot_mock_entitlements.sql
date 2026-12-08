-- Mock-only entitlement staging. No API route, transport, activation state,
-- real device identity, credential, or worker startup. Operator lab calls only.
CREATE TABLE isp.hotspot_access_intents (
    tenant_id uuid NOT NULL,
    pass_id uuid NOT NULL,
    order_id uuid,
    voucher_id uuid,
    duration_minutes integer NOT NULL CHECK (duration_minutes BETWEEN 1 AND 525600),
    device_limit smallint NOT NULL DEFAULT 1 CHECK (device_limit=1),
    entitlement_at timestamptz NOT NULL,
    redeem_by timestamptz NOT NULL CHECK (redeem_by=entitlement_at+interval '24 hours'),
    PRIMARY KEY (tenant_id,pass_id),
    FOREIGN KEY (tenant_id,pass_id) REFERENCES isp.hotspot_passes(tenant_id,id),
    FOREIGN KEY (tenant_id,order_id) REFERENCES isp.hotspot_orders(tenant_id,id),
    FOREIGN KEY (tenant_id,voucher_id) REFERENCES isp.vouchers(tenant_id,id),
    UNIQUE (tenant_id,order_id),
    UNIQUE (tenant_id,voucher_id),
    CHECK ((order_id IS NULL) <> (voucher_id IS NULL))
);
CREATE TRIGGER hotspot_access_intent_immutable BEFORE UPDATE OR DELETE
    ON isp.hotspot_access_intents FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

-- Synthetic 32-byte device pseudonym only. No MAC, phone or session secret.
-- At most one device binding per pass. No rebind or active session in this slice.
CREATE TABLE isp.hotspot_access_device_bindings (
    tenant_id uuid NOT NULL,
    pass_id uuid NOT NULL,
    device_key bytea NOT NULL CHECK (octet_length(device_key)=32),
    key_version integer NOT NULL CHECK (key_version>0),
    purge_after timestamptz NOT NULL,
    PRIMARY KEY (tenant_id,pass_id),
    FOREIGN KEY (tenant_id,pass_id) REFERENCES isp.hotspot_access_intents(tenant_id,pass_id)
);
CREATE TRIGGER hotspot_access_binding_immutable BEFORE UPDATE
    ON isp.hotspot_access_device_bindings FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE INDEX hotspot_access_binding_purge ON isp.hotspot_access_device_bindings(tenant_id,purge_after);

-- One job per entitlement, a terminal mock decision only. No 'active'
-- state, start/end, router target, dispatch payload or network grant exists.
CREATE TABLE isp.hotspot_access_mock_jobs (
    tenant_id uuid NOT NULL,
    pass_id uuid NOT NULL,
    state text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued','blocked_fencing','expired')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    PRIMARY KEY (tenant_id,pass_id),
    FOREIGN KEY (tenant_id,pass_id) REFERENCES isp.hotspot_access_intents(tenant_id,pass_id),
    CHECK ((state='queued') = (finished_at IS NULL))
);
CREATE INDEX hotspot_access_mock_due ON isp.hotspot_access_mock_jobs(tenant_id,created_at,pass_id)
    WHERE state='queued';

ALTER TABLE isp.hotspot_access_intents ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_intents FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_device_bindings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_device_bindings FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_mock_jobs ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_mock_jobs FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_mock_intent_operator ON isp.hotspot_access_intents FOR ALL TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_binding_operator ON isp.hotspot_access_device_bindings FOR ALL TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_job_operator ON isp.hotspot_access_mock_jobs FOR ALL TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
REVOKE ALL ON isp.hotspot_access_intents,isp.hotspot_access_device_bindings,
    isp.hotspot_access_mock_jobs FROM PUBLIC,isp_app;

-- Narrow tenant-scoped source reads for the existing operator role.
CREATE POLICY hotspot_mock_pass_read ON isp.hotspot_passes FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_order_read ON isp.hotspot_orders FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_voucher_read ON isp.vouchers FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_batch_read ON isp.voucher_batches FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_journal_read ON isp.journal_entries FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_lines_read ON isp.journal_lines FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_mock_accounts_read ON isp.accounts FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.is_system_worker());

CREATE FUNCTION isp.hotspot_mock_stage(p_pass uuid,p_device bytea,p_key_version integer)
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
END
$$;

-- Bounded, deterministic database-only job. No permission to enable access.
-- No network operation or shared router claim is needed: there is no router.
CREATE FUNCTION isp.hotspot_mock_tick(p_limit integer) RETURNS integer
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_row record;
    v_count integer := 0;
BEGIN
    IF v_tenant IS NULL OR NOT isp.is_system_worker() OR p_limit IS NULL
        OR p_limit NOT BETWEEN 1 AND 20 THEN
        RAISE EXCEPTION 'invalid mock worker scope or limit' USING ERRCODE='22023';
    END IF;
    FOR v_row IN
        WITH due AS (
            SELECT j.pass_id,i.redeem_by FROM isp.hotspot_access_mock_jobs j
            JOIN isp.hotspot_access_intents i USING(tenant_id,pass_id)
            WHERE j.tenant_id=v_tenant AND j.state='queued'
            ORDER BY j.created_at,j.pass_id LIMIT p_limit FOR UPDATE OF j SKIP LOCKED
        )
        UPDATE isp.hotspot_access_mock_jobs j
        SET state=CASE WHEN clock_timestamp()>=due.redeem_by THEN 'expired'
                       ELSE 'blocked_fencing' END,finished_at=clock_timestamp()
        FROM due WHERE j.tenant_id=v_tenant AND j.pass_id=due.pass_id
        RETURNING j.pass_id,j.state
    LOOP
        INSERT INTO isp.audit_log(tenant_id,action,outcome,target_type,target_id,details)
            VALUES(v_tenant,'hotspot.mock_result','denied','pass',v_row.pass_id::text,
                   jsonb_build_object('mock_only',true,'result',v_row.state));
        v_count := v_count+1;
    END LOOP;
    RETURN v_count;
END
$$;

-- Explicit bounded lab retention sweep; never automatic or production-started.
CREATE FUNCTION isp.hotspot_mock_prune(p_limit integer) RETURNS integer
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_count integer;
BEGIN
    IF v_tenant IS NULL OR NOT isp.is_system_worker() OR p_limit IS NULL
        OR p_limit NOT BETWEEN 1 AND 100 THEN
        RAISE EXCEPTION 'invalid mock prune scope or limit' USING ERRCODE='22023';
    END IF;
    WITH due AS (
        SELECT pass_id FROM isp.hotspot_access_device_bindings
        WHERE tenant_id=v_tenant AND purge_after<=clock_timestamp()
        ORDER BY purge_after,pass_id LIMIT p_limit FOR UPDATE SKIP LOCKED
    )
    DELETE FROM isp.hotspot_access_device_bindings b USING due
        WHERE b.tenant_id=v_tenant AND b.pass_id=due.pass_id;
    GET DIAGNOSTICS v_count=ROW_COUNT;
    RETURN v_count;
END
$$;
REVOKE ALL ON FUNCTION isp.hotspot_mock_stage(uuid,bytea,integer),
    isp.hotspot_mock_tick(integer),isp.hotspot_mock_prune(integer) FROM PUBLIC,isp_app;
GRANT EXECUTE ON FUNCTION isp.hotspot_mock_stage(uuid,bytea,integer),
    isp.hotspot_mock_tick(integer),isp.hotspot_mock_prune(integer) TO isp_migrator;

INSERT INTO isp.schema_version(version) VALUES (28);
