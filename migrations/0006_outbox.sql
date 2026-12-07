-- Transactional outbox and idempotent consumers.
--
-- A business change and its outbox row are written in the same transaction.
-- A relay claims pending rows with FOR UPDATE SKIP LOCKED and hands each to a
-- consumer; the consumer records (consumer, event_id) in processed_events in
-- its own transaction, so a redelivered event has no second effect. Delivery
-- is at least once; the effect is once.

CREATE TABLE isp.outbox_events (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid REFERENCES isp.tenants (id),
    topic text NOT NULL CHECK (topic ~ '^[a-z_]+(\.[a-z_]+)+$'),
    payload jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    available_at timestamptz NOT NULL DEFAULT now(),
    published_at timestamptz,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error text CHECK (length(last_error) <= 2000)
);
CREATE INDEX outbox_pending_idx ON isp.outbox_events (available_at, created_at)
    WHERE published_at IS NULL;

CREATE TABLE isp.processed_events (
    consumer text NOT NULL CHECK (consumer ~ '^[a-z_]+(\.[a-z_]+)*$'),
    event_id uuid NOT NULL,
    tenant_id uuid,
    processed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (consumer, event_id)
);

ALTER TABLE isp.outbox_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.outbox_events FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.processed_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.processed_events FORCE ROW LEVEL SECURITY;

-- Request code may only enqueue events for its own tenant; the relay
-- (system worker context) reads and updates across tenants.
CREATE POLICY outbox_select ON isp.outbox_events FOR SELECT TO isp_app
    USING (isp.is_system_worker() OR tenant_id = isp.current_tenant_id());
CREATE POLICY outbox_insert ON isp.outbox_events FOR INSERT TO isp_app
    WITH CHECK (
        isp.is_system_worker()
        OR tenant_id = isp.current_tenant_id()
        OR (tenant_id IS NULL AND isp.is_platform_staff())
    );
CREATE POLICY outbox_update ON isp.outbox_events FOR UPDATE TO isp_app
    USING (isp.is_system_worker()) WITH CHECK (isp.is_system_worker());
CREATE POLICY processed_events_worker ON isp.processed_events FOR ALL TO isp_app
    USING (isp.is_system_worker()) WITH CHECK (isp.is_system_worker());

GRANT SELECT, INSERT ON isp.outbox_events TO isp_app;
GRANT UPDATE (published_at, attempts, last_error, available_at) ON isp.outbox_events TO isp_app;
GRANT SELECT, INSERT ON isp.processed_events TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (6);
