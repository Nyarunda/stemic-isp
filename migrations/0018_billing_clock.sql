-- Phase 6B-2e: the renewal clock needs to list the ISPs that have active
-- subscriptions. The system worker cannot read isp.tenants under RLS, so this
-- one narrow definer function does it. It returns tenant ids only, requires the
-- system-worker scope, and all real work then runs per ISP under normal RLS.

CREATE POLICY subscriptions_clock_read ON isp.subscriptions
    FOR SELECT TO isp_migrator USING (true);

CREATE FUNCTION isp.billing_clock_tenants(p_after uuid, p_limit integer)
RETURNS TABLE (tenant_id uuid)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.is_system_worker() THEN
        RAISE EXCEPTION 'system worker only' USING ERRCODE = '42501';
    END IF;
    IF p_limit IS NULL OR p_limit < 1 OR p_limit > 500 THEN
        RAISE EXCEPTION 'invalid limit' USING ERRCODE = '22023';
    END IF;
    RETURN QUERY
    SELECT t.id FROM isp.tenants t
     WHERE t.status = 'active'
       AND (p_after IS NULL OR t.id > p_after)
       AND EXISTS (SELECT 1 FROM isp.subscriptions s
                    WHERE s.tenant_id = t.id AND s.status = 'active')
     ORDER BY t.id LIMIT p_limit;
END $$;
REVOKE ALL ON FUNCTION isp.billing_clock_tenants(uuid, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.billing_clock_tenants(uuid, integer) TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (18);
