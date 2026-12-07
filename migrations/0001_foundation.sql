-- Foundation: schema version table and tenant registry.
-- SQLx runs each migration in its own transaction; no BEGIN/COMMIT here.
-- The isp schema itself is created by infrastructure/postgres/bootstrap.sql
-- (the migrator has no CREATE right on the database, by design).

REVOKE ALL ON SCHEMA isp FROM PUBLIC;
GRANT USAGE ON SCHEMA isp TO isp_app;

CREATE TABLE isp.schema_version (
    version integer PRIMARY KEY CHECK (version > 0),
    applied_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO isp.schema_version (version) VALUES (1);
GRANT SELECT ON isp.schema_version TO isp_app;

CREATE TABLE isp.tenants (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    slug text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$'),
    display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 200),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'paused', 'closed')),
    created_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE isp.tenants ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.tenants FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_read ON isp.tenants FOR SELECT TO isp_app
    USING (id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);
GRANT SELECT ON isp.tenants TO isp_app;
