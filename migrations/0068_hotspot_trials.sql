-- Free trial sessions for the hotspot. Off by default. An ISP chooses the length, the speed and a daily limit;
-- each device gets one trial, ever. The device is a keyed pseudonym (the same one passes use), never an address.
-- A trial is granted by the RADIUS authorize answer, not by any router command.

CREATE TABLE isp.hotspot_trial_settings (
    tenant_id uuid PRIMARY KEY REFERENCES isp.tenants (id),
    enabled boolean NOT NULL DEFAULT false,
    minutes smallint NOT NULL DEFAULT 10 CHECK (minutes BETWEEN 2 AND 30),
    up_kbps integer NOT NULL DEFAULT 512 CHECK (up_kbps BETWEEN 64 AND 10000),
    down_kbps integer NOT NULL DEFAULT 512 CHECK (down_kbps BETWEEN 64 AND 10000),
    daily_cap integer NOT NULL DEFAULT 200 CHECK (daily_cap BETWEEN 0 AND 5000),
    updated_by uuid NOT NULL REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.hotspot_trial_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_trial_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_trial_settings_select ON isp.hotspot_trial_settings FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_trial_settings_insert ON isp.hotspot_trial_settings FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
CREATE POLICY hotspot_trial_settings_update ON isp.hotspot_trial_settings FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND updated_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.hotspot_trial_settings TO isp_app;
GRANT UPDATE (enabled, minutes, up_kbps, down_kbps, daily_cap, updated_by, updated_at)
    ON isp.hotspot_trial_settings TO isp_app;

CREATE TABLE isp.hotspot_trials (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    device_key bytea NOT NULL CHECK (octet_length(device_key) = 32),
    started_at timestamptz NOT NULL,
    end_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, device_key),
    CHECK (end_at > started_at)
);
CREATE INDEX hotspot_trials_started_idx ON isp.hotspot_trials (tenant_id, started_at DESC);
ALTER TABLE isp.hotspot_trials ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_trials FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_trials_select ON isp.hotspot_trials FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_trials_insert ON isp.hotspot_trials FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.hotspot_trials TO isp_app;
CREATE TRIGGER hotspot_trials_immutable BEFORE UPDATE OR DELETE ON isp.hotspot_trials
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

INSERT INTO isp.schema_version (version) VALUES (68);
