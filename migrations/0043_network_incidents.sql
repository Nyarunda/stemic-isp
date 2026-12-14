-- T5: network incidents derived from router health data already in the
-- database. Read-only: nothing here talks to a router. An internal worker reads
-- the latest observation of each router, counts each new observation once, and
-- opens or resolves incidents; staff acknowledge them and open tickets.

------------------------------------------------------------------------------
-- ISP switch for automatic incident tickets (default on)
------------------------------------------------------------------------------
ALTER TABLE isp.ticket_sla_settings ADD COLUMN incident_tickets boolean NOT NULL DEFAULT true;
GRANT UPDATE (incident_tickets) ON isp.ticket_sla_settings TO isp_app;

------------------------------------------------------------------------------
-- Incidents and the per-router counter
------------------------------------------------------------------------------
CREATE TABLE isp.network_incidents (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    router_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('unreachable', 'degraded', 'overloaded')),
    state text NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'resolved')),
    opened_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    resolved_at timestamptz,
    observations integer NOT NULL DEFAULT 0 CHECK (observations >= 0),
    acknowledged_by uuid,
    acknowledged_at timestamptz,
    ticket_id uuid,
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id),
    FOREIGN KEY (tenant_id, ticket_id) REFERENCES isp.tickets (tenant_id, id),
    FOREIGN KEY (tenant_id, acknowledged_by) REFERENCES isp.memberships (tenant_id, user_id),
    CHECK ((state = 'resolved') = (resolved_at IS NOT NULL)),
    CHECK ((acknowledged_by IS NULL) = (acknowledged_at IS NULL))
);
-- One open incident per router and kind.
CREATE UNIQUE INDEX network_incidents_one_open ON isp.network_incidents (tenant_id, router_id, kind)
    WHERE state = 'open';
CREATE INDEX network_incidents_recent ON isp.network_incidents (tenant_id, opened_at DESC, id DESC);

CREATE TABLE isp.network_incident_tracker (
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    last_observation_id uuid,
    bad_kind text CHECK (bad_kind IN ('unreachable', 'degraded', 'overloaded')),
    bad_count integer NOT NULL DEFAULT 0 CHECK (bad_count >= 0),
    first_bad_at timestamptz,
    good_count integer NOT NULL DEFAULT 0 CHECK (good_count >= 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, router_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id)
);

ALTER TABLE isp.network_incidents ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.network_incidents FORCE ROW LEVEL SECURITY;
CREATE POLICY network_incidents_select ON isp.network_incidents FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id()
           AND (isp.is_system_worker() OR isp.ticket_has_permission('routers.read')));
CREATE POLICY network_incidents_insert ON isp.network_incidents FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY network_incidents_update ON isp.network_incidents FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id()
           AND (isp.is_system_worker() OR isp.ticket_has_permission('routers.manage')))
    WITH CHECK (tenant_id = isp.current_tenant_id()
           AND (isp.is_system_worker() OR isp.ticket_has_permission('routers.manage')));
GRANT SELECT, INSERT ON isp.network_incidents TO isp_app;
GRANT UPDATE (state, last_seen_at, resolved_at, observations, acknowledged_by, acknowledged_at, ticket_id)
    ON isp.network_incidents TO isp_app;

ALTER TABLE isp.network_incident_tracker ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.network_incident_tracker FORCE ROW LEVEL SECURITY;
CREATE POLICY network_incident_tracker_select ON isp.network_incident_tracker FOR SELECT TO isp_app
    USING (isp.is_system_worker());
CREATE POLICY network_incident_tracker_insert ON isp.network_incident_tracker FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY network_incident_tracker_update ON isp.network_incident_tracker FOR UPDATE TO isp_app
    USING (isp.is_system_worker() AND tenant_id = isp.current_tenant_id())
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.network_incident_tracker TO isp_app;
GRANT UPDATE (last_observation_id, bad_kind, bad_count, first_bad_at, good_count, updated_at)
    ON isp.network_incident_tracker TO isp_app;

-- Staff may only acknowledge and link a ticket; the worker owns the rest.
CREATE FUNCTION isp.guard_network_incident() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NEW.tenant_id IS DISTINCT FROM OLD.tenant_id OR NEW.id IS DISTINCT FROM OLD.id
       OR NEW.router_id IS DISTINCT FROM OLD.router_id OR NEW.kind IS DISTINCT FROM OLD.kind
       OR NEW.opened_at IS DISTINCT FROM OLD.opened_at
       OR (OLD.state = 'resolved' AND NEW.state IS DISTINCT FROM OLD.state) THEN
        RAISE EXCEPTION 'incident change not allowed' USING ERRCODE = '42501';
    END IF;
    IF NOT isp.is_system_worker() THEN
        IF NEW.state IS DISTINCT FROM OLD.state OR NEW.last_seen_at IS DISTINCT FROM OLD.last_seen_at
           OR NEW.resolved_at IS DISTINCT FROM OLD.resolved_at
           OR NEW.observations IS DISTINCT FROM OLD.observations
           OR (OLD.acknowledged_at IS NOT NULL
               AND (NEW.acknowledged_at IS DISTINCT FROM OLD.acknowledged_at
                    OR NEW.acknowledged_by IS DISTINCT FROM OLD.acknowledged_by))
           OR (OLD.ticket_id IS NOT NULL AND NEW.ticket_id IS DISTINCT FROM OLD.ticket_id)
           OR (NEW.acknowledged_by IS NOT NULL AND NEW.acknowledged_by IS DISTINCT FROM isp.current_user_id()
               AND NEW.acknowledged_by IS DISTINCT FROM OLD.acknowledged_by) THEN
            RAISE EXCEPTION 'incident change not allowed' USING ERRCODE = '42501';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_network_incident() FROM PUBLIC;
CREATE TRIGGER network_incident_guard BEFORE UPDATE ON isp.network_incidents
    FOR EACH ROW EXECUTE FUNCTION isp.guard_network_incident();

------------------------------------------------------------------------------
-- The worker's narrow reach (internal, never built from request input)
------------------------------------------------------------------------------
-- Read the inventory and the latest observation of every ISP's routers.
CREATE POLICY routers_incident_worker_read ON isp.routers FOR SELECT TO isp_app
    USING (isp.is_system_worker());
CREATE POLICY router_observations_incident_worker_read ON isp.router_observations FOR SELECT TO isp_app
    USING (isp.is_system_worker());

-- Open the automatic ticket: system source, no customer, never assigned.
CREATE POLICY tickets_incident_worker_insert ON isp.tickets FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id()
                AND source = 'system' AND created_by_user_id IS NULL AND assignee_user_id IS NULL
                AND customer_id IS NULL AND subscription_id IS NULL AND order_id IS NULL
                AND status = 'open');
CREATE POLICY ticket_counters_worker_read ON isp.ticket_counters FOR SELECT TO isp_app
    USING (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_counters_worker_insert ON isp.ticket_counters FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_counters_worker_update ON isp.ticket_counters FOR UPDATE TO isp_app
    USING (isp.is_system_worker() AND tenant_id = isp.current_tenant_id())
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_categories_worker_read ON isp.ticket_categories FOR SELECT TO isp_app
    USING (isp.is_system_worker() AND tenant_id = isp.current_tenant_id() AND active);
CREATE POLICY ticket_messages_worker_insert ON isp.ticket_messages FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id()
                AND author_kind = 'system' AND author_user_id IS NULL AND visibility = 'public'
                AND EXISTS (SELECT 1 FROM isp.tickets t
                            WHERE t.tenant_id = ticket_messages.tenant_id AND t.id = ticket_messages.ticket_id
                              AND t.source = 'system' AND t.status <> 'closed'));
DROP POLICY ticket_events_sla_worker_insert ON isp.ticket_events;
CREATE POLICY ticket_events_sla_worker_insert ON isp.ticket_events FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id()
                AND actor_user_id IS NULL AND kind IN ('sla_breached', 'escalated', 'created'));

-- Default categories may also be set up by the worker (same fixed list).
CREATE POLICY ticket_categories_seed_worker ON isp.ticket_categories FOR INSERT TO isp_migrator
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_categories_seed_worker_read ON isp.ticket_categories FOR SELECT TO isp_migrator
    USING (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE OR REPLACE FUNCTION isp.seed_ticket_categories() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT (isp.ticket_has_permission('tickets.read') OR isp.is_system_worker()) THEN
        RAISE EXCEPTION 'ticket access not allowed' USING ERRCODE='42501';
    END IF;
    INSERT INTO isp.ticket_categories(tenant_id,name,sort_order)
    SELECT isp.current_tenant_id(), v.name, v.position
    FROM (VALUES ('Billing',1),('Connection',2),('Speed',3),('Hotspot',4),('Installation',5),('Other',6)) v(name,position)
    WHERE NOT EXISTS (
        SELECT 1 FROM isp.ticket_categories WHERE tenant_id=isp.current_tenant_id()
    )
    ON CONFLICT (tenant_id,name) DO NOTHING;
END $$;

-- The ticket status guard lets the worker insert (the INSERT branch already
-- allows any open ticket) and the SLA clock needs no change for system tickets.

INSERT INTO isp.schema_version(version) VALUES (43);
