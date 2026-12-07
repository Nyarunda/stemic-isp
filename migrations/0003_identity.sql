-- Identity: users, roles, permissions, memberships and sessions.
--
-- Request context (all transaction-local, set only by the API after it has
-- validated the session and membership):
--   app.user_id         authenticated user
--   app.tenant_id       active ISP, only after membership is verified
--   app.platform_staff  'on' only for verified platform staff
--   app.system_worker   'on' only for internal workers (outbox relay, key rotation)

CREATE FUNCTION isp.current_user_id()
RETURNS uuid
LANGUAGE sql
STABLE
PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN setting ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        THEN setting::uuid
    END
    FROM (SELECT pg_catalog.current_setting('app.user_id', true) AS setting) AS context
$$;

CREATE FUNCTION isp.is_platform_staff()
RETURNS boolean
LANGUAGE sql
STABLE
PARALLEL SAFE
AS $$
    SELECT coalesce(pg_catalog.current_setting('app.platform_staff', true), '') = 'on'
$$;

CREATE FUNCTION isp.is_system_worker()
RETURNS boolean
LANGUAGE sql
STABLE
PARALLEL SAFE
AS $$
    SELECT coalesce(pg_catalog.current_setting('app.system_worker', true), '') = 'on'
$$;

REVOKE ALL ON FUNCTION isp.current_user_id() FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.is_platform_staff() FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.is_system_worker() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.current_user_id() TO isp_app;
GRANT EXECUTE ON FUNCTION isp.is_platform_staff() TO isp_app;
GRANT EXECUTE ON FUNCTION isp.is_system_worker() TO isp_app;

-- Users are global: one person (for example our support staff) can belong to
-- several ISPs. Credentials are never readable by the runtime role.
CREATE TABLE isp.users (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email text NOT NULL UNIQUE CHECK (
        email = lower(btrim(email))
        AND length(email) <= 254
        AND email ~ '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$'
    ),
    display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 200),
    password_hash text NOT NULL CHECK (password_hash LIKE '$argon2id$%'),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'disabled')),
    is_platform_staff boolean NOT NULL DEFAULT false,
    mfa_enabled boolean NOT NULL DEFAULT false,
    mfa_secret bytea,
    failed_logins integer NOT NULL DEFAULT 0 CHECK (failed_logins >= 0),
    locked_until timestamptz,
    password_changed_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK (NOT mfa_enabled OR mfa_secret IS NOT NULL)
);

-- Roles are a fixed catalogue in Phase 1B (custom per-ISP roles come later).
CREATE TABLE isp.roles (
    key text PRIMARY KEY CHECK (key ~ '^[a-z_]{2,40}$'),
    name text NOT NULL,
    description text NOT NULL,
    rank integer NOT NULL UNIQUE CHECK (rank > 0),
    requires_mfa boolean NOT NULL DEFAULT false
);

CREATE TABLE isp.permissions (
    key text PRIMARY KEY CHECK (key ~ '^[a-z_]+(\.[a-z_]+)+$'),
    description text NOT NULL
);

CREATE TABLE isp.role_permissions (
    role_key text NOT NULL REFERENCES isp.roles (key),
    permission_key text NOT NULL REFERENCES isp.permissions (key),
    PRIMARY KEY (role_key, permission_key)
);

INSERT INTO isp.roles (key, name, description, rank, requires_mfa) VALUES
    ('owner', 'Owner', 'Full control of the ISP account', 100, true),
    ('admin', 'Administrator', 'Manages staff, settings and network access', 80, false),
    ('finance', 'Finance', 'Payments, journal and financial reports', 60, true),
    ('support', 'Support', 'Customer support and read-only finance', 40, false),
    ('technician', 'Technician', 'Network and field work', 30, false),
    ('viewer', 'Viewer', 'Read-only access', 10, false);

INSERT INTO isp.permissions (key, description) VALUES
    ('tenant.read', 'View the ISP organisation'),
    ('tenant.manage', 'Change ISP organisation settings'),
    ('users.read', 'View staff accounts'),
    ('users.manage', 'Create staff accounts and change their roles'),
    ('roles.read', 'View roles and permissions'),
    ('audit.read', 'View the audit log'),
    ('journal.read', 'View journal entries and accounts'),
    ('journal.post', 'Post journal entries'),
    ('journal.reverse', 'Reverse posted journal entries'),
    ('accounts.manage', 'Create and rename ledger accounts'),
    ('secrets.manage', 'Store and rotate encrypted credentials');

INSERT INTO isp.role_permissions (role_key, permission_key)
SELECT 'owner', key FROM isp.permissions;

INSERT INTO isp.role_permissions (role_key, permission_key) VALUES
    ('admin', 'tenant.read'), ('admin', 'tenant.manage'), ('admin', 'users.read'),
    ('admin', 'users.manage'), ('admin', 'roles.read'), ('admin', 'audit.read'),
    ('admin', 'journal.read'), ('admin', 'secrets.manage'),
    ('finance', 'tenant.read'), ('finance', 'journal.read'), ('finance', 'journal.post'),
    ('finance', 'journal.reverse'), ('finance', 'accounts.manage'), ('finance', 'audit.read'),
    ('support', 'tenant.read'), ('support', 'users.read'), ('support', 'journal.read'),
    ('technician', 'tenant.read'),
    ('viewer', 'tenant.read'), ('viewer', 'journal.read');

CREATE TABLE isp.memberships (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    user_id uuid NOT NULL REFERENCES isp.users (id),
    role_key text NOT NULL REFERENCES isp.roles (key),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended')),
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid REFERENCES isp.users (id),
    PRIMARY KEY (tenant_id, user_id)
);
CREATE INDEX memberships_user_idx ON isp.memberships (user_id);

-- Sessions store only a SHA-256 hash of the token; the token itself lives in
-- an HttpOnly cookie. The active ISP must be one the user is a member of.
CREATE TABLE isp.sessions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    token_hash bytea NOT NULL UNIQUE CHECK (length(token_hash) = 32),
    user_id uuid NOT NULL REFERENCES isp.users (id),
    tenant_id uuid,
    mfa_verified boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    idle_expires_at timestamptz NOT NULL,
    absolute_expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    ip inet,
    user_agent text CHECK (length(user_agent) <= 512),
    FOREIGN KEY (tenant_id, user_id) REFERENCES isp.memberships (tenant_id, user_id),
    CHECK (idle_expires_at <= absolute_expires_at)
);
CREATE INDEX sessions_user_active_idx ON isp.sessions (user_id) WHERE revoked_at IS NULL;

-- Tenants: members see their own ISPs; platform staff manage all of them.
DROP POLICY tenant_read ON isp.tenants;
CREATE POLICY tenants_select ON isp.tenants FOR SELECT TO isp_app USING (
    id = isp.current_tenant_id()
    OR isp.is_platform_staff()
    OR EXISTS (
        SELECT 1 FROM isp.memberships m
        WHERE m.tenant_id = tenants.id AND m.user_id = isp.current_user_id() AND m.status = 'active'
    )
);
CREATE POLICY tenants_insert ON isp.tenants FOR INSERT TO isp_app
    WITH CHECK (isp.is_platform_staff());
CREATE POLICY tenants_update ON isp.tenants FOR UPDATE TO isp_app
    USING (isp.is_platform_staff()) WITH CHECK (isp.is_platform_staff());
GRANT INSERT (id, slug, display_name, status), UPDATE (display_name, status) ON isp.tenants TO isp_app;

-- Users: visible to themselves, to members of the active ISP, and to platform staff.
-- RLS is enabled but not forced: the table owner (isp_migrator) must bypass it
-- inside the SECURITY DEFINER credential functions below, which run before any
-- request context exists. isp_app is always subject to these policies.
ALTER TABLE isp.users ENABLE ROW LEVEL SECURITY;
CREATE POLICY users_select ON isp.users FOR SELECT TO isp_app USING (
    id = isp.current_user_id()
    OR isp.is_platform_staff()
    OR EXISTS (
        SELECT 1 FROM isp.memberships m
        WHERE m.user_id = users.id AND m.tenant_id = isp.current_tenant_id()
    )
);
CREATE POLICY users_insert ON isp.users FOR INSERT TO isp_app
    WITH CHECK (NOT is_platform_staff AND (isp.is_platform_staff() OR isp.current_tenant_id() IS NOT NULL));
CREATE POLICY users_update ON isp.users FOR UPDATE TO isp_app USING (
    id = isp.current_user_id()
    OR isp.is_platform_staff()
    OR EXISTS (
        SELECT 1 FROM isp.memberships m
        WHERE m.user_id = users.id AND m.tenant_id = isp.current_tenant_id()
    )
);
GRANT SELECT (id, email, display_name, status, is_platform_staff, mfa_enabled, locked_until, created_at)
    ON isp.users TO isp_app;
GRANT INSERT (id, email, display_name, password_hash) ON isp.users TO isp_app;
GRANT UPDATE (display_name, status, password_hash, password_changed_at, mfa_enabled, mfa_secret,
              failed_logins, locked_until, updated_at) ON isp.users TO isp_app;

-- Credential reads go through narrow SECURITY DEFINER functions, so the runtime
-- role can never SELECT password hashes or MFA secrets in bulk.
CREATE FUNCTION isp.auth_credentials(p_email text)
RETURNS TABLE (
    user_id uuid, password_hash text, status text, mfa_enabled boolean,
    failed_logins integer, locked_until timestamptz
)
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = pg_catalog, isp
AS $$
    SELECT id, password_hash, status, mfa_enabled, failed_logins, locked_until
    FROM isp.users
    WHERE email = lower(btrim(p_email))
$$;

CREATE FUNCTION isp.auth_mfa_secret(p_user_id uuid)
RETURNS bytea
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = pg_catalog, isp
AS $$
    SELECT mfa_secret FROM isp.users
    WHERE id = p_user_id AND p_user_id = isp.current_user_id()
$$;

CREATE FUNCTION isp.auth_record_login(p_user_id uuid, p_success boolean, p_max_failures integer, p_lock interval)
RETURNS void
LANGUAGE sql
SECURITY DEFINER
SET search_path = pg_catalog, isp
AS $$
    UPDATE isp.users SET
        failed_logins = CASE WHEN p_success THEN 0 ELSE failed_logins + 1 END,
        locked_until = CASE
            WHEN p_success THEN NULL
            WHEN failed_logins + 1 >= p_max_failures THEN now() + p_lock
            ELSE locked_until
        END,
        updated_at = now()
    WHERE id = p_user_id
$$;

REVOKE ALL ON FUNCTION isp.auth_credentials(text) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.auth_mfa_secret(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.auth_record_login(uuid, boolean, integer, interval) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.auth_credentials(text) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.auth_mfa_secret(uuid) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.auth_record_login(uuid, boolean, integer, interval) TO isp_app;

ALTER TABLE isp.memberships ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.memberships FORCE ROW LEVEL SECURITY;
CREATE POLICY memberships_select ON isp.memberships FOR SELECT TO isp_app USING (
    tenant_id = isp.current_tenant_id() OR user_id = isp.current_user_id() OR isp.is_platform_staff()
);
CREATE POLICY memberships_insert ON isp.memberships FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() OR isp.is_platform_staff());
CREATE POLICY memberships_update ON isp.memberships FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_platform_staff())
    WITH CHECK (tenant_id = isp.current_tenant_id() OR isp.is_platform_staff());
GRANT SELECT, INSERT ON isp.memberships TO isp_app;
GRANT UPDATE (role_key, status) ON isp.memberships TO isp_app;

GRANT SELECT ON isp.roles, isp.permissions, isp.role_permissions TO isp_app;

-- Sessions are read before any request context exists, so they are not
-- RLS-scoped; they hold only token hashes.
GRANT SELECT, INSERT ON isp.sessions TO isp_app;
GRANT UPDATE (tenant_id, mfa_verified, last_seen_at, idle_expires_at, revoked_at) ON isp.sessions TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (3);
