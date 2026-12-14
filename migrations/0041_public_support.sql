-- T3a: public customer support. A customer proves control of a mobile number
-- by SMS code, then opens and follows tickets without an account.
--
-- Every public statement runs with the transaction setting app.ticket_portal
-- ('on') plus the ISP's tenant id, and never with a user. All policies below
-- require both. Staff sessions never carry the portal setting, so staff
-- cannot read codes, grants or token hashes, and the portal cannot read
-- internal notes or change anything except what its guard allows.

CREATE FUNCTION isp.is_ticket_portal() RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT coalesce(pg_catalog.current_setting('app.ticket_portal', true), '') = 'on'
$$;
REVOKE ALL ON FUNCTION isp.is_ticket_portal() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.is_ticket_portal() TO isp_app;

-- ----- per-ISP switch and SMS allowance (staff with tickets.settings) -----
CREATE TABLE isp.ticket_portal_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants(id),
    public_enabled boolean NOT NULL DEFAULT false,
    sms_daily_budget integer NOT NULL DEFAULT 0 CHECK (sms_daily_budget BETWEEN 0 AND 100),
    updated_by uuid REFERENCES isp.users(id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.ticket_portal_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_portal_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_portal_settings_read ON isp.ticket_portal_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id()
           AND (isp.is_ticket_portal() OR isp.ticket_has_permission('tickets.settings')));
CREATE POLICY ticket_portal_settings_insert ON isp.ticket_portal_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')
                AND updated_by = isp.current_user_id());
CREATE POLICY ticket_portal_settings_update ON isp.ticket_portal_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings'))
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.settings')
                AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.ticket_portal_settings TO isp_app;
GRANT UPDATE (public_enabled, sms_daily_budget, updated_by, updated_at) ON isp.ticket_portal_settings TO isp_app;
-- The definer function below reads the table as its owner.
CREATE POLICY ticket_portal_settings_resolver ON isp.ticket_portal_settings FOR SELECT TO isp_migrator USING (true);

-- The one way a public request finds its ISP: by slug, active and opted in.
CREATE FUNCTION isp.support_tenant(p_slug text) RETURNS uuid
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE v_id uuid;
BEGIN
    IF NOT isp.is_ticket_portal() THEN
        RAISE EXCEPTION 'ticket portal only' USING ERRCODE = '42501';
    END IF;
    SELECT t.id INTO v_id FROM isp.tenants t
      JOIN isp.ticket_portal_settings s ON s.tenant_id = t.id
     WHERE t.slug = p_slug AND t.status = 'active' AND s.public_enabled;
    RETURN v_id;
END $$;
REVOKE ALL ON FUNCTION isp.support_tenant(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.support_tenant(text) TO isp_app;

-- What the public page shows about the ISP: name and the care details it
-- already published for its hotspot page. Definer, so the portal needs no
-- read access to the ISP's own tables.
CREATE FUNCTION isp.support_page() RETURNS jsonb
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE v jsonb;
BEGIN
    IF NOT isp.is_ticket_portal() OR isp.current_tenant_id() IS NULL THEN
        RAISE EXCEPTION 'ticket portal only' USING ERRCODE = '42501';
    END IF;
    SELECT jsonb_build_object(
               'display_name', coalesce(p.display_name, t.display_name),
               'care_phone', coalesce(p.care_phone, ''),
               'notice', coalesce(p.notice, ''))
      INTO v
      FROM isp.tenants t
      JOIN isp.ticket_portal_settings s ON s.tenant_id = t.id
      LEFT JOIN isp.portal_settings p ON p.tenant_id = t.id
     WHERE t.id = isp.current_tenant_id() AND t.status = 'active' AND s.public_enabled;
    RETURN v;
END $$;
REVOKE ALL ON FUNCTION isp.support_page() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.support_page() TO isp_app;

-- ----- portal-only security records -----
CREATE TABLE isp.public_otp_challenges (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    phone_hmac bytea NOT NULL CHECK (octet_length(phone_hmac) = 32),
    code_hash bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    -- The number, sealed, so a confirmed code can carry it to the grant.
    phone_cipher bytea NOT NULL,
    dek_version integer NOT NULL,
    attempts smallint NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 5),
    expires_at timestamptz NOT NULL,
    consumed_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, dek_version) REFERENCES isp.tenant_data_keys(tenant_id, version)
);
CREATE INDEX public_otp_phone_idx ON isp.public_otp_challenges(tenant_id, phone_hmac, created_at DESC);
CREATE INDEX public_otp_expiry_idx ON isp.public_otp_challenges(expires_at);

CREATE TABLE isp.public_grants (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    phone_hmac bytea NOT NULL CHECK (octet_length(phone_hmac) = 32),
    phone_cipher bytea NOT NULL,
    dek_version integer NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, dek_version) REFERENCES isp.tenant_data_keys(tenant_id, version)
);
CREATE INDEX public_grants_expiry_idx ON isp.public_grants(expires_at);

CREATE TABLE isp.public_ticket_access (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    ticket_id uuid NOT NULL,
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, ticket_id) REFERENCES isp.tickets(tenant_id, id)
);
CREATE INDEX public_ticket_access_ticket_idx ON isp.public_ticket_access(tenant_id, ticket_id);

-- The requester behind a portal ticket. The number is sealed with the ISP's
-- data key (so master-key rotation keeps it readable); the keyed hash lets
-- the same verified phone find its tickets without storing the number twice.
CREATE TABLE isp.ticket_requesters (
    tenant_id uuid NOT NULL,
    ticket_id uuid NOT NULL,
    phone_hmac bytea NOT NULL CHECK (octet_length(phone_hmac) = 32),
    phone_cipher bytea NOT NULL,
    dek_version integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, ticket_id),
    FOREIGN KEY (tenant_id, ticket_id) REFERENCES isp.tickets(tenant_id, id),
    FOREIGN KEY (tenant_id, dek_version) REFERENCES isp.tenant_data_keys(tenant_id, version)
);
CREATE INDEX ticket_requesters_phone_idx ON isp.ticket_requesters(tenant_id, phone_hmac);

CREATE TABLE isp.public_rate_events (
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    kind text NOT NULL CHECK (kind IN ('otp_phone','otp_ip','reply')),
    key_hash bytea NOT NULL CHECK (octet_length(key_hash) = 32),
    at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);
CREATE INDEX public_rate_events_idx ON isp.public_rate_events(tenant_id, kind, key_hash, at DESC);
CREATE INDEX public_rate_events_age_idx ON isp.public_rate_events(at);

CREATE TABLE isp.public_idempotency (
    tenant_id uuid NOT NULL,
    scope bytea NOT NULL CHECK (octet_length(scope) = 32),
    key_hash bytea NOT NULL CHECK (octet_length(key_hash) = 32),
    ticket_id uuid NOT NULL,
    message_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, scope, key_hash),
    FOREIGN KEY (tenant_id, ticket_id) REFERENCES isp.tickets(tenant_id, id)
);
CREATE INDEX public_idempotency_age_idx ON isp.public_idempotency(created_at);

-- Public verification messages sent today: one row per ISP and one for the platform.
CREATE TABLE isp.public_sms_spend (
    day date NOT NULL,
    scope text NOT NULL CHECK (scope = 'platform' OR scope ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    sent integer NOT NULL DEFAULT 0 CHECK (sent >= 0),
    PRIMARY KEY (day, scope)
);

-- Policies: portal setting plus the ISP; cleanup needs the portal and worker
-- settings together and can only remove rows that are already expired.
ALTER TABLE isp.public_otp_challenges ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.public_otp_challenges FORCE ROW LEVEL SECURITY;
CREATE POLICY public_otp_read ON isp.public_otp_challenges FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND (tenant_id = isp.current_tenant_id() OR isp.is_system_worker()));
CREATE POLICY public_otp_insert ON isp.public_otp_challenges FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id()
                AND attempts = 0 AND consumed_at IS NULL);
CREATE POLICY public_otp_update ON isp.public_otp_challenges FOR UPDATE TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id())
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY public_otp_cleanup ON isp.public_otp_challenges FOR DELETE TO isp_app
    USING (isp.is_ticket_portal() AND isp.is_system_worker() AND created_at < now() - interval '24 hours');
GRANT SELECT, INSERT, DELETE ON isp.public_otp_challenges TO isp_app;
GRANT UPDATE (attempts, consumed_at) ON isp.public_otp_challenges TO isp_app;

ALTER TABLE isp.public_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.public_grants FORCE ROW LEVEL SECURITY;
CREATE POLICY public_grants_read ON isp.public_grants FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND (tenant_id = isp.current_tenant_id() OR isp.is_system_worker()));
CREATE POLICY public_grants_insert ON isp.public_grants FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY public_grants_cleanup ON isp.public_grants FOR DELETE TO isp_app
    USING (isp.is_ticket_portal() AND isp.is_system_worker() AND created_at < now() - interval '24 hours');
GRANT SELECT, INSERT, DELETE ON isp.public_grants TO isp_app;

ALTER TABLE isp.public_ticket_access ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.public_ticket_access FORCE ROW LEVEL SECURITY;
CREATE POLICY public_access_read ON isp.public_ticket_access FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND (tenant_id = isp.current_tenant_id() OR isp.is_system_worker()));
CREATE POLICY public_access_insert ON isp.public_ticket_access FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND revoked_at IS NULL);
CREATE POLICY public_access_revoke ON isp.public_ticket_access FOR UPDATE TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND revoked_at IS NULL)
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND revoked_at IS NOT NULL);
CREATE POLICY public_access_cleanup ON isp.public_ticket_access FOR DELETE TO isp_app
    USING (isp.is_ticket_portal() AND isp.is_system_worker() AND revoked_at < now() - interval '48 hours');
GRANT SELECT, INSERT, DELETE ON isp.public_ticket_access TO isp_app;
GRANT UPDATE (revoked_at) ON isp.public_ticket_access TO isp_app;

ALTER TABLE isp.ticket_requesters ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.ticket_requesters FORCE ROW LEVEL SECURITY;
CREATE POLICY ticket_requesters_portal_read ON isp.ticket_requesters FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_requesters_staff_read ON isp.ticket_requesters FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.ticket_has_permission('tickets.manage'));
CREATE POLICY ticket_requesters_insert ON isp.ticket_requesters FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT ON isp.ticket_requesters TO isp_app;

ALTER TABLE isp.public_rate_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.public_rate_events FORCE ROW LEVEL SECURITY;
CREATE POLICY public_rate_read ON isp.public_rate_events FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND (tenant_id = isp.current_tenant_id() OR isp.is_system_worker()));
CREATE POLICY public_rate_insert ON isp.public_rate_events FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY public_rate_cleanup ON isp.public_rate_events FOR DELETE TO isp_app
    USING (isp.is_ticket_portal() AND isp.is_system_worker() AND at < now() - interval '48 hours');
GRANT SELECT, INSERT, DELETE ON isp.public_rate_events TO isp_app;

ALTER TABLE isp.public_idempotency ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.public_idempotency FORCE ROW LEVEL SECURITY;
CREATE POLICY public_idem_read ON isp.public_idempotency FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND (tenant_id = isp.current_tenant_id() OR isp.is_system_worker()));
CREATE POLICY public_idem_insert ON isp.public_idempotency FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY public_idem_cleanup ON isp.public_idempotency FOR DELETE TO isp_app
    USING (isp.is_ticket_portal() AND isp.is_system_worker() AND created_at < now() - interval '7 days');
GRANT SELECT, INSERT, DELETE ON isp.public_idempotency TO isp_app;

ALTER TABLE isp.public_sms_spend ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.public_sms_spend FORCE ROW LEVEL SECURITY;
CREATE POLICY public_spend_read ON isp.public_sms_spend FOR SELECT TO isp_app
    USING (isp.is_ticket_portal());
CREATE POLICY public_spend_insert ON isp.public_sms_spend FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal());
CREATE POLICY public_spend_update ON isp.public_sms_spend FOR UPDATE TO isp_app
    USING (isp.is_ticket_portal()) WITH CHECK (isp.is_ticket_portal());
CREATE POLICY public_spend_cleanup ON isp.public_sms_spend FOR DELETE TO isp_app
    USING (isp.is_ticket_portal() AND isp.is_system_worker() AND day < current_date - 90);
GRANT SELECT, INSERT, DELETE ON isp.public_sms_spend TO isp_app;
GRANT UPDATE (sent) ON isp.public_sms_spend TO isp_app;

-- ----- the portal's narrow reach into the ticket tables -----
CREATE POLICY ticket_categories_portal_read ON isp.ticket_categories FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND active);

CREATE POLICY ticket_counters_portal_read ON isp.ticket_counters FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_counters_portal_insert ON isp.ticket_counters FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());
CREATE POLICY ticket_counters_portal_update ON isp.ticket_counters FOR UPDATE TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id())
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id());

CREATE POLICY tickets_portal_read ON isp.tickets FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND source = 'portal');
CREATE POLICY tickets_portal_insert ON isp.tickets FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id()
                AND source = 'portal' AND created_by_user_id IS NULL AND assignee_user_id IS NULL
                AND status = 'open' AND subscription_id IS NULL AND router_id IS NULL AND order_id IS NULL);
CREATE POLICY tickets_portal_update ON isp.tickets FOR UPDATE TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND source = 'portal'
           AND status IN ('open','in_progress','pending_customer','resolved'))
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND source = 'portal'
                AND status IN ('open','in_progress'));

CREATE POLICY ticket_messages_portal_read ON isp.ticket_messages FOR SELECT TO isp_app
    USING (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id() AND visibility = 'public');
CREATE POLICY ticket_messages_portal_insert ON isp.ticket_messages FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id()
                AND author_kind = 'customer' AND author_user_id IS NULL AND visibility = 'public'
                AND EXISTS (SELECT 1 FROM isp.tickets t
                            WHERE t.tenant_id = ticket_messages.tenant_id AND t.id = ticket_messages.ticket_id
                              AND t.source = 'portal' AND t.status <> 'closed'));

CREATE POLICY ticket_events_portal_insert ON isp.ticket_events FOR INSERT TO isp_app
    WITH CHECK (isp.is_ticket_portal() AND tenant_id = isp.current_tenant_id()
                AND actor_user_id IS NULL AND kind IN ('created','replied','reopened','status_changed'));

-- At most 500 messages on one ticket, whoever writes the 500th.
CREATE FUNCTION isp.guard_customer_message() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NEW.author_kind = 'customer' AND (
        SELECT count(*) FROM isp.ticket_messages m
         WHERE m.tenant_id = NEW.tenant_id AND m.ticket_id = NEW.ticket_id) >= 500 THEN
        RAISE EXCEPTION 'ticket message limit reached' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_customer_message() FROM PUBLIC;
CREATE TRIGGER ticket_messages_customer_limit BEFORE INSERT ON isp.ticket_messages
    FOR EACH ROW EXECUTE FUNCTION isp.guard_customer_message();

-- The state machine gains one explicit portal branch. A portal write can only
-- touch status bookkeeping, and only: resolved -> open (customer reopens),
-- pending_customer -> in_progress (customer answered), or no status change.
-- Closed tickets are refused. Staff rules below are unchanged.
CREATE OR REPLACE FUNCTION isp.guard_ticket_status() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.status<>'open' THEN
            RAISE EXCEPTION 'invalid initial ticket status' USING ERRCODE='23514';
        END IF;
        RETURN NEW;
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

INSERT INTO isp.schema_version(version) VALUES (41);
