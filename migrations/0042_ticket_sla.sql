-- T4: support SLA targets, a due-time clock on every ticket, and one-time
-- escalation. Targets are per ISP and priority; an ISP with no row uses the
-- built-in defaults. The clock lives in a trigger so every path that creates or
-- changes a ticket (staff, portal) keeps it right.

------------------------------------------------------------------------------
-- Targets and the escalation contact
------------------------------------------------------------------------------
CREATE TABLE isp.ticket_sla_policies (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    priority text NOT NULL CHECK (priority IN ('low', 'normal', 'high', 'urgent')),
    first_response_minutes integer NOT NULL CHECK (first_response_minutes BETWEEN 5 AND 129600),
    resolution_minutes integer NOT NULL CHECK (resolution_minutes BETWEEN 5 AND 129600),
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, priority),
    CHECK (resolution_minutes >= first_response_minutes)
);
ALTER TABLE isp.ticket_sla_policies ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_sla_policies FORCE ROW LEVEL SECURITY;
-- Staff read, the portal reads (its tickets get due times too), the worker
-- reads every ISP, the migrator reads for the backfill below.
CREATE POLICY ticket_sla_policies_read ON isp.ticket_sla_policies FOR SELECT TO isp_app
    USING (isp.is_system_worker()
           OR (tenant_id = isp.current_tenant_id()
               AND (isp.is_ticket_portal() OR isp.ticket_has_permission('tickets.read'))));
CREATE POLICY ticket_sla_policies_insert ON isp.ticket_sla_policies FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')
                AND updated_by = isp.current_user_id());
CREATE POLICY ticket_sla_policies_update ON isp.ticket_sla_policies FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings'))
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')
                AND updated_by = isp.current_user_id());
CREATE POLICY ticket_sla_policies_migrator ON isp.ticket_sla_policies FOR SELECT TO isp_migrator USING (true);
GRANT SELECT, INSERT ON isp.ticket_sla_policies TO isp_app;
GRANT UPDATE (first_response_minutes, resolution_minutes, updated_by, updated_at)
    ON isp.ticket_sla_policies TO isp_app;

CREATE TABLE isp.ticket_sla_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    escalation_phone text CHECK (escalation_phone IS NULL OR escalation_phone ~ '^\+254[17][0-9]{8}$'),
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.ticket_sla_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_sla_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_sla_settings_read ON isp.ticket_sla_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id()
           AND (isp.is_system_worker() OR isp.ticket_has_permission('tickets.settings')));
CREATE POLICY ticket_sla_settings_insert ON isp.ticket_sla_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')
                AND updated_by = isp.current_user_id());
CREATE POLICY ticket_sla_settings_update ON isp.ticket_sla_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings'))
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')
                AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.ticket_sla_settings TO isp_app;
GRANT UPDATE (escalation_phone, updated_by, updated_at) ON isp.ticket_sla_settings TO isp_app;

-- The built-in defaults, overridden per ISP and priority.
CREATE FUNCTION isp.sla_minutes(p_tenant uuid, p_priority text,
                                OUT first_min integer, OUT res_min integer)
LANGUAGE sql STABLE SET search_path = pg_catalog, isp AS $$
    SELECT coalesce(p.first_response_minutes, d.f), coalesce(p.resolution_minutes, d.r)
      FROM (VALUES (
              CASE p_priority WHEN 'urgent' THEN 30 WHEN 'high' THEN 60 WHEN 'normal' THEN 240 ELSE 480 END,
              CASE p_priority WHEN 'urgent' THEN 240 WHEN 'high' THEN 480 WHEN 'normal' THEN 1440 ELSE 4320 END
           )) d(f, r)
      LEFT JOIN isp.ticket_sla_policies p ON p.tenant_id = p_tenant AND p.priority = p_priority
$$;
REVOKE ALL ON FUNCTION isp.sla_minutes(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.sla_minutes(uuid, text) TO isp_app;

------------------------------------------------------------------------------
-- The clock, on the ticket
------------------------------------------------------------------------------
ALTER TABLE isp.tickets
    ADD COLUMN first_response_due_at timestamptz,
    ADD COLUMN resolution_due_at timestamptz,
    ADD COLUMN sla_paused_at timestamptz,
    ADD COLUMN sla_paused_seconds bigint NOT NULL DEFAULT 0 CHECK (sla_paused_seconds >= 0),
    ADD COLUMN escalation_level smallint NOT NULL DEFAULT 0 CHECK (escalation_level BETWEEN 0 AND 2),
    ADD COLUMN escalated_at timestamptz;
CREATE INDEX tickets_resolution_due_idx ON isp.tickets (resolution_due_at)
    WHERE status IN ('open', 'in_progress');
CREATE INDEX tickets_first_response_due_idx ON isp.tickets (first_response_due_at)
    WHERE status IN ('open', 'in_progress') AND first_responded_at IS NULL;
-- Only the escalation job writes these two; the guard below enforces it.
GRANT UPDATE (escalation_level, escalated_at) ON isp.tickets TO isp_app;

CREATE FUNCTION isp.ticket_sla_clock() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    o record;
    n record;
    shift interval;
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT * INTO n FROM isp.sla_minutes(NEW.tenant_id, NEW.priority);
        NEW.first_response_due_at := NEW.created_at + make_interval(mins => n.first_min);
        NEW.resolution_due_at := NEW.created_at + make_interval(mins => n.res_min);
        NEW.sla_paused_at := NULL;
        NEW.sla_paused_seconds := 0;
        NEW.escalation_level := 0;
        NEW.escalated_at := NULL;
        RETURN NEW;
    END IF;
    IF NEW.status IS NOT DISTINCT FROM OLD.status AND NEW.priority IS NOT DISTINCT FROM OLD.priority THEN
        RETURN NEW;
    END IF;
    -- A new priority moves both due times by the difference between the targets.
    IF NEW.priority IS DISTINCT FROM OLD.priority THEN
        SELECT * INTO o FROM isp.sla_minutes(NEW.tenant_id, OLD.priority);
        SELECT * INTO n FROM isp.sla_minutes(NEW.tenant_id, NEW.priority);
        NEW.first_response_due_at := NEW.first_response_due_at + make_interval(mins => n.first_min - o.first_min);
        NEW.resolution_due_at := NEW.resolution_due_at + make_interval(mins => n.res_min - o.res_min);
    END IF;
    IF NEW.status IS DISTINCT FROM OLD.status THEN
        IF NEW.status = 'pending_customer' THEN
            NEW.sla_paused_at := now();
        ELSIF OLD.status = 'pending_customer' THEN
            -- Waiting for the customer does not count against the ISP.
            shift := now() - coalesce(OLD.sla_paused_at, now());
            NEW.first_response_due_at := NEW.first_response_due_at + shift;
            NEW.resolution_due_at := NEW.resolution_due_at + shift;
            NEW.sla_paused_seconds := OLD.sla_paused_seconds + floor(extract(epoch FROM shift))::bigint;
            NEW.sla_paused_at := NULL;
            IF NEW.resolution_due_at > now()
               AND (NEW.first_responded_at IS NOT NULL OR NEW.first_response_due_at > now()) THEN
                NEW.escalation_level := 0;
                NEW.escalated_at := NULL;
            END IF;
        END IF;
        IF NEW.status = 'open' AND OLD.status IN ('resolved', 'closed') THEN
            -- A reopened ticket gets a fresh resolution target.
            SELECT * INTO n FROM isp.sla_minutes(NEW.tenant_id, NEW.priority);
            NEW.resolution_due_at := now() + make_interval(mins => n.res_min);
            NEW.sla_paused_at := NULL;
            NEW.escalation_level := 0;
            NEW.escalated_at := NULL;
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.ticket_sla_clock() FROM PUBLIC;
-- Triggers run in name order: after ticket_status_guard has settled the status.
CREATE TRIGGER ticket_zsla_clock BEFORE INSERT OR UPDATE ON isp.tickets
    FOR EACH ROW EXECUTE FUNCTION isp.ticket_sla_clock();

------------------------------------------------------------------------------
-- The escalation job's narrow reach (internal worker, never request input)
------------------------------------------------------------------------------
CREATE POLICY tickets_sla_worker_read ON isp.tickets FOR SELECT TO isp_app
    USING (isp.is_system_worker());
CREATE POLICY tickets_sla_worker_update ON isp.tickets FOR UPDATE TO isp_app
    USING (isp.is_system_worker() AND tenant_id = isp.current_tenant_id())
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_events_sla_worker_insert ON isp.ticket_events FOR INSERT TO isp_app
    WITH CHECK (isp.is_system_worker() AND tenant_id = isp.current_tenant_id()
                AND actor_user_id IS NULL AND kind IN ('sla_breached', 'escalated'));

ALTER TABLE isp.sms_notices DROP CONSTRAINT sms_notices_kind_check;
ALTER TABLE isp.sms_notices ADD CONSTRAINT sms_notices_kind_check CHECK (kind IN (
    'payment_receipt', 'hotspot_pass', 'test',
    'invoice_due', 'invoice_overdue', 'subscription_expiry', 'mpesa_alert',
    'ticket_escalation'));

-- The status guard, as in 0041, plus: the worker may change only the two
-- escalation columns, and nobody else may change them.
CREATE OR REPLACE FUNCTION isp.guard_ticket_status() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.status<>'open' THEN
            RAISE EXCEPTION 'invalid initial ticket status' USING ERRCODE='23514';
        END IF;
        RETURN NEW;
    END IF;
    IF isp.is_system_worker() AND NOT isp.is_ticket_portal() THEN
        IF (to_jsonb(NEW) - 'escalation_level' - 'escalated_at')
           IS DISTINCT FROM (to_jsonb(OLD) - 'escalation_level' - 'escalated_at') THEN
            RAISE EXCEPTION 'ticket change not allowed' USING ERRCODE='42501';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.escalation_level IS DISTINCT FROM OLD.escalation_level
       OR NEW.escalated_at IS DISTINCT FROM OLD.escalated_at THEN
        RAISE EXCEPTION 'ticket change not allowed' USING ERRCODE='42501';
    END IF;
    IF isp.is_ticket_portal() THEN
        IF OLD.status = 'closed' THEN
            RAISE EXCEPTION 'closed tickets cannot be changed by the portal' USING ERRCODE='23514';
        END IF;
        IF NEW.tenant_id IS DISTINCT FROM OLD.tenant_id OR NEW.id IS DISTINCT FROM OLD.id
           OR NEW.number IS DISTINCT FROM OLD.number OR NEW.subject IS DISTINCT FROM OLD.subject
           OR NEW.priority IS DISTINCT FROM OLD.priority OR NEW.category_id IS DISTINCT FROM OLD.category_id
           OR NEW.source IS DISTINCT FROM OLD.source OR NEW.customer_id IS DISTINCT FROM OLD.customer_id
           OR NEW.subscription_id IS DISTINCT FROM OLD.subscription_id OR NEW.router_id IS DISTINCT FROM OLD.router_id
           OR NEW.order_id IS DISTINCT FROM OLD.order_id OR NEW.assignee_user_id IS DISTINCT FROM OLD.assignee_user_id
           OR NEW.requester_phone_hint IS DISTINCT FROM OLD.requester_phone_hint
           OR NEW.created_by_user_id IS DISTINCT FROM OLD.created_by_user_id
           OR NEW.created_at IS DISTINCT FROM OLD.created_at
           OR NEW.first_responded_at IS DISTINCT FROM OLD.first_responded_at
           OR NEW.closed_at IS DISTINCT FROM OLD.closed_at THEN
            RAISE EXCEPTION 'ticket change not allowed' USING ERRCODE='42501';
        END IF;
        IF NEW.status = OLD.status THEN
            IF NEW.resolved_at IS DISTINCT FROM OLD.resolved_at
               OR NEW.reopened_count IS DISTINCT FROM OLD.reopened_count THEN
                RAISE EXCEPTION 'ticket change not allowed' USING ERRCODE='42501';
            END IF;
            RETURN NEW;
        END IF;
        IF OLD.status = 'resolved' AND NEW.status = 'open' THEN
            NEW.reopened_count = OLD.reopened_count + 1;
            NEW.resolved_at = NULL;
            RETURN NEW;
        END IF;
        IF OLD.status = 'pending_customer' AND NEW.status = 'in_progress' THEN
            IF NEW.resolved_at IS DISTINCT FROM OLD.resolved_at
               OR NEW.reopened_count IS DISTINCT FROM OLD.reopened_count THEN
                RAISE EXCEPTION 'ticket change not allowed' USING ERRCODE='42501';
            END IF;
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'invalid ticket status transition' USING ERRCODE='23514';
    END IF;
    -- Staff authorization is separate from the state machine.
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

------------------------------------------------------------------------------
-- Existing tickets get due times from their creation, with the defaults
------------------------------------------------------------------------------
CREATE POLICY tickets_sla_backfill ON isp.tickets FOR ALL TO isp_migrator USING (true) WITH CHECK (true);
ALTER TABLE isp.tickets DISABLE TRIGGER ticket_status_guard;
UPDATE isp.tickets t SET
    first_response_due_at = t.created_at
        + make_interval(mins => (SELECT first_min FROM isp.sla_minutes(t.tenant_id, t.priority))),
    resolution_due_at = t.created_at
        + make_interval(mins => (SELECT res_min FROM isp.sla_minutes(t.tenant_id, t.priority))),
    sla_paused_at = CASE WHEN t.status = 'pending_customer' THEN t.updated_at END;
ALTER TABLE isp.tickets ENABLE TRIGGER ticket_status_guard;
DROP POLICY tickets_sla_backfill ON isp.tickets;
ALTER TABLE isp.tickets ALTER COLUMN first_response_due_at SET NOT NULL;
ALTER TABLE isp.tickets ALTER COLUMN resolution_due_at SET NOT NULL;

INSERT INTO isp.schema_version(version) VALUES (42);
