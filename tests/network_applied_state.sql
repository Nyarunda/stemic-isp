-- Owner-only checks in disposable schema-16 database, rollback all test changes.
BEGIN;
CREATE FUNCTION pg_temp.check_true(value boolean, label text) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    IF value IS DISTINCT FROM true THEN RAISE EXCEPTION 'FAIL: %',label; END IF;
END
$$;
SELECT pg_temp.check_true((SELECT revision=1 FROM isp.wireguard_desired_revision),'initial revision');
SELECT pg_temp.check_true((SELECT NOT reporting_enabled AND NOT epoch_issued AND current_epoch=0
    AND last_observation_sequence=0 FROM isp.wireguard_reporting_control),'initial disabled');
SELECT pg_temp.check_true((SELECT count(*)=0 FROM isp.wireguard_applied_state),'no backfill');
SELECT pg_temp.check_true(jsonb_array_length(isp.wireguard_desired_snapshot()->'peers')=2,'existing peers preserved');
DO $$
BEGIN
    BEGIN PERFORM isp.wireguard_begin_epoch(); RAISE EXCEPTION 'disabled epoch accepted';
    EXCEPTION WHEN object_not_in_prerequisite_state THEN NULL; END;
END
$$;
UPDATE isp.wireguard_reporting_control SET reporting_enabled=true;
DO $$
BEGIN
    BEGIN
        PERFORM isp.wireguard_record_observation(1,1,1,clock_timestamp(),'[]');
        RAISE EXCEPTION 'enable alone accepted a report';
    EXCEPTION WHEN object_not_in_prerequisite_state THEN NULL; END;
END
$$;
SELECT pg_temp.check_true((SELECT current_epoch=0 AND NOT epoch_issued FROM isp.wireguard_reporting_control),'enable does not issue');
SELECT pg_temp.check_true(isp.wireguard_begin_epoch()=1,'first epoch');

CREATE TEMP TABLE report_fixture AS
SELECT jsonb_agg(jsonb_build_object('public_key',encode(public_key,'base64'),
    'allowed_ips',jsonb_build_array(tunnel_ip::text)) ORDER BY public_key) AS payload
FROM isp.wireguard_peers;
SELECT pg_temp.check_true((isp.wireguard_record_observation(1,1,1,clock_timestamp(),payload)->>'changed')::int=2,'first report full')
FROM report_fixture;
SELECT pg_temp.check_true(isp.wireguard_router_path_ready(
 '00000000-0000-0000-0000-000000000101','00000000-0000-0000-0000-000000000301'),'ready');
CREATE TEMP TABLE before_rows AS SELECT peer_id,xmin::text AS row_xmin,ctid AS row_ctid,changed_at FROM isp.wireguard_applied_state;
SELECT pg_temp.check_true((isp.wireguard_record_observation(1,2,1,clock_timestamp(),payload)->>'changed')::int=0,'identical no writes')
FROM report_fixture;
SELECT pg_temp.check_true(NOT EXISTS (
 SELECT 1 FROM isp.wireguard_applied_state a JOIN before_rows b USING(peer_id)
 WHERE (a.xmin::text,a.ctid,a.changed_at) IS DISTINCT FROM (b.row_xmin,b.row_ctid,b.changed_at)
),'unchanged physical rows');
SELECT pg_temp.check_true((SELECT count(*)=2 FROM isp.audit_log WHERE action='wireguard.control_changed'),'no audit per report');
SELECT pg_temp.check_true((SELECT bool_and(tenant_id IS NULL AND details->>'session_user'=session_user)
 FROM isp.audit_log WHERE action='wireguard.control_changed'),'platform audit session identity');

-- Duplicate allowed IPs are valid drift, not an exact match.
SELECT pg_temp.check_true((isp.wireguard_record_observation(1,3,1,clock_timestamp(),
 jsonb_set(payload,'{0,allowed_ips}',jsonb_build_array(payload#>>'{0,allowed_ips,0}',payload#>>'{0,allowed_ips,0}')))->>'changed')::int=1,
 'single delta') FROM report_fixture;
SELECT pg_temp.check_true(NOT isp.wireguard_router_path_ready(
 '00000000-0000-0000-0000-000000000101','00000000-0000-0000-0000-000000000301'),'duplicate mismatch');
DO $$
DECLARE bad jsonb; payload jsonb;
BEGIN
    SELECT r.payload INTO payload FROM report_fixture r;
    FOREACH bad IN ARRAY ARRAY[
        '{}'::jsonb,'[null]'::jsonb,
        jsonb_set(payload,'{0,allowed_ips}','["999.1.1.1/32"]'),
        jsonb_set(payload,'{0,allowed_ips}','["100.96.0.2/99"]'),
        payload || jsonb_build_array(payload->0),
        jsonb_build_array(repeat('x',16*1024*1024))
    ] LOOP
        BEGIN
            PERFORM isp.wireguard_record_observation(1,4,1,clock_timestamp(),bad);
            RAISE EXCEPTION 'invalid report accepted';
        EXCEPTION WHEN invalid_parameter_value OR invalid_text_representation THEN NULL; END;
    END LOOP;
    BEGIN
        PERFORM isp.wireguard_record_observation(1,3,1,clock_timestamp(),payload);
        RAISE EXCEPTION 'replay accepted';
    EXCEPTION WHEN object_not_in_prerequisite_state THEN NULL; END;
    BEGIN
        PERFORM isp.wireguard_record_observation(1,4,999,clock_timestamp(),payload);
        RAISE EXCEPTION 'future revision accepted';
    EXCEPTION WHEN invalid_parameter_value THEN NULL; END;
    BEGIN
        PERFORM isp.wireguard_record_observation(1,4,1,clock_timestamp()-interval '31 seconds',payload);
        RAISE EXCEPTION 'stale observation accepted';
    EXCEPTION WHEN invalid_parameter_value THEN NULL; END;
END
$$;
SELECT pg_temp.check_true((SELECT last_observation_sequence=3 FROM isp.wireguard_reporting_control),'invalid reports atomic');

-- Revocation and tenant suspension invalidate all readiness immediately.
UPDATE isp.wireguard_peers SET revoked_at=clock_timestamp()
 WHERE id='00000000-0000-0000-0000-000000000401';
SELECT pg_temp.check_true((SELECT revision=2 FROM isp.wireguard_desired_revision),'revoke increments');
SELECT pg_temp.check_true(NOT isp.wireguard_router_path_ready(
 '00000000-0000-0000-0000-000000000102','00000000-0000-0000-0000-000000000302'),'global revision invalidates');
SELECT pg_temp.check_true((isp.wireguard_record_observation(1,4,1,clock_timestamp(),payload)->>'known_present')::int=2,'old revision revoked present retained')
FROM report_fixture;
SELECT pg_temp.check_true((SELECT present FROM isp.wireguard_applied_state WHERE peer_id='00000000-0000-0000-0000-000000000401'),'revoked presence recorded');
SELECT pg_temp.check_true((isp.wireguard_record_observation(1,5,2,clock_timestamp(),jsonb_build_array(payload->1))->>'changed')::int=1,'revoked absence')
FROM report_fixture;
SELECT pg_temp.check_true(isp.wireguard_router_path_ready(
 '00000000-0000-0000-0000-000000000102','00000000-0000-0000-0000-000000000302'),'fresh current revision');
UPDATE isp.tenants SET status='paused' WHERE id='00000000-0000-0000-0000-000000000102';
SELECT pg_temp.check_true((SELECT revision=3 FROM isp.wireguard_desired_revision),'pause bumps');
SELECT pg_temp.check_true(jsonb_array_length(isp.wireguard_desired_snapshot()->'peers')=0,'no desired peers');
UPDATE isp.tenants SET status='active' WHERE id='00000000-0000-0000-0000-000000000102';
UPDATE isp.wireguard_reporting_control SET reporting_enabled=false;
UPDATE isp.wireguard_reporting_control SET reporting_enabled=true;
SELECT pg_temp.check_true((SELECT current_epoch=1 AND NOT epoch_issued FROM isp.wireguard_reporting_control),'reenable not issued');
DO $$
BEGIN
    BEGIN
        PERFORM isp.wireguard_record_observation(1,6,4,clock_timestamp(),'[]');
        RAISE EXCEPTION 'old epoch accepted after enable';
    EXCEPTION WHEN object_not_in_prerequisite_state THEN NULL; END;
    BEGIN
        UPDATE isp.wireguard_reporting_control SET current_epoch=0;
        RAISE EXCEPTION 'epoch decrease accepted';
    EXCEPTION WHEN check_violation THEN NULL; END;
END
$$;
SELECT pg_temp.check_true(isp.wireguard_begin_epoch()=2,'second epoch');
SELECT pg_temp.check_true((isp.wireguard_record_observation(2,1,4,clock_timestamp(),jsonb_build_array(payload->1))->>'changed')::int=2,'new epoch refreshes unchanged rows')
FROM report_fixture;
SELECT pg_temp.check_true((SELECT count(*)=5 FROM isp.audit_log WHERE action='wireguard.control_changed'),'only lifecycle audited');
SELECT pg_temp.check_true(NOT has_function_privilege('isp_app','isp.wireguard_begin_epoch()','EXECUTE')
 AND NOT has_function_privilege('isp_app','isp.wireguard_record_observation(bigint,bigint,bigint,timestamptz,jsonb)','EXECUTE')
 AND NOT has_table_privilege('isp_app','isp.wireguard_reporting_control','UPDATE')
 AND NOT has_table_privilege('isp_app','isp.wireguard_applied_state','UPDATE'),'runtime no writer grants');
SET LOCAL ROLE isp_app;
SELECT set_config('app.tenant_id','00000000-0000-0000-0000-000000000101',true);
SELECT set_config('app.system_worker','on',true);
DO $$
BEGIN
    IF (SELECT count(*) FROM isp.wireguard_applied_state)<>1 OR EXISTS(
        SELECT 1 FROM isp.wireguard_applied_state WHERE tenant_id<>'00000000-0000-0000-0000-000000000101'
    ) THEN RAISE EXCEPTION 'applied-state RLS leak'; END IF;
END
$$;
RESET ROLE;

-- Exercise SECURITY DEFINER with a real non-superuser effective role,
-- no table privileges, no role memberships, and only these three grants.
-- Creation/grants/report are rolled back with this disposable fixture.
CREATE ROLE wg_observation_test NOLOGIN NOSUPERUSER NOBYPASSRLS NOINHERIT;
GRANT USAGE ON SCHEMA isp TO wg_observation_test;
GRANT EXECUTE ON FUNCTION isp.wireguard_desired_snapshot(),
    isp.wireguard_record_observation(bigint,bigint,bigint,timestamptz,jsonb),
    isp.wireguard_router_path_ready(uuid,uuid) TO wg_observation_test;
SET LOCAL ROLE wg_observation_test;
DO $$
DECLARE snapshot jsonb; observation jsonb; result jsonb;
BEGIN
    IF current_user <> 'wg_observation_test'
        OR EXISTS (SELECT 1 FROM pg_roles WHERE rolname=current_user AND (rolsuper OR rolbypassrls))
        OR has_table_privilege(current_user,'isp.wireguard_peers','SELECT')
        OR has_table_privilege(current_user,'isp.wireguard_reporting_control','SELECT')
        OR has_table_privilege(current_user,'isp.wireguard_applied_state','UPDATE')
        OR has_function_privilege(current_user,'isp.wireguard_begin_epoch()','EXECUTE')
    THEN RAISE EXCEPTION 'test caller unexpectedly privileged'; END IF;
    snapshot := isp.wireguard_desired_snapshot();
    IF (snapshot->>'revision')::bigint<>4 OR jsonb_array_length(snapshot->'peers')<>1
    THEN RAISE EXCEPTION 'non-superuser snapshot failed'; END IF;
    SELECT jsonb_agg(jsonb_build_object('public_key',p->>'public_key',
        'allowed_ips',jsonb_build_array((p->>'tunnel_ip') || '/32')))
    INTO observation FROM jsonb_array_elements(snapshot->'peers') p;
    result := isp.wireguard_record_observation(2,2,(snapshot->>'revision')::bigint,
        clock_timestamp(),observation);
    IF (result->>'known_present')::int<>1 OR (result->>'changed')::int<>0
    THEN RAISE EXCEPTION 'non-superuser report failed'; END IF;
END
$$;
-- Readiness uses statement_timestamp(): verify in a fresh statement.
DO $$
BEGIN
    IF NOT isp.wireguard_router_path_ready(
        '00000000-0000-0000-0000-000000000102','00000000-0000-0000-0000-000000000302')
    THEN RAISE EXCEPTION 'non-superuser readiness failed'; END IF;
END
$$;
RESET ROLE;
ROLLBACK;
-- Separate transaction so isolation can be selected before any query.
BEGIN ISOLATION LEVEL REPEATABLE READ;
DO $$
BEGIN
    BEGIN
        PERFORM isp.wireguard_record_observation(1,1,1,clock_timestamp(),'[]');
        RAISE EXCEPTION 'repeatable read report accepted';
    EXCEPTION WHEN invalid_transaction_state THEN NULL; END;
END
$$;
ROLLBACK;
SELECT 'PASS: applied-state migration and report contracts';
