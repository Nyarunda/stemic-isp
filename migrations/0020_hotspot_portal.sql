-- Phase 6D-1: hotspot portal. A public page where someone on an ISP's WiFi
-- picks a timed pass and pays. This migration records branding, orders and
-- access intents only. It never contacts a router; switching access on is a
-- separate, separately approved network step.

CREATE TABLE isp.portal_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 60),
    theme text NOT NULL DEFAULT 'clean' CHECK (theme IN ('clean', 'dark', 'sunrise', 'forest', 'classic')),
    accent_color text NOT NULL DEFAULT '#0f766e' CHECK (accent_color ~ '^#[0-9a-fA-F]{6}$'),
    care_phone text NOT NULL DEFAULT '' CHECK (length(care_phone) <= 20),
    notice text NOT NULL DEFAULT '' CHECK (length(notice) <= 280),
    -- Off until the ISP turns it on.
    enabled boolean NOT NULL DEFAULT false,
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.portal_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.portal_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY portal_settings_select ON isp.portal_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY portal_settings_insert ON isp.portal_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
CREATE POLICY portal_settings_update ON isp.portal_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.portal_settings TO isp_app;
GRANT UPDATE (display_name, theme, accent_color, care_phone, notice, enabled, updated_by, updated_at)
    ON isp.portal_settings TO isp_app;
-- The definer function below reads the table as its owner.
CREATE POLICY portal_settings_resolver ON isp.portal_settings FOR SELECT TO isp_migrator USING (true);

-- The one way a public request finds its ISP: by slug, active and enabled
-- only, system worker only, returning the id and nothing else.
CREATE FUNCTION isp.portal_tenant(p_slug text) RETURNS uuid
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_id uuid;
BEGIN
    IF NOT isp.is_system_worker() THEN
        RAISE EXCEPTION 'system worker only' USING ERRCODE = '42501';
    END IF;
    SELECT t.id INTO v_id FROM isp.tenants t
      JOIN isp.portal_settings p ON p.tenant_id = t.id
     WHERE t.slug = p_slug AND t.status = 'active' AND p.enabled;
    RETURN v_id;
END $$;
REVOKE ALL ON FUNCTION isp.portal_tenant(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.portal_tenant(text) TO isp_app;

CREATE TABLE isp.hotspot_orders (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    plan_id uuid NOT NULL,
    plan_name text NOT NULL,
    duration_minutes integer NOT NULL CHECK (duration_minutes BETWEEN 1 AND 525600),
    -- Amounts are fixed when the order is made, tax included as then configured.
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    tax_minor bigint NOT NULL CHECK (tax_minor >= 0),
    gross_minor bigint NOT NULL CHECK (gross_minor >= 1),
    phone text NOT NULL CHECK (phone ~ '^\+254[17][0-9]{8}$'),
    idempotency_key text NOT NULL CHECK (length(idempotency_key) BETWEEN 8 AND 64),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'paid')),
    payment_ref text CHECK (payment_ref IS NULL OR length(payment_ref) BETWEEN 1 AND 64),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '15 minutes',
    paid_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (tenant_id, plan_id) REFERENCES isp.service_plans (tenant_id, id),
    CONSTRAINT hotspot_orders_amounts CHECK (net_minor + tax_minor = gross_minor),
    CONSTRAINT hotspot_orders_paid CHECK ((status = 'paid') = (paid_at IS NOT NULL AND payment_ref IS NOT NULL))
);
CREATE INDEX hotspot_orders_phone_idx ON isp.hotspot_orders (tenant_id, phone, created_at DESC);
ALTER TABLE isp.hotspot_orders ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_orders FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_orders_select ON isp.hotspot_orders FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_orders_insert ON isp.hotspot_orders FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker() AND status = 'pending');
CREATE POLICY hotspot_orders_pay ON isp.hotspot_orders FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker() AND status = 'pending')
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.hotspot_orders TO isp_app;
GRANT UPDATE (status, payment_ref, paid_at) ON isp.hotspot_orders TO isp_app;

-- A paid order is final, and can only be paid before it expires.
CREATE FUNCTION isp.guard_hotspot_order() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'hotspot orders are not deleted' USING ERRCODE = '23514';
    END IF;
    IF OLD.status <> 'pending' OR NEW.status <> 'paid' THEN
        RAISE EXCEPTION 'an order can only go from pending to paid' USING ERRCODE = '23514';
    END IF;
    IF now() > OLD.expires_at THEN
        RAISE EXCEPTION 'the order has expired' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_hotspot_order() FROM PUBLIC;
CREATE TRIGGER hotspot_orders_guard BEFORE UPDATE OR DELETE ON isp.hotspot_orders
    FOR EACH ROW EXECUTE FUNCTION isp.guard_hotspot_order();

-- What a paid order entitles: recorded here as an intent. Nothing in this
-- table reaches a router.
CREATE TABLE isp.hotspot_passes (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL,
    phone text NOT NULL,
    duration_minutes integer NOT NULL CHECK (duration_minutes >= 1),
    state text NOT NULL DEFAULT 'awaiting_activation' CHECK (state IN ('awaiting_activation')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, order_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES isp.hotspot_orders (tenant_id, id)
);
ALTER TABLE isp.hotspot_passes ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_passes FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_passes_select ON isp.hotspot_passes FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_passes_insert ON isp.hotspot_passes FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.hotspot_passes TO isp_app;
CREATE TRIGGER hotspot_passes_immutable BEFORE UPDATE OR DELETE ON isp.hotspot_passes
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

-- A paid order always has its journal entry (money in, revenue and tax out)
-- and its pass, checked at COMMIT so application code cannot skip either.
CREATE FUNCTION isp.check_hotspot_order_paid() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
DECLARE
    v_entry uuid;
    v_cash bigint;
    v_revenue bigint;
    v_tax bigint;
BEGIN
    IF NEW.status <> 'paid' THEN RETURN NULL; END IF;
    SELECT id INTO v_entry FROM isp.journal_entries
     WHERE tenant_id = NEW.tenant_id AND idempotency_key = 'hotspot:' || NEW.id::text;
    IF v_entry IS NULL THEN
        RAISE EXCEPTION 'a paid hotspot order needs its journal entry' USING ERRCODE = '23514';
    END IF;
    SELECT coalesce(sum(l.debit_minor) FILTER (WHERE a.code = '1020'), 0),
           coalesce(sum(l.credit_minor) FILTER (WHERE a.code = '4100'), 0),
           coalesce(sum(l.credit_minor) FILTER (WHERE a.code = '2200'), 0)
      INTO v_cash, v_revenue, v_tax
      FROM isp.journal_lines l JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id
     WHERE l.tenant_id = NEW.tenant_id AND l.entry_id = v_entry;
    IF v_cash <> NEW.gross_minor OR v_revenue <> NEW.net_minor OR v_tax <> NEW.tax_minor THEN
        RAISE EXCEPTION 'the journal entry does not match the hotspot order' USING ERRCODE = '23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.hotspot_passes p
                    WHERE p.tenant_id = NEW.tenant_id AND p.order_id = NEW.id) THEN
        RAISE EXCEPTION 'a paid hotspot order needs its pass' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION isp.check_hotspot_order_paid() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER hotspot_orders_paid_backing
    AFTER UPDATE OF status ON isp.hotspot_orders
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION isp.check_hotspot_order_paid();

INSERT INTO isp.schema_version (version) VALUES (20);
