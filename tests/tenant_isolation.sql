\set ON_ERROR_STOP on
BEGIN;
-- Run only against the development database as isp_owner. All rows roll back.
INSERT INTO isp.tenants (id, slug, display_name) VALUES
('e8c0c3b0-c789-4a44-a4d9-9fa7ae529a01', 'rls-test-tenant-a', 'Isolation test A'),
('e8c0c3b0-c789-4a44-a4d9-9fa7ae529a02', 'rls-test-tenant-b', 'Isolation test B');
SET LOCAL ROLE isp_app;
DO $$ BEGIN
    IF (SELECT count(*) FROM isp.tenants) <> 0 THEN
        RAISE EXCEPTION 'Unscoped access returned tenants';
    END IF;
    -- Phase 1B grants column-level INSERT/UPDATE (platform staff create ISPs,
    -- guarded by RLS); DELETE and TRUNCATE must never be granted.
    IF has_table_privilege(current_user, 'isp.tenants', 'DELETE') OR
       has_table_privilege(current_user, 'isp.tenants', 'TRUNCATE') THEN
        RAISE EXCEPTION 'Application role has unexpected delete privileges';
    END IF;
END $$;
-- Without platform-staff context, creating an ISP is refused by RLS.
DO $$ BEGIN
    BEGIN
        INSERT INTO isp.tenants (slug, display_name) VALUES ('rls-forged-tenant', 'Forged');
        RAISE EXCEPTION 'Tenant insert without platform context was allowed';
    EXCEPTION WHEN insufficient_privilege THEN
        NULL; -- expected: new row violates row-level security policy
    END;
END $$;
SELECT set_config('app.tenant_id', 'e8c0c3b0-c789-4a44-a4d9-9fa7ae529a01', true);
DO $$ BEGIN
    IF (SELECT count(*) FROM isp.tenants) <> 1 OR
       NOT EXISTS (SELECT 1 FROM isp.tenants WHERE slug='rls-test-tenant-a') OR
       EXISTS (SELECT 1 FROM isp.tenants WHERE slug='rls-test-tenant-b') THEN
        RAISE EXCEPTION 'Tenant A isolation failed';
    END IF;
END $$;
SELECT set_config('app.tenant_id', 'e8c0c3b0-c789-4a44-a4d9-9fa7ae529a02', true);
DO $$ BEGIN
    IF (SELECT count(*) FROM isp.tenants) <> 1 OR
       NOT EXISTS (SELECT 1 FROM isp.tenants WHERE slug='rls-test-tenant-b') OR
       EXISTS (SELECT 1 FROM isp.tenants WHERE slug='rls-test-tenant-a') THEN
        RAISE EXCEPTION 'Tenant B isolation failed';
    END IF;
END $$;
-- A malformed or empty tenant id must match nothing, not raise an error.
SELECT set_config('app.tenant_id', 'not-a-uuid', true);
DO $$ BEGIN
    IF (SELECT count(*) FROM isp.tenants) <> 0 THEN
        RAISE EXCEPTION 'Malformed tenant id returned tenants';
    END IF;
END $$;
SELECT set_config('app.tenant_id', '', true);
DO $$ BEGIN
    IF (SELECT count(*) FROM isp.tenants) <> 0 THEN
        RAISE EXCEPTION 'Empty tenant id returned tenants';
    END IF;
END $$;
ROLLBACK;

-- Transaction-local tenant context must not survive COMMIT (pooled
-- connections would otherwise carry one tenant's context into the next request).
BEGIN;
SET LOCAL ROLE isp_app;
SELECT set_config('app.tenant_id', 'e8c0c3b0-c789-4a44-a4d9-9fa7ae529a01', true);
COMMIT;
DO $$ BEGIN
    IF coalesce(current_setting('app.tenant_id', true), '') <> '' THEN
        RAISE EXCEPTION 'Transaction-local tenant context leaked past COMMIT';
    END IF;
END $$;

SELECT 'PASS: initial tenant RLS smoke test' AS result;
