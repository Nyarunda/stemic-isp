-- 0023 reserved for the voucher lane. Scheduled mock reads only.
-- One durable recurring job per device; bounded storage including terminal rows.
CREATE TABLE isp.router_jobs (
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    job_id uuid NOT NULL DEFAULT gen_random_uuid(),
    router_revision bigint NOT NULL CHECK (router_revision > 0),
    trust_revision bigint NOT NULL CHECK (trust_revision = router_revision),
    state text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued','leased','retry_wait','terminal','cancelled')),
    due_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    attempt_count integer NOT NULL DEFAULT 0 CHECK (attempt_count BETWEEN 0 AND 5),
    retry_deadline timestamptz NOT NULL DEFAULT clock_timestamp() + interval '24 hours',
    claim_id uuid,
    worker_id uuid,
    lease_until timestamptz,
    last_result text CHECK (last_result IN ('ok','blocked','tls','authentication',
        'timeout','invalid_reply','unavailable','discarded','lease_expired','retired','revision_changed')),
    PRIMARY KEY (tenant_id, job_id),
    UNIQUE (tenant_id, router_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers(tenant_id,id),
    CHECK ((state = 'leased' AND num_nonnulls(claim_id,worker_id,lease_until) = 3)
        OR (state <> 'leased' AND num_nonnulls(claim_id,worker_id,lease_until) = 0))
);
CREATE UNIQUE INDEX router_jobs_one_tenant_lease ON isp.router_jobs(tenant_id)
    WHERE state = 'leased';
CREATE INDEX router_jobs_due ON isp.router_jobs(tenant_id,due_at,router_id)
    WHERE state IN ('queued','retry_wait');
ALTER TABLE isp.router_jobs ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_jobs FORCE ROW LEVEL SECURITY;
CREATE POLICY router_jobs_worker ON isp.router_jobs FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY router_jobs_owner ON isp.router_jobs FOR ALL TO isp_migrator
    USING (true) WITH CHECK (true);
REVOKE ALL ON isp.router_jobs FROM PUBLIC, isp_app;
GRANT SELECT ON isp.router_jobs TO isp_app;
GRANT UPDATE (router_revision,trust_revision,state,due_at,updated_at,attempt_count,
    retry_deadline,claim_id,worker_id,lease_until,last_result) ON isp.router_jobs TO isp_app;

-- Global count is intentionally hidden; the narrow function only returns
-- admission status. All inserts serialize on this short xact lock.
CREATE POLICY router_jobs_enroll_router ON isp.routers FOR SELECT TO isp_migrator
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY router_jobs_enroll_tenant ON isp.tenants FOR SELECT TO isp_migrator
    USING (id = isp.current_tenant_id());
CREATE FUNCTION isp.router_job_enroll(p_router uuid) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE
    v_tenant uuid := isp.current_tenant_id();
    v_revision bigint;
BEGIN
    IF NOT isp.is_system_worker() OR v_tenant IS NULL OR p_router IS NULL THEN
        RAISE EXCEPTION 'router scheduler scope required' USING ERRCODE='42501';
    END IF;
    PERFORM pg_advisory_xact_lock(1398035021,24);
    SELECT r.revision INTO v_revision FROM isp.routers r JOIN isp.tenants t ON t.id=r.tenant_id
        WHERE r.tenant_id=v_tenant AND r.id=p_router AND r.retired_at IS NULL AND t.status='active';
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    IF EXISTS (SELECT 1 FROM isp.router_jobs WHERE tenant_id=v_tenant AND router_id=p_router) THEN
        RETURN 'existing';
    END IF;
    IF (SELECT count(*) FROM isp.router_jobs WHERE tenant_id=v_tenant) >= 100
        OR (SELECT count(*) FROM isp.router_jobs) >= 1000 THEN RETURN 'full'; END IF;
    INSERT INTO isp.router_jobs(tenant_id,router_id,router_revision,trust_revision)
        VALUES(v_tenant,p_router,v_revision,v_revision);
    RETURN 'enrolled';
END
$$;
REVOKE ALL ON FUNCTION isp.router_job_enroll(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.router_job_enroll(uuid) TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (24);
