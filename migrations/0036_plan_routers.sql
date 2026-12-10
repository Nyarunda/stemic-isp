-- Item 7: which routers a plan is offered at. An administrative record only:
-- nothing here provisions, configures or contacts a router. A plan with no rows
-- is "not assigned", never "all routers". Rows are immutable; changing the set
-- deletes and inserts in one transaction. A link to a retired plan or router is
-- kept as history, and a new one is refused.

CREATE TABLE isp.plan_routers (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    plan_id uuid NOT NULL,
    router_id uuid NOT NULL,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, plan_id, router_id),
    FOREIGN KEY (tenant_id, plan_id) REFERENCES isp.service_plans (tenant_id, id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id)
);
CREATE INDEX plan_routers_router_idx ON isp.plan_routers (tenant_id, router_id);
ALTER TABLE isp.plan_routers ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.plan_routers FORCE ROW LEVEL SECURITY;
CREATE POLICY plan_routers_select ON isp.plan_routers FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY plan_routers_insert ON isp.plan_routers FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
CREATE POLICY plan_routers_delete ON isp.plan_routers FOR DELETE TO isp_app
    USING (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, DELETE ON isp.plan_routers TO isp_app;

-- A new link needs a live plan and a live router. Both rows are locked while the
-- link is inserted, so a concurrent retirement either waits for this insert or
-- is seen by it; it can never slip between the check and the commit.
CREATE FUNCTION isp.guard_plan_router() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_plan_retired timestamptz;
    v_router_retired timestamptz;
BEGIN
    SELECT retired_at INTO v_plan_retired FROM isp.service_plans
     WHERE tenant_id = NEW.tenant_id AND id = NEW.plan_id FOR SHARE;
    SELECT retired_at INTO v_router_retired FROM isp.routers
     WHERE tenant_id = NEW.tenant_id AND id = NEW.router_id FOR SHARE;
    IF v_plan_retired IS NOT NULL OR v_router_retired IS NOT NULL THEN
        RAISE EXCEPTION 'a retired plan or router cannot be linked' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_plan_router() FROM PUBLIC;
CREATE TRIGGER plan_routers_guard BEFORE INSERT ON isp.plan_routers
    FOR EACH ROW EXECUTE FUNCTION isp.guard_plan_router();

-- Rows are never edited.
CREATE FUNCTION isp.plan_routers_immutable() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    RAISE EXCEPTION 'plan router links are not edited' USING ERRCODE = '23514';
END $$;
REVOKE ALL ON FUNCTION isp.plan_routers_immutable() FROM PUBLIC;
CREATE TRIGGER plan_routers_no_update BEFORE UPDATE ON isp.plan_routers
    FOR EACH ROW EXECUTE FUNCTION isp.plan_routers_immutable();

INSERT INTO isp.schema_version (version) VALUES (36);
