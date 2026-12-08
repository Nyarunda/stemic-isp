-- Follow-up to 0026 (review of PR #79): a row lock held by a concurrent worker
-- made archive/restore raise 55P03 instead of returning the documented 'busy'.
-- Same signatures, owner, invoker rights and grants; only the lock handling changes.
CREATE OR REPLACE FUNCTION isp.router_job_archive(p_router uuid,p_job uuid) RETURNS text
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_state text;
    v_revision bigint;
BEGIN
    IF v_tenant IS NULL OR p_router IS NULL OR p_job IS NULL THEN
        RAISE EXCEPTION 'operator tenant scope required' USING ERRCODE='42501';
    END IF;
    IF NOT pg_try_advisory_xact_lock(hashtextextended(v_tenant::text,1937011369)) THEN
        RETURN 'busy'; END IF;
    IF NOT pg_try_advisory_xact_lock(1398035021,24) THEN RETURN 'busy'; END IF;
    BEGIN
        SELECT state INTO v_state FROM isp.router_jobs
            WHERE tenant_id=v_tenant AND router_id=p_router AND job_id=p_job FOR UPDATE NOWAIT;
    EXCEPTION WHEN lock_not_available THEN RETURN 'busy';
    END;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    IF v_state='archived' THEN RETURN 'archived'; END IF;
    IF v_state NOT IN ('terminal','cancelled') THEN RETURN 'busy'; END IF;
    IF EXISTS(SELECT 1 FROM isp.router_read_claims WHERE tenant_id=v_tenant AND router_id=p_router
        AND expires_at>clock_timestamp()) THEN RETURN 'busy'; END IF;
    SELECT revision INTO v_revision FROM isp.routers WHERE tenant_id=v_tenant AND id=p_router;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    UPDATE isp.router_jobs SET state='archived',archived_at=clock_timestamp(),
        archived_from=v_state,archived_router_revision=v_revision,updated_at=clock_timestamp()
        WHERE tenant_id=v_tenant AND router_id=p_router AND job_id=p_job;
    INSERT INTO isp.audit_log(tenant_id,action,outcome,target_type,target_id,details)
        VALUES(v_tenant,'routers.job_archive','success','router',p_router::text,
            jsonb_build_object('job_id',p_job,'previous_state',v_state));
    RETURN 'archived';
END
$$;
CREATE OR REPLACE FUNCTION isp.router_job_restore(p_router uuid,p_job uuid) RETURNS text
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_revision bigint;
    v_old_revision bigint;
    v_new_job uuid := gen_random_uuid();
BEGIN
    IF v_tenant IS NULL OR p_router IS NULL OR p_job IS NULL THEN
        RAISE EXCEPTION 'operator tenant scope required' USING ERRCODE='42501';
    END IF;
    IF NOT pg_try_advisory_xact_lock(hashtextextended(v_tenant::text,1937011369)) THEN
        RETURN 'busy'; END IF;
    IF NOT pg_try_advisory_xact_lock(1398035021,24) THEN RETURN 'busy'; END IF;
    BEGIN
        SELECT archived_router_revision INTO v_old_revision FROM isp.router_jobs
            WHERE tenant_id=v_tenant AND router_id=p_router AND job_id=p_job AND state='archived'
            FOR UPDATE NOWAIT;
    EXCEPTION WHEN lock_not_available THEN RETURN 'busy';
    END;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT r.revision INTO v_revision FROM isp.routers r JOIN isp.tenants t ON t.id=r.tenant_id
        WHERE r.tenant_id=v_tenant AND r.id=p_router AND r.retired_at IS NULL AND t.status='active';
    IF NOT FOUND OR v_revision<=v_old_revision THEN RETURN 'revision_required'; END IF;
    IF EXISTS(SELECT 1 FROM isp.router_read_claims WHERE tenant_id=v_tenant AND router_id=p_router
        AND expires_at>clock_timestamp()) THEN RETURN 'busy'; END IF;
    IF (SELECT count(*) FROM isp.router_jobs WHERE tenant_id=v_tenant AND state<>'archived') >= 100
        OR (SELECT count(*) FROM isp.router_jobs WHERE state<>'archived') >= 1000 THEN RETURN 'full'; END IF;
    UPDATE isp.router_jobs SET job_id=v_new_job,state='queued',router_revision=v_revision,
        trust_revision=v_revision,attempt_count=0,retry_deadline=clock_timestamp()+interval '24 hours',
        due_at=clock_timestamp(),updated_at=clock_timestamp(),last_result='revision_changed',
        archived_at=NULL,archived_from=NULL,archived_router_revision=NULL
        WHERE tenant_id=v_tenant AND router_id=p_router AND job_id=p_job;
    INSERT INTO isp.audit_log(tenant_id,action,outcome,target_type,target_id,details)
        VALUES(v_tenant,'routers.job_restore','success','router',p_router::text,
            jsonb_build_object('old_job_id',p_job,'new_job_id',v_new_job,'revision',v_revision));
    RETURN 'restored';
END
$$;

INSERT INTO isp.schema_version(version) VALUES (27);
