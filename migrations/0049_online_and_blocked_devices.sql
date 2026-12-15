-- Who is online, and devices an ISP has blocked.
-- A device is only ever stored as the keyed one-way code the voucher rules already use, never as an
-- address. Staff block from a session row, or by typing an address that is turned into the code.

CREATE TABLE isp.hotspot_sessions (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    session_id text NOT NULL CHECK (length(session_id) BETWEEN 1 AND 64),
    router_id uuid NOT NULL,
    device bytea NOT NULL CHECK (length(device) = 32),
    started_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    input_octets bigint NOT NULL DEFAULT 0 CHECK (input_octets >= 0),
    output_octets bigint NOT NULL DEFAULT 0 CHECK (output_octets >= 0),
    session_seconds bigint NOT NULL DEFAULT 0 CHECK (session_seconds >= 0),
    closed boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, session_id),
    FOREIGN KEY (tenant_id, router_id) REFERENCES isp.routers (tenant_id, id)
);
CREATE INDEX hotspot_sessions_open_idx ON isp.hotspot_sessions (tenant_id, updated_at DESC) WHERE NOT closed;
ALTER TABLE isp.hotspot_sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_sessions FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_sessions_select ON isp.hotspot_sessions FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_sessions_insert ON isp.hotspot_sessions FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_sessions_update ON isp.hotspot_sessions FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker() AND NOT closed)
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.hotspot_sessions TO isp_app;
GRANT UPDATE (updated_at, input_octets, output_octets, session_seconds, closed)
    ON isp.hotspot_sessions TO isp_app;
CREATE TRIGGER hotspot_sessions_guard BEFORE UPDATE ON isp.hotspot_sessions
    FOR EACH ROW EXECUTE FUNCTION isp.guard_radius_session();

CREATE TABLE isp.blocked_devices (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    device bytea NOT NULL CHECK (length(device) = 32),
    note text NOT NULL DEFAULT '' CHECK (length(note) <= 80),
    blocked_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, device)
);
ALTER TABLE isp.blocked_devices ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.blocked_devices FORCE ROW LEVEL SECURITY;
CREATE POLICY blocked_devices_all ON isp.blocked_devices FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, DELETE ON isp.blocked_devices TO isp_app;

-- An "end session" request can be for a hotspot device, which has no customer.
ALTER TABLE isp.radius_disconnects ALTER COLUMN customer_id DROP NOT NULL;

-- Portal advert: a picture and where it leads, shown on the customer page. Addresses must be https.
ALTER TABLE isp.portal_settings
    ADD COLUMN advert_image_url text NOT NULL DEFAULT '' CHECK (length(advert_image_url) <= 300),
    ADD COLUMN advert_link_url text NOT NULL DEFAULT '' CHECK (length(advert_link_url) <= 300),
    ADD COLUMN advert_alt text NOT NULL DEFAULT '' CHECK (length(advert_alt) <= 80);
GRANT UPDATE (advert_image_url, advert_link_url, advert_alt) ON isp.portal_settings TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (49);
