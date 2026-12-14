-- RADIUS authorization (roadmap 20): the moment a pass is first used and the
-- fixed end of its time. One row per pass, written once at first login and
-- never changed, so a reconnect can never reset or extend the clock. The row
-- also pins the pass to the first device that used it (a keyed pseudonym of
-- the device address, not the address itself).
CREATE TABLE isp.hotspot_access_grants (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    pass_id uuid NOT NULL,
    device_key bytea NOT NULL CHECK (octet_length(device_key) = 32),
    started_at timestamptz NOT NULL,
    end_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, pass_id),
    FOREIGN KEY (tenant_id, pass_id) REFERENCES isp.hotspot_passes (tenant_id, id),
    CHECK (end_at > started_at)
);
ALTER TABLE isp.hotspot_access_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_grants FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_grants_select ON isp.hotspot_access_grants FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_grants_insert ON isp.hotspot_access_grants FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.hotspot_access_grants TO isp_app;
CREATE TRIGGER hotspot_grants_immutable BEFORE UPDATE OR DELETE ON isp.hotspot_access_grants
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

INSERT INTO isp.schema_version (version) VALUES (44);
