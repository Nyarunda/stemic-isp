\set ON_ERROR_STOP on
-- Only run in disposable CI database. All values are synthetic.
BEGIN;
INSERT INTO isp.tenants(id,slug,display_name) VALUES
    ('00000000-0000-0000-0000-000000028001','hotspot-mock-a','Mock A'),
    ('00000000-0000-0000-0000-000000028002','hotspot-mock-b','Mock B');
INSERT INTO isp.users(id,email,display_name,password_hash)
    VALUES('00000000-0000-0000-0000-000000028100','mock-fixture@example.test','Mock','$argon2id$fixture');
INSERT INTO isp.service_plans(tenant_id,id,name,kind,price_minor,duration_minutes,down_kbps,up_kbps,created_by)
    VALUES('00000000-0000-0000-0000-000000028001','00000000-0000-0000-0000-000000028200',
        'Mock timed plan','hotspot',100,60,1000,1000,'00000000-0000-0000-0000-000000028100');
INSERT INTO isp.agents(tenant_id,id,name,commission_bp)
    VALUES('00000000-0000-0000-0000-000000028001','00000000-0000-0000-0000-000000028300','Mock agent',1000);
INSERT INTO isp.voucher_batches(tenant_id,id,agent_id,plan_id,plan_name,duration_minutes,
    net_minor,tax_minor,face_minor,commission_bp,quantity,expires_at,idempotency_key)
    VALUES('00000000-0000-0000-0000-000000028001','00000000-0000-0000-0000-000000028400',
    '00000000-0000-0000-0000-000000028300','00000000-0000-0000-0000-000000028200',
    'Mock timed plan',60,90,10,100,1000,3,now()+interval '1 day','mock-batch');
INSERT INTO isp.vouchers(tenant_id,id,batch_id,code_hash,last4)
    SELECT '00000000-0000-0000-0000-000000028001',id,'00000000-0000-0000-0000-000000028400',
        decode(repeat(k,32),'hex'),'TEST'
    FROM (VALUES('00000000-0000-0000-0000-000000028501'::uuid,'01'),
                ('00000000-0000-0000-0000-000000028502'::uuid,'02'),
                ('00000000-0000-0000-0000-000000028503'::uuid,'03')) v(id,k);
UPDATE isp.vouchers SET state='redeemed',redeemed_at=now(),redeemed_phone='+254700000001'
    WHERE id IN ('00000000-0000-0000-0000-000000028501','00000000-0000-0000-0000-000000028502');

-- Fresh paid order; old paid order fixture; deliberately unverified pending order.
INSERT INTO isp.hotspot_orders(tenant_id,id,plan_id,plan_name,duration_minutes,net_minor,tax_minor,
    gross_minor,phone,idempotency_key,status,payment_ref,paid_at,created_at,expires_at)
SELECT '00000000-0000-0000-0000-000000028001',id,'00000000-0000-0000-0000-000000028200',
    'Mock timed plan',60,90,10,100,'+254700000001','mock-order-'||id::text,
    status,CASE WHEN status='paid' THEN 'MOCK' END,
    CASE WHEN status='paid' THEN issued END,issued,issued+interval '15 minutes'
FROM (VALUES
    ('00000000-0000-0000-0000-000000028601'::uuid,'pending',now()),
    ('00000000-0000-0000-0000-000000028602'::uuid,'paid',now()-interval '32 days'),
    ('00000000-0000-0000-0000-000000028603'::uuid,'pending',now())
) v(id,status,issued);
-- Posting lines together in the original transaction satisfies the journal guard.
DO $$
DECLARE v_tenant uuid := '00000000-0000-0000-0000-000000028001';
    v_key text; v_entry uuid; v_voucher boolean;
BEGIN
    FOR v_key IN SELECT unnest(ARRAY[
        'hotspot:00000000-0000-0000-0000-000000028601',
        'hotspot:00000000-0000-0000-0000-000000028602',
        'voucher:00000000-0000-0000-0000-000000028501'])
    LOOP
        v_voucher := v_key LIKE 'voucher:%';
        INSERT INTO isp.journal_entries(tenant_id,idempotency_key)
            VALUES(v_tenant,v_key) RETURNING id INTO v_entry;
        INSERT INTO isp.journal_lines(tenant_id,entry_id,line_no,account_id,debit_minor,credit_minor)
        SELECT v_tenant,v_entry,n,a.id,d,c
        FROM (VALUES(1,CASE WHEN v_voucher THEN '2400' ELSE '1020' END,100,0),
            (2,'4100',0,90),(3,'2200',0,10),
            (4,'5200',CASE WHEN v_voucher THEN 10 ELSE 0 END,0),
            (5,'2300',0,CASE WHEN v_voucher THEN 10 ELSE 0 END)) l(n,code,d,c)
        JOIN isp.accounts a ON a.tenant_id=v_tenant AND a.code=l.code
        WHERE d<>0 OR c<>0;
    END LOOP;
END $$;
UPDATE isp.hotspot_orders SET status='paid',paid_at=now(),payment_ref='MOCK'
    WHERE id='00000000-0000-0000-0000-000000028601';
INSERT INTO isp.hotspot_passes(tenant_id,id,order_id,phone,duration_minutes,created_at)
    SELECT tenant_id,pass,id,phone,duration_minutes,coalesce(paid_at,created_at)
    FROM isp.hotspot_orders o JOIN (VALUES
        ('00000000-0000-0000-0000-000000028601'::uuid,'00000000-0000-0000-0000-000000028701'::uuid),
        ('00000000-0000-0000-0000-000000028602'::uuid,'00000000-0000-0000-0000-000000028702'::uuid),
        ('00000000-0000-0000-0000-000000028603'::uuid,'00000000-0000-0000-0000-000000028703'::uuid)
    ) v(source,pass) ON o.id=v.source;
INSERT INTO isp.hotspot_passes(tenant_id,id,voucher_id,phone,duration_minutes,created_at)
    SELECT tenant_id,pass,id,'+254700000001',60,coalesce(redeemed_at,created_at)
    FROM isp.vouchers o JOIN (VALUES
        ('00000000-0000-0000-0000-000000028501'::uuid,'00000000-0000-0000-0000-000000028704'::uuid),
        ('00000000-0000-0000-0000-000000028502'::uuid,'00000000-0000-0000-0000-000000028705'::uuid),
        ('00000000-0000-0000-0000-000000028503'::uuid,'00000000-0000-0000-0000-000000028706'::uuid)
    ) v(source,pass) ON o.id=v.source;
COMMIT;

-- Disposable capacity-only fixture. The synthetic direct inserts below are
-- not financially backed entitlements and never pass through the stage path.
-- Roll the entire fixture back; the real stage test starts with an empty queue.
BEGIN;
INSERT INTO isp.tenants(id,slug,display_name)
SELECT md5('cap-tenant-'||n)::uuid,'mock-cap-'||n,'Mock cap '||n
FROM generate_series(1,11) n;
INSERT INTO isp.service_plans(tenant_id,id,name,kind,price_minor,duration_minutes,down_kbps,up_kbps,created_by)
SELECT md5('cap-tenant-'||n)::uuid,md5('cap-plan-'||n)::uuid,'Mock cap plan',
    'hotspot',100,60,1000,1000,'00000000-0000-0000-0000-000000028100'
FROM generate_series(1,11) n;
INSERT INTO isp.hotspot_orders(tenant_id,id,plan_id,plan_name,duration_minutes,
    net_minor,tax_minor,gross_minor,phone,idempotency_key)
SELECT md5('cap-tenant-'||n)::uuid,md5('cap-order-'||n||'-'||j)::uuid,
    md5('cap-plan-'||n)::uuid,'Mock cap plan',60,100,0,100,'+254700000001',
    'cap-order-'||n||'-'||j
FROM generate_series(1,11) n CROSS JOIN generate_series(1,100) j
WHERE n<=10 OR j=1;
INSERT INTO isp.hotspot_passes(tenant_id,id,order_id,phone,duration_minutes)
SELECT tenant_id,md5('cap-pass-'||id)::uuid,id,phone,duration_minutes
FROM isp.hotspot_orders WHERE idempotency_key LIKE 'cap-order-%';
INSERT INTO isp.hotspot_access_intents(tenant_id,pass_id,order_id,duration_minutes,entitlement_at,redeem_by)
SELECT p.tenant_id,p.id,p.order_id,p.duration_minutes,p.created_at,p.created_at+interval '24 hours'
FROM isp.hotspot_passes p JOIN isp.hotspot_orders o ON (p.tenant_id,p.order_id)=(o.tenant_id,o.id)
WHERE o.idempotency_key LIKE 'cap-order-%';
INSERT INTO isp.hotspot_access_mock_jobs(tenant_id,pass_id)
SELECT tenant_id,pass_id FROM isp.hotspot_access_intents
WHERE tenant_id IN (SELECT md5('cap-tenant-'||n)::uuid FROM generate_series(1,10) n);
DO $capacity$
BEGIN
    IF (SELECT queued_count FROM isp.hotspot_mock_queue_capacity)<>1000 THEN
        RAISE EXCEPTION 'global capacity counter mismatch'; END IF;
    BEGIN
        INSERT INTO isp.hotspot_access_mock_jobs(tenant_id,pass_id)
        SELECT tenant_id,pass_id FROM isp.hotspot_access_intents
        WHERE tenant_id=md5('cap-tenant-11')::uuid;
        RAISE EXCEPTION 'global capacity exceeded';
    EXCEPTION WHEN SQLSTATE 'P0033' THEN NULL; END;
END $capacity$;
SET LOCAL ROLE isp_migrator;
SELECT set_config('app.tenant_id','00000000-0000-0000-0000-000000028001',true);
SELECT set_config('app.system_worker','on',true);
DO $capacity$
DECLARE p uuid := '00000000-0000-0000-0000-000000028701';
    d bytea := decode(repeat('11',32),'hex');
BEGIN
    -- Mutating functions and readback must use separate SQL statements.
    -- A SELECT subquery in the same expression may retain the snapshot
    -- taken before the volatile function's writes.
    IF isp.hotspot_mock_stage(p,d,1) IS DISTINCT FROM 'full' THEN
        RAISE EXCEPTION 'stage did not report global full'; END IF;
    IF EXISTS(SELECT 1 FROM isp.hotspot_access_intents WHERE pass_id=p)
        OR EXISTS(SELECT 1 FROM isp.hotspot_access_device_bindings WHERE pass_id=p)
        OR EXISTS(SELECT 1 FROM isp.hotspot_access_mock_jobs WHERE pass_id=p)
        OR (SELECT queued_count FROM isp.hotspot_mock_queue_capacity) IS DISTINCT FROM 1000
        THEN RAISE EXCEPTION 'full admission must be atomic'; END IF;
END $capacity$;
SELECT set_config('app.tenant_id',md5('cap-tenant-1')::uuid::text,true);
DO $capacity$
BEGIN
    IF isp.hotspot_mock_tick(1)<>1 THEN RAISE EXCEPTION 'release failed'; END IF;
    IF (SELECT queued_count FROM isp.hotspot_mock_queue_capacity)<>999 THEN
        RAISE EXCEPTION 'slot not released'; END IF;
    BEGIN
        UPDATE isp.hotspot_access_mock_jobs SET state='queued',finished_at=NULL
            WHERE state='blocked_fencing';
        RAISE EXCEPTION 'terminal job reopened';
    EXCEPTION WHEN check_violation THEN NULL; END;
END $capacity$;
SELECT set_config('app.tenant_id','00000000-0000-0000-0000-000000028001',true);
DO $capacity$
DECLARE p uuid := '00000000-0000-0000-0000-000000028701';
    d bytea := decode(repeat('11',32),'hex');
    stage_result text;
    queued integer;
BEGIN
    -- Assert each effect and readback independently. Do not combine
    -- mutating function calls and snapshot reads in one OR expression.
    stage_result := isp.hotspot_mock_stage(p,d,1);
    IF stage_result IS DISTINCT FROM 'queued' THEN
        RAISE EXCEPTION 'slot reuse admission returned %',stage_result; END IF;
    SELECT queued_count INTO queued FROM isp.hotspot_mock_queue_capacity;
    IF queued IS DISTINCT FROM 1000 THEN
        RAISE EXCEPTION 'slot reuse counter expected 1000, got %',queued; END IF;
    IF (SELECT count(*) FROM isp.hotspot_access_intents WHERE pass_id=p)<>1
        OR (SELECT count(*) FROM isp.hotspot_access_device_bindings WHERE pass_id=p)<>1
        OR (SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE pass_id=p AND state='queued')<>1
        THEN RAISE EXCEPTION 'slot reuse did not create exactly one intent, binding and queued job'; END IF;
    stage_result := isp.hotspot_mock_stage(p,d,1);
    IF stage_result IS DISTINCT FROM 'queued' THEN
        RAISE EXCEPTION 'replay at global capacity returned %',stage_result; END IF;
    SELECT queued_count INTO queued FROM isp.hotspot_mock_queue_capacity;
    IF queued IS DISTINCT FROM 1000 THEN
        RAISE EXCEPTION 'replay changed global capacity: %',queued; END IF;
    IF (SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE pass_id=p AND state='queued')<>1
        THEN RAISE EXCEPTION 'replay did not preserve unique queued job'; END IF;
END $capacity$;
ROLLBACK;
DO $capacity$
BEGIN
    IF (SELECT queued_count FROM isp.hotspot_mock_queue_capacity)<>0
        OR has_table_privilege('isp_app','isp.hotspot_mock_queue_capacity','SELECT')
        THEN RAISE EXCEPTION 'rollback or capacity privacy failed'; END IF;
END $capacity$;

BEGIN;
SET LOCAL ROLE isp_migrator;
SELECT set_config('app.tenant_id','00000000-0000-0000-0000-000000028001',true);
SELECT set_config('app.system_worker','on',true);
DO $$
DECLARE
    p uuid := '00000000-0000-0000-0000-000000028701';
    v uuid := '00000000-0000-0000-0000-000000028704';
    d bytea := decode(repeat('11',32),'hex');
    other_d bytea := decode(repeat('22',32),'hex');
    due timestamptz;
BEGIN
    IF isp.hotspot_mock_stage(p,d,1)<>'queued' OR isp.hotspot_mock_stage(v,d,1)<>'queued'
        THEN RAISE EXCEPTION 'paid and redeemed sources must queue'; END IF;
    SELECT redeem_by INTO due FROM isp.hotspot_access_intents WHERE pass_id=p;
    IF isp.hotspot_mock_stage(p,d,1)<>'queued' OR isp.hotspot_mock_stage(p,other_d,1)<>'device_mismatch'
        OR isp.hotspot_mock_stage(p,d,2)<>'device_mismatch'
        THEN RAISE EXCEPTION 'replay or device uniqueness failed'; END IF;
    IF (SELECT count(*) FROM isp.hotspot_access_intents)<>2
        OR (SELECT count(*) FROM isp.hotspot_access_device_bindings)<>2
        OR (SELECT count(*) FROM isp.hotspot_access_mock_jobs)<>2
        OR EXISTS(SELECT 1 FROM isp.hotspot_access_intents WHERE redeem_by<>entitlement_at+interval '24 hours')
        OR due<>(SELECT redeem_by FROM isp.hotspot_access_intents WHERE pass_id=p)
        THEN RAISE EXCEPTION 'duplicate or mutable entitlement'; END IF;
    IF isp.hotspot_mock_stage('00000000-0000-0000-0000-000000028702',d,1)<>'expired'
        OR isp.hotspot_mock_stage('00000000-0000-0000-0000-000000028703',d,1)<>'unverified'
        OR isp.hotspot_mock_stage('00000000-0000-0000-0000-000000028705',d,1)<>'unverified'
        OR isp.hotspot_mock_stage('00000000-0000-0000-0000-000000028706',d,1)<>'unverified'
        THEN RAISE EXCEPTION 'expiry or backing validation failed'; END IF;
    IF (SELECT count(*) FROM isp.hotspot_access_device_bindings)<>2
        THEN RAISE EXCEPTION 'invalid pass obtained device binding'; END IF;
    IF isp.hotspot_mock_tick(1)<>1 OR isp.hotspot_mock_tick(20)<>1 OR isp.hotspot_mock_tick(20)<>0
        THEN RAISE EXCEPTION 'job bound or idempotency failed'; END IF;
    IF isp.hotspot_mock_stage(p,d,1)<>'blocked_fencing'
        OR isp.hotspot_mock_stage(v,d,1)<>'blocked_fencing'
        OR EXISTS(SELECT 1 FROM isp.hotspot_access_mock_jobs WHERE state='queued')
        THEN RAISE EXCEPTION 'mock must never activate'; END IF;
    IF (SELECT queued_count FROM isp.hotspot_mock_queue_capacity)<>0 THEN RAISE EXCEPTION 'queue counter did not drain'; END IF;
    IF isp.hotspot_mock_prune(100)<>0 THEN RAISE EXCEPTION 'premature prune'; END IF;
    BEGIN
        UPDATE isp.hotspot_access_intents SET redeem_by=redeem_by+interval '1 hour' WHERE pass_id=p;
        RAISE EXCEPTION 'mutable snapshot';
    EXCEPTION WHEN insufficient_privilege THEN NULL; END;
END $$;
COMMIT;

BEGIN;
SET LOCAL ROLE isp_migrator;
SELECT set_config('app.tenant_id','00000000-0000-0000-0000-000000028002',true);
SELECT set_config('app.system_worker','on',true);
DO $$
BEGIN
    IF isp.hotspot_mock_stage('00000000-0000-0000-0000-000000028701',decode(repeat('11',32),'hex'),1)<>'missing'
        OR isp.hotspot_mock_tick(20)<>0 OR isp.hotspot_mock_prune(100)<>0
        OR (SELECT count(*) FROM isp.hotspot_access_intents)<>0
        OR (SELECT count(*) FROM isp.hotspot_access_device_bindings)<>0
        THEN RAISE EXCEPTION 'cross tenant leak'; END IF;
END $$;
COMMIT;

DO $$
BEGIN
    IF has_function_privilege('isp_app','isp.hotspot_mock_stage(uuid,bytea,integer)','EXECUTE')
        OR has_function_privilege('isp_app','isp.hotspot_mock_tick(integer)','EXECUTE')
        OR has_table_privilege('isp_app','isp.hotspot_access_device_bindings','SELECT')
        THEN RAISE EXCEPTION 'runtime access to mock path'; END IF;
END $$;
\echo PASS: mock hotspot entitlements
