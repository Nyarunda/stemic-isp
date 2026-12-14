-- Monthly (PPPoE) customers through RADIUS, and usage accounting.
-- A customer logs in with their account number and a secret code that staff
-- issue. The secret is stored only as a keyed hash, and re-issuing replaces it.
CREATE TABLE isp.customer_access_secrets (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    customer_id uuid NOT NULL,
    secret_hash bytea NOT NULL CHECK (octet_length(secret_hash) = 32),
    issued_by uuid NOT NULL REFERENCES isp.users (id),
    issued_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id)
);
ALTER TABLE isp.customer_access_secrets ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.customer_access_secrets FORCE ROW LEVEL SECURITY;
CREATE POLICY customer_secrets_select ON isp.customer_access_secrets FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY customer_secrets_insert ON isp.customer_access_secrets FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND issued_by = isp.current_user_id());
CREATE POLICY customer_secrets_update ON isp.customer_access_secrets FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id())
    WITH CHECK (tenant_id = isp.current_tenant_id() AND issued_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.customer_access_secrets TO isp_app;
GRANT UPDATE (secret_hash, issued_by, issued_at) ON isp.customer_access_secrets TO isp_app;

-- What the router reports about each session: the latest counters only.
CREATE TABLE isp.radius_sessions (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    session_id text NOT NULL CHECK (length(session_id) BETWEEN 1 AND 64),
    customer_id uuid NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    input_octets bigint NOT NULL DEFAULT 0 CHECK (input_octets >= 0),
    output_octets bigint NOT NULL DEFAULT 0 CHECK (output_octets >= 0),
    session_seconds bigint NOT NULL DEFAULT 0 CHECK (session_seconds >= 0),
    closed boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, session_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id)
);
CREATE INDEX radius_sessions_customer_idx ON isp.radius_sessions (tenant_id, customer_id, started_at DESC);
ALTER TABLE isp.radius_sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.radius_sessions FORCE ROW LEVEL SECURITY;
CREATE POLICY radius_sessions_select ON isp.radius_sessions FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY radius_sessions_insert ON isp.radius_sessions FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
CREATE POLICY radius_sessions_update ON isp.radius_sessions FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND isp.is_system_worker() AND NOT closed)
    WITH CHECK (tenant_id = isp.current_tenant_id() AND isp.is_system_worker());
GRANT SELECT, INSERT ON isp.radius_sessions TO isp_app;
GRANT UPDATE (updated_at, input_octets, output_octets, session_seconds, closed)
    ON isp.radius_sessions TO isp_app;

-- Counters only go up while a session is open.
CREATE FUNCTION isp.guard_radius_session() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NEW.input_octets < OLD.input_octets OR NEW.output_octets < OLD.output_octets
       OR NEW.session_seconds < OLD.session_seconds THEN
        RAISE EXCEPTION 'session counters only go up' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION isp.guard_radius_session() FROM PUBLIC;
CREATE TRIGGER radius_sessions_guard BEFORE UPDATE ON isp.radius_sessions
    FOR EACH ROW EXECUTE FUNCTION isp.guard_radius_session();

INSERT INTO isp.schema_version (version) VALUES (46);
