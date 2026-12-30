-- Remembered devices for the hotspot. When a guest logs in with a pass code, the ISP may remember that device for a
-- number of days (default 30, 1 to 90) so it can reconnect to the same pass, while the pass still has time, without
-- the code. A remembered device never gets time back: the pass's end is fixed. Only a keyed pseudonym of the device is
-- kept, never its address. Off by default. The router login page must be set to log in by device address.

CREATE TABLE isp.hotspot_remember_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    enabled boolean NOT NULL DEFAULT false,
    days smallint NOT NULL DEFAULT 30 CHECK (days BETWEEN 1 AND 90),
    updated_by uuid NOT NULL REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.hotspot_remember_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_remember_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_remember_settings_select ON isp.hotspot_remember_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_remember_settings_insert ON isp.hotspot_remember_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
CREATE POLICY hotspot_remember_settings_update ON isp.hotspot_remember_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.hotspot_remember_settings TO isp_app;
GRANT UPDATE (enabled, days, updated_by, updated_at) ON isp.hotspot_remember_settings TO isp_app;

CREATE TABLE isp.hotspot_remembered_devices (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    device_key bytea NOT NULL CHECK (octet_length(device_key) = 32),
    pass_id uuid NOT NULL,
    remembered_until timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, device_key),
    FOREIGN KEY (tenant_id, pass_id) REFERENCES isp.hotspot_passes (tenant_id, id)
);
CREATE INDEX hotspot_remembered_until_idx ON isp.hotspot_remembered_devices (tenant_id, remembered_until);
ALTER TABLE isp.hotspot_remembered_devices ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_remembered_devices FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_remembered_select ON isp.hotspot_remembered_devices FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_remembered_insert ON isp.hotspot_remembered_devices FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_remembered_update ON isp.hotspot_remembered_devices FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
-- Staff may forget every remembered device of their ISP, and old rows are cleared as new ones are written.
CREATE POLICY hotspot_remembered_delete ON isp.hotspot_remembered_devices FOR DELETE TO isp_app
    USING (tenant_id = isp.current_tenant_id());
GRANT SELECT, INSERT, DELETE ON isp.hotspot_remembered_devices TO isp_app;
GRANT UPDATE (pass_id, remembered_until) ON isp.hotspot_remembered_devices TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (69);
