-- Phase 1C.2: invitation lifecycle; token material is never readable by isp_app.
CREATE TABLE isp.invitations (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL REFERENCES isp.tenants(id),
    email text NOT NULL CHECK (email = lower(btrim(email)) AND length(email) <= 254
        AND email ~ '^[^@[:space:]]+@[^@[:space:]]+\.[^@[:space:]]+$'),
    display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 200),
    role_key text NOT NULL REFERENCES isp.roles(key),
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    issued_by uuid NOT NULL REFERENCES isp.users(id),
    issued_as_platform boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    accepted_at timestamptz,
    accepted_by uuid REFERENCES isp.users(id),
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '7 days'),
    CHECK ((accepted_at IS NULL) = (accepted_by IS NULL)),
    CHECK (accepted_at IS NULL OR revoked_at IS NULL)
);
CREATE INDEX invitations_tenant_created_idx ON isp.invitations(tenant_id, created_at DESC);
CREATE UNIQUE INDEX invitations_pending_email_idx ON isp.invitations(tenant_id, email)
    WHERE accepted_at IS NULL AND revoked_at IS NULL;

-- Like the global identity credential functions, the owner may look up one
-- invitation by its secret digest. The runtime role cannot SELECT that digest.
ALTER TABLE isp.invitations ENABLE ROW LEVEL SECURITY;
CREATE POLICY invitations_select ON isp.invitations FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_platform_staff());
CREATE POLICY invitations_insert ON isp.invitations FOR INSERT TO isp_app
    WITH CHECK ((tenant_id = isp.current_tenant_id() OR isp.is_platform_staff())
                AND issued_by = isp.current_user_id()
                AND issued_as_platform = isp.is_platform_staff()
                AND accepted_at IS NULL AND accepted_by IS NULL AND revoked_at IS NULL);
CREATE POLICY invitations_revoke ON isp.invitations FOR UPDATE TO isp_app
    USING ((tenant_id = isp.current_tenant_id() OR isp.is_platform_staff())
           AND accepted_at IS NULL AND revoked_at IS NULL)
    WITH CHECK (tenant_id = isp.current_tenant_id() OR isp.is_platform_staff());

GRANT SELECT (id, tenant_id, email, display_name, role_key, issued_by, issued_as_platform,
              created_at, expires_at, revoked_at, accepted_at, accepted_by)
    ON isp.invitations TO isp_app;
GRANT INSERT (id, tenant_id, email, display_name, role_key, token_hash, issued_by, issued_as_platform, expires_at)
    ON isp.invitations TO isp_app;
GRANT UPDATE (revoked_at) ON isp.invitations TO isp_app;

-- Look up a bearer token without revealing whether the email already exists.
-- The caller must then acquire the tenant mutation lock before locking the row.
CREATE FUNCTION isp.invitation_tenant(p_hash bytea) RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT tenant_id FROM isp.invitations
    WHERE token_hash = p_hash AND accepted_at IS NULL AND revoked_at IS NULL
      AND expires_at > statement_timestamp()
$$;

CREATE FUNCTION isp.invitation_lock(p_hash bytea)
RETURNS TABLE (id uuid, tenant_id uuid, email text, display_name text,
               role_key text, issued_by uuid, issued_as_platform boolean)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT i.id, i.tenant_id, i.email, i.display_name, i.role_key, i.issued_by, i.issued_as_platform
    FROM isp.invitations i JOIN isp.users u ON u.id = i.issued_by
    WHERE i.token_hash = p_hash AND i.tenant_id = isp.current_tenant_id()
      AND i.accepted_at IS NULL AND i.revoked_at IS NULL
      AND i.expires_at > clock_timestamp()
      AND u.status = 'active'
      AND (NOT i.issued_as_platform OR (u.is_platform_staff AND u.mfa_enabled))
    FOR UPDATE OF i
$$;

-- No raw invitation digest is returned by either function. Consumption is
-- bound to the authenticated or newly registered user and the invited email.
-- Membership insertion and consumption must commit in the same transaction.
CREATE FUNCTION isp.invitation_consume(p_hash bytea, p_user uuid) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF p_user IS DISTINCT FROM isp.current_user_id() THEN RETURN false; END IF;
    UPDATE isp.invitations i SET accepted_at = clock_timestamp(), accepted_by = p_user
    FROM isp.users u
    WHERE i.token_hash = p_hash AND i.tenant_id = isp.current_tenant_id()
      AND i.accepted_at IS NULL AND i.revoked_at IS NULL
      AND i.expires_at > clock_timestamp()
      AND u.id = p_user AND u.email = i.email AND u.status = 'active';
    RETURN FOUND;
END
$$;

REVOKE ALL ON FUNCTION isp.invitation_tenant(bytea) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.invitation_lock(bytea) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.invitation_consume(bytea, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.invitation_tenant(bytea) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.invitation_lock(bytea) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.invitation_consume(bytea, uuid) TO isp_app;

CREATE POLICY invitation_tenant_migrator_select ON isp.tenants
    FOR SELECT TO isp_migrator USING (id = isp.current_tenant_id());

CREATE FUNCTION isp.invitation_preview(p_hash bytea)
RETURNS TABLE (tenant_name text, email text, role text, expires_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $
    SELECT t.display_name, i.email, i.role_key, i.expires_at
    FROM isp.invitations i JOIN isp.tenants t ON t.id=i.tenant_id
    WHERE i.token_hash=p_hash AND i.tenant_id=isp.current_tenant_id()
      AND i.accepted_at IS NULL AND i.revoked_at IS NULL
      AND i.expires_at > statement_timestamp() AND t.status='active'
$;
REVOKE ALL ON FUNCTION isp.invitation_preview(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.invitation_preview(bytea) TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (9);
