-- Access codes for passes bought through the portal (paid orders). A voucher
-- pass logs in with its voucher code; an order pass needs its own code, shown
-- to the buyer on the portal. Only a keyed hash is stored. A code can be
-- replaced (a few times) until the pass is first used, never afterwards.
CREATE TABLE isp.hotspot_access_codes (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    pass_id uuid NOT NULL,
    code_hash bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    issue_count smallint NOT NULL DEFAULT 1 CHECK (issue_count BETWEEN 1 AND 5),
    issued_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, pass_id),
    UNIQUE (tenant_id, code_hash),
    FOREIGN KEY (tenant_id, pass_id) REFERENCES isp.hotspot_passes (tenant_id, id)
);
ALTER TABLE isp.hotspot_access_codes ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_codes FORCE ROW LEVEL SECURITY;
CREATE POLICY hotspot_codes_select ON isp.hotspot_access_codes FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY hotspot_codes_insert ON isp.hotspot_access_codes FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY hotspot_codes_update ON isp.hotspot_access_codes FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.hotspot_access_codes TO isp_app;
GRANT UPDATE (code_hash, issue_count, issued_at) ON isp.hotspot_access_codes TO isp_app;

CREATE FUNCTION isp.guard_hotspot_access_code() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'access codes are not deleted' USING ERRCODE = '23514';
    END IF;
    IF NEW.tenant_id <> OLD.tenant_id OR NEW.pass_id <> OLD.pass_id THEN
        RAISE EXCEPTION 'an access code stays with its pass' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (SELECT 1 FROM isp.hotspot_access_grants g
                WHERE g.tenant_id = OLD.tenant_id AND g.pass_id = OLD.pass_id) THEN
        RAISE EXCEPTION 'a pass already in use keeps its code' USING ERRCODE = '23514';
    END IF;
    IF NEW.issue_count <> OLD.issue_count + 1 THEN
        RAISE EXCEPTION 'issue count moves by one' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_hotspot_access_code() FROM PUBLIC;
CREATE TRIGGER hotspot_access_codes_guard BEFORE UPDATE OR DELETE ON isp.hotspot_access_codes
    FOR EACH ROW EXECUTE FUNCTION isp.guard_hotspot_access_code();

INSERT INTO isp.schema_version (version) VALUES (45);
