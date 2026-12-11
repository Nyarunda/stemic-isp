-- T1: staff customer support storage. Nullable user references deliberately
-- use MATCH SIMPLE: tenant_id is mandatory; a null user means no staff actor.
INSERT INTO isp.permissions (key, description) VALUES
    ('tickets.read', 'Read support tickets'),
    ('tickets.manage', 'Create and manage support tickets'),
    ('tickets.assign', 'Assign support tickets'),
    ('tickets.internal', 'Read and write internal notes'),
    ('tickets.settings', 'Manage support settings');
INSERT INTO isp.role_permissions (role_key, permission_key)
SELECT r, p FROM unnest(ARRAY['owner','admin','support','technician','finance','viewer']) r
CROSS JOIN unnest(ARRAY['tickets.read']) p;
INSERT INTO isp.role_permissions (role_key, permission_key)
SELECT r, p FROM unnest(ARRAY['owner','admin','support']) r
CROSS JOIN unnest(ARRAY['tickets.manage','tickets.assign','tickets.internal']) p;
INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('technician','tickets.internal'), ('owner','tickets.settings'), ('admin','tickets.settings');

CREATE TABLE isp.ticket_categories (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 80),
    active boolean NOT NULL DEFAULT true,
    default_priority text NOT NULL DEFAULT 'normal' CHECK (default_priority IN ('low','normal','high','urgent')),
    sort_order integer NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id,id),
    UNIQUE (tenant_id,name)
);
CREATE TABLE isp.ticket_counters (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants(id),
    next_number bigint NOT NULL DEFAULT 1 CHECK (next_number > 0)
);
CREATE TABLE isp.tickets (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    number bigint NOT NULL CHECK (number > 0),
    subject text NOT NULL CHECK (length(btrim(subject)) BETWEEN 1 AND 160 AND subject !~ '[[:cntrl:]]'),
    status text NOT NULL DEFAULT 'open' CHECK (status IN ('open','in_progress','pending_customer','resolved','closed')),
    priority text NOT NULL DEFAULT 'normal' CHECK (priority IN ('low','normal','high','urgent')),
    category_id uuid NOT NULL,
    source text NOT NULL DEFAULT 'staff' CHECK (source IN ('staff','portal','system')),
    customer_id uuid,
    subscription_id uuid,
    router_id uuid,
    order_id uuid,
    assignee_user_id uuid,
    requester_phone_hint text CHECK (requester_phone_hint ~ '^[0-9]{4}$'),
    created_by_user_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    first_responded_at timestamptz,
    resolved_at timestamptz,
    closed_at timestamptz,
    reopened_count integer NOT NULL DEFAULT 0 CHECK (reopened_count >= 0),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    PRIMARY KEY (tenant_id,id),
    UNIQUE (tenant_id,number),
    FOREIGN KEY (tenant_id,category_id) REFERENCES isp.ticket_categories(tenant_id,id),
    FOREIGN KEY (tenant_id,customer_id) REFERENCES isp.customers(tenant_id,id),
    FOREIGN KEY (tenant_id,subscription_id,customer_id) REFERENCES isp.subscriptions(tenant_id,id,customer_id),
    CHECK (subscription_id IS NULL OR customer_id IS NOT NULL),
    FOREIGN KEY (tenant_id,router_id) REFERENCES isp.routers(tenant_id,id),
    FOREIGN KEY (tenant_id,order_id) REFERENCES isp.hotspot_orders(tenant_id,id),
    FOREIGN KEY (tenant_id,assignee_user_id) REFERENCES isp.memberships(tenant_id,user_id),
    FOREIGN KEY (tenant_id,created_by_user_id) REFERENCES isp.memberships(tenant_id,user_id),
    CHECK ((source = 'staff') = (created_by_user_id IS NOT NULL)),
    CHECK ((status = 'closed') = (closed_at IS NOT NULL)),
    CHECK ((status IN ('resolved','closed')) = (resolved_at IS NOT NULL))
);
CREATE INDEX tickets_updated_idx ON isp.tickets(tenant_id,updated_at DESC,id DESC);
CREATE INDEX tickets_customer_idx ON isp.tickets(tenant_id,customer_id,status);
CREATE INDEX tickets_assignee_idx ON isp.tickets(tenant_id,assignee_user_id,status);
CREATE TABLE isp.ticket_messages (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    ticket_id uuid NOT NULL,
    author_kind text NOT NULL CHECK (author_kind IN ('staff','customer','system')),
    author_user_id uuid,
    visibility text NOT NULL CHECK (visibility IN ('public','internal')),
    body text NOT NULL CHECK (length(btrim(body)) BETWEEN 1 AND 4000 AND body !~ '[[:cntrl:]]'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id,id),
    FOREIGN KEY (tenant_id,ticket_id) REFERENCES isp.tickets(tenant_id,id),
    FOREIGN KEY (tenant_id,author_user_id) REFERENCES isp.memberships(tenant_id,user_id),
    CHECK ((author_kind = 'staff') = (author_user_id IS NOT NULL)),
    CHECK (visibility = 'public' OR author_kind = 'staff')
);
CREATE INDEX ticket_messages_timeline_idx ON isp.ticket_messages(tenant_id,ticket_id,created_at,id);
CREATE TABLE isp.ticket_events (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    ticket_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('created','status_changed','assigned','priority_changed','category_changed','replied','note_added','reopened','escalated','sla_breached','rated')),
    from_value text CHECK (length(from_value) <= 80),
    to_value text CHECK (length(to_value) <= 80),
    actor_user_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id,id),
    FOREIGN KEY (tenant_id,ticket_id) REFERENCES isp.tickets(tenant_id,id),
    FOREIGN KEY (tenant_id,actor_user_id) REFERENCES isp.memberships(tenant_id,user_id)
);
CREATE INDEX ticket_events_timeline_idx ON isp.ticket_events(tenant_id,ticket_id,created_at,id);

-- Staff-only RLS in T1. Portal and worker policies require explicit later migrations.
CREATE FUNCTION isp.ticket_has_permission(p_key text) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, isp AS $$
    SELECT EXISTS (
        SELECT 1 FROM isp.memberships m
        JOIN isp.role_permissions rp ON rp.role_key=m.role_key
        WHERE m.tenant_id=isp.current_tenant_id() AND m.user_id=isp.current_user_id()
          AND m.status='active' AND rp.permission_key=p_key
    )
$$;
REVOKE ALL ON FUNCTION isp.ticket_has_permission(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.ticket_has_permission(text) TO isp_app;
ALTER TABLE isp.ticket_categories ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_categories FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_categories_read ON isp.ticket_categories FOR SELECT TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read'));
CREATE POLICY ticket_categories_insert ON isp.ticket_categories FOR INSERT TO isp_app WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings'));
GRANT SELECT, INSERT ON isp.ticket_categories TO isp_app;
CREATE POLICY ticket_categories_update ON isp.ticket_categories FOR UPDATE TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')) WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings'));
ALTER TABLE isp.ticket_counters ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_counters FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_counters_read ON isp.ticket_counters FOR SELECT TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read'));
CREATE POLICY ticket_counters_insert ON isp.ticket_counters FOR INSERT TO isp_app WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.manage'));
GRANT SELECT, INSERT ON isp.ticket_counters TO isp_app;
CREATE POLICY ticket_counters_update ON isp.ticket_counters FOR UPDATE TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.manage')) WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.manage'));
ALTER TABLE isp.tickets ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.tickets FORCE ROW LEVEL SECURITY;
CREATE POLICY tickets_read ON isp.tickets FOR SELECT TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read'));
CREATE POLICY tickets_insert ON isp.tickets FOR INSERT TO isp_app WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.manage') AND source='staff' AND created_by_user_id=isp.current_user_id() AND assignee_user_id IS NULL);
GRANT SELECT, INSERT ON isp.tickets TO isp_app;
CREATE POLICY tickets_update ON isp.tickets FOR UPDATE TO isp_app USING (tenant_id=isp.current_tenant_id() AND ((isp.ticket_has_permission('tickets.manage') OR (assignee_user_id=isp.current_user_id() AND isp.ticket_has_permission('tickets.internal'))) OR isp.ticket_has_permission('tickets.assign'))) WITH CHECK (tenant_id=isp.current_tenant_id() AND ((isp.ticket_has_permission('tickets.manage') OR (assignee_user_id=isp.current_user_id() AND isp.ticket_has_permission('tickets.internal'))) OR isp.ticket_has_permission('tickets.assign')));
ALTER TABLE isp.ticket_messages ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_messages FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_messages_read ON isp.ticket_messages FOR SELECT TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read') AND (visibility='public' OR isp.ticket_has_permission('tickets.internal')));
CREATE POLICY ticket_messages_insert ON isp.ticket_messages FOR INSERT TO isp_app WITH CHECK (tenant_id=isp.current_tenant_id() AND (isp.ticket_has_permission('tickets.manage') OR (isp.ticket_has_permission('tickets.internal') AND EXISTS (SELECT 1 FROM isp.tickets t WHERE t.tenant_id=ticket_messages.tenant_id AND t.id=ticket_messages.ticket_id AND t.assignee_user_id=isp.current_user_id()))) AND author_kind='staff' AND author_user_id=isp.current_user_id() AND (visibility='public' OR isp.ticket_has_permission('tickets.internal')));
GRANT SELECT, INSERT ON isp.ticket_messages TO isp_app;
ALTER TABLE isp.ticket_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_events FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_events_read ON isp.ticket_events FOR SELECT TO isp_app USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read') AND (kind<>'note_added' OR isp.ticket_has_permission('tickets.internal')));
CREATE POLICY ticket_events_insert ON isp.ticket_events FOR INSERT TO isp_app WITH CHECK (tenant_id=isp.current_tenant_id() AND actor_user_id=isp.current_user_id() AND ((kind='assigned' AND isp.ticket_has_permission('tickets.assign')) OR (kind='note_added' AND isp.ticket_has_permission('tickets.internal') AND (isp.ticket_has_permission('tickets.manage') OR (isp.ticket_has_permission('tickets.internal') AND EXISTS (SELECT 1 FROM isp.tickets t WHERE t.tenant_id=ticket_events.tenant_id AND t.id=ticket_events.ticket_id AND t.assignee_user_id=isp.current_user_id())))) OR (kind IN ('created','priority_changed','category_changed') AND isp.ticket_has_permission('tickets.manage')) OR (kind IN ('status_changed','reopened','replied') AND (isp.ticket_has_permission('tickets.manage') OR (isp.ticket_has_permission('tickets.internal') AND EXISTS (SELECT 1 FROM isp.tickets t WHERE t.tenant_id=ticket_events.tenant_id AND t.id=ticket_events.ticket_id AND t.assignee_user_id=isp.current_user_id()))))));
GRANT SELECT, INSERT ON isp.ticket_events TO isp_app;
GRANT UPDATE (name,active,default_priority,sort_order) ON isp.ticket_categories TO isp_app;
GRANT UPDATE (next_number) ON isp.ticket_counters TO isp_app;
GRANT UPDATE (status,priority,category_id,assignee_user_id,updated_at,first_responded_at,resolved_at,closed_at,reopened_count,revision) ON isp.tickets TO isp_app;

CREATE FUNCTION isp.guard_ticket_status() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.status<>'open' THEN
            RAISE EXCEPTION 'invalid initial ticket status' USING ERRCODE='23514';
        END IF;
        RETURN NEW;
    END IF;
    -- Staff authorization is separate from the state machine. Future portal
    -- and worker paths must introduce their own explicit policies and guards.
    IF NEW.assignee_user_id IS DISTINCT FROM OLD.assignee_user_id THEN
        IF NOT isp.ticket_has_permission('tickets.assign') THEN
            RAISE EXCEPTION 'assignment not allowed' USING ERRCODE='42501';
        END IF;
        IF NEW.assignee_user_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM isp.memberships m
            JOIN isp.users u ON u.id=m.user_id
            JOIN isp.role_permissions rp ON rp.role_key=m.role_key
            WHERE m.tenant_id=NEW.tenant_id AND m.user_id=NEW.assignee_user_id
              AND m.status='active' AND u.status='active' AND rp.permission_key='tickets.read'
        ) THEN
            RAISE EXCEPTION 'assignee not available' USING ERRCODE='23514';
        END IF;
    END IF;
    IF NOT isp.ticket_has_permission('tickets.manage') THEN
        IF OLD.assignee_user_id IS DISTINCT FROM isp.current_user_id()
           OR NOT isp.ticket_has_permission('tickets.internal')
           OR NEW.priority IS DISTINCT FROM OLD.priority
           OR NEW.category_id IS DISTINCT FROM OLD.category_id
           OR NEW.assignee_user_id IS DISTINCT FROM OLD.assignee_user_id
           OR NEW.reopened_count IS DISTINCT FROM OLD.reopened_count
           OR NEW.resolved_at IS DISTINCT FROM OLD.resolved_at
           OR NEW.closed_at IS DISTINCT FROM OLD.closed_at THEN
            RAISE EXCEPTION 'ticket change not allowed' USING ERRCODE='42501';
        END IF;
    END IF;
    IF NEW.status=OLD.status THEN RETURN NEW; END IF;
    IF NOT (
        (OLD.status='open' AND NEW.status IN ('in_progress','pending_customer','resolved'))
        OR (OLD.status='in_progress' AND NEW.status IN ('pending_customer','resolved','open'))
        OR (OLD.status='pending_customer' AND NEW.status IN ('in_progress','resolved'))
        OR (OLD.status='resolved' AND NEW.status IN ('closed','open'))
        OR (OLD.status='closed' AND NEW.status='open'
            AND OLD.closed_at >= now()-interval '30 days'
            AND isp.ticket_has_permission('tickets.manage'))
    ) THEN
        RAISE EXCEPTION 'invalid ticket status transition' USING ERRCODE='23514';
    END IF;
    IF NEW.status='open' AND OLD.status IN ('resolved','closed') THEN
        NEW.reopened_count=OLD.reopened_count+1;
        NEW.resolved_at=NULL;
        NEW.closed_at=NULL;
    ELSIF NEW.status='resolved' THEN
        NEW.resolved_at=now();
    ELSIF NEW.status='closed' THEN
        NEW.closed_at=now();
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_ticket_status() FROM PUBLIC;
CREATE TRIGGER ticket_status_guard BEFORE INSERT OR UPDATE ON isp.tickets
    FOR EACH ROW EXECUTE FUNCTION isp.guard_ticket_status();
CREATE TRIGGER ticket_messages_immutable BEFORE UPDATE OR DELETE ON isp.ticket_messages
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER ticket_events_immutable BEFORE UPDATE OR DELETE ON isp.ticket_events
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
-- Only this fixed initializer may insert defaults for a staff reader.
-- FORCE RLS also applies to the function owner, so its policy is explicit.
CREATE POLICY ticket_categories_seed ON isp.ticket_categories FOR INSERT TO isp_migrator
    WITH CHECK (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read'));
CREATE POLICY ticket_categories_seed_read ON isp.ticket_categories FOR SELECT TO isp_migrator
    USING (tenant_id=isp.current_tenant_id() AND isp.ticket_has_permission('tickets.read'));
CREATE FUNCTION isp.seed_ticket_categories() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.ticket_has_permission('tickets.read') THEN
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
REVOKE ALL ON FUNCTION isp.seed_ticket_categories() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.seed_ticket_categories() TO isp_app;

-- Allocate within the same transaction as the ticket insert. Rollback
-- restores the counter, and UPDATE locks the tenant's single counter row.
CREATE FUNCTION isp.next_ticket_number() RETURNS bigint
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE allocated bigint;
BEGIN
    INSERT INTO isp.ticket_counters(tenant_id) VALUES (isp.current_tenant_id())
    ON CONFLICT (tenant_id) DO NOTHING;
    UPDATE isp.ticket_counters SET next_number=next_number+1
    WHERE tenant_id=isp.current_tenant_id()
    RETURNING next_number-1 INTO STRICT allocated;
    RETURN allocated;
END $$;
REVOKE ALL ON FUNCTION isp.next_ticket_number() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.next_ticket_number() TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (40);
