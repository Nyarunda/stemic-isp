-- Phase 1C.2: invitation lifecycle; token material is never readable by isp_app.
ALTER TABLE isp.tenants DROP CONSTRAINT tenants_status_check;
ALTER TABLE isp.tenants ADD CONSTRAINT tenants_status_check
    CHECK (status IN ('active','paused','closed','pending_owner'));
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
    expiry_audited_at timestamptz,
    delivery_status text NOT NULL DEFAULT 'pending'
        CHECK (delivery_status IN ('pending','development','queued','failed')),
    delivery_attempted_at timestamptz,
    accepted_at timestamptz,
    accepted_by uuid REFERENCES isp.users(id),
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '7 days'),
    CHECK ((accepted_at IS NULL) = (accepted_by IS NULL)),
    CHECK (accepted_at IS NULL OR revoked_at IS NULL)
);
CREATE INDEX invitations_tenant_created_idx ON isp.invitations(tenant_id, created_at DESC);
CREATE UNIQUE INDEX invitations_pending_email_idx ON isp.invitations(tenant_id, email)
    WHERE accepted_at IS NULL AND revoked_at IS NULL;
CREATE UNIQUE INDEX invitations_pending_owner_idx ON isp.invitations(tenant_id)
    WHERE issued_as_platform AND accepted_at IS NULL AND revoked_at IS NULL;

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
              created_at, expires_at, revoked_at, accepted_at, accepted_by, delivery_status, delivery_attempted_at)
    ON isp.invitations TO isp_app;
GRANT INSERT (id, tenant_id, email, display_name, role_key, token_hash, issued_by, issued_as_platform, expires_at)
    ON isp.invitations TO isp_app;
GRANT UPDATE (revoked_at, delivery_status, delivery_attempted_at) ON isp.invitations TO isp_app;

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

-- Runtime identity and membership INSERT now require a valid invitation.
-- The migration owner bypasses users RLS but not forced membership RLS.
REVOKE INSERT (id, email, display_name, password_hash) ON isp.users FROM isp_app;
REVOKE INSERT ON isp.memberships FROM isp_app;
CREATE POLICY invitation_membership_select ON isp.memberships
    FOR SELECT TO isp_migrator USING (tenant_id = isp.current_tenant_id());
CREATE POLICY invitation_membership_insert ON isp.memberships
    FOR INSERT TO isp_migrator WITH CHECK (tenant_id = isp.current_tenant_id());

-- Caller uses the same tenant advisory lock as membership administration.
-- The database independently verifies the invitation, issuer and recipient.
-- No user or membership is left behind on an exception.
CREATE FUNCTION isp.invitation_finish(
    p_hash bytea, p_user uuid, p_session uuid, p_password_hash text
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_inv isp.invitations%ROWTYPE;
    v_inserted uuid;
BEGIN
    IF p_user IS DISTINCT FROM isp.current_user_id() OR isp.current_tenant_id() IS NULL THEN
        RETURN 'invalid';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(isp.current_tenant_id()::text, 1937011369));
    SELECT * INTO v_inv FROM isp.invitations
    WHERE token_hash=p_hash AND tenant_id=isp.current_tenant_id()
      AND revoked_at IS NULL AND accepted_at IS NULL AND expires_at > clock_timestamp()
    FOR UPDATE;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    -- Owner invitations serve new ISPs (pending_owner) and recovery of an
    -- active ISP that has lost its last active owner.
    IF NOT EXISTS (SELECT 1 FROM isp.tenants WHERE id=v_inv.tenant_id
                   AND (status='active' OR (v_inv.issued_as_platform AND status='pending_owner'))) THEN
        RETURN 'invalid';
    END IF;
    IF v_inv.issued_as_platform THEN
        IF v_inv.role_key <> 'owner'
           OR EXISTS (SELECT 1 FROM isp.memberships m JOIN isp.users u ON u.id=m.user_id
                      WHERE m.tenant_id=v_inv.tenant_id AND m.role_key='owner'
                        AND m.status='active' AND u.status='active')
           OR NOT EXISTS (SELECT 1 FROM isp.users WHERE id=v_inv.issued_by
                          AND status='active' AND is_platform_staff AND mfa_enabled) THEN
            RETURN 'invalid';
        END IF;
    ELSE
        IF NOT EXISTS (
            SELECT 1 FROM isp.memberships m
            JOIN isp.users u ON u.id=m.user_id
            JOIN isp.roles actor ON actor.key=m.role_key
            JOIN isp.roles target ON target.key=v_inv.role_key
            JOIN isp.role_permissions p ON p.role_key=actor.key
            WHERE m.tenant_id=v_inv.tenant_id AND m.user_id=v_inv.issued_by
              AND m.status='active' AND u.status='active'
              AND (NOT actor.requires_mfa OR u.mfa_enabled)
              AND actor.rank >= target.rank AND p.permission_key='users.manage'
        ) THEN RETURN 'invalid'; END IF;
    END IF;

    IF p_password_hash IS NOT NULL THEN
        IF p_session IS NOT NULL OR p_password_hash NOT LIKE '$argon2id$v=19$%' THEN
            RETURN 'invalid';
        END IF;
        INSERT INTO isp.users(id,email,display_name,password_hash)
        VALUES (p_user,v_inv.email,v_inv.display_name,p_password_hash)
        ON CONFLICT DO NOTHING RETURNING id INTO v_inserted;
        IF v_inserted IS NULL THEN RETURN 'existing_account'; END IF;
    ELSE
        IF NOT EXISTS (
            SELECT 1 FROM isp.users u JOIN isp.sessions s ON s.user_id=u.id
            WHERE u.id=p_user AND u.email=v_inv.email AND u.status='active'
              AND s.id=p_session AND s.revoked_at IS NULL
              AND s.idle_expires_at > clock_timestamp()
              AND s.absolute_expires_at > clock_timestamp()
              AND (NOT u.mfa_enabled OR s.mfa_verified)
        ) THEN RETURN 'invalid'; END IF;
    END IF;

    INSERT INTO isp.memberships(tenant_id,user_id,role_key,created_by)
    VALUES (v_inv.tenant_id,p_user,v_inv.role_key,v_inv.issued_by)
    ON CONFLICT DO NOTHING RETURNING user_id INTO v_inserted;
    IF v_inserted IS NULL THEN
        IF p_password_hash IS NOT NULL THEN
            RAISE EXCEPTION 'invitation membership conflict' USING ERRCODE='23505';
        END IF;
        RETURN 'membership_exists';
    END IF;
    UPDATE isp.invitations SET accepted_at=clock_timestamp(), accepted_by=p_user
    WHERE id=v_inv.id AND expires_at > clock_timestamp();
    IF NOT FOUND THEN
        RAISE EXCEPTION 'invitation expired during acceptance' USING ERRCODE='23514';
    END IF;
    IF v_inv.issued_as_platform THEN
        -- No-op when recovering an ISP that is already active.
        UPDATE isp.tenants SET status='active' WHERE id=v_inv.tenant_id AND status='pending_owner';
    END IF;
    RETURN 'accepted';
END
$$;

REVOKE ALL ON FUNCTION isp.invitation_tenant(bytea) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.invitation_lock(bytea) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.invitation_finish(bytea,uuid,uuid,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.invitation_tenant(bytea) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.invitation_lock(bytea) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.invitation_finish(bytea,uuid,uuid,text) TO isp_app;

CREATE POLICY invitation_tenant_migrator_select ON isp.tenants
    FOR SELECT TO isp_migrator USING (id = isp.current_tenant_id());
CREATE POLICY invitation_tenant_migrator_activate ON isp.tenants
    FOR UPDATE TO isp_migrator
    USING (id = isp.current_tenant_id() AND status='pending_owner')
    WITH CHECK (id = isp.current_tenant_id() AND status='active');

CREATE FUNCTION isp.invitation_preview(p_hash bytea)
RETURNS TABLE (tenant_name text, email text, role text, expires_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT t.display_name, i.email, i.role_key, i.expires_at
    FROM isp.invitations i JOIN isp.tenants t ON t.id=i.tenant_id
    WHERE i.token_hash=p_hash AND i.tenant_id=isp.current_tenant_id()
      AND i.accepted_at IS NULL AND i.revoked_at IS NULL
      AND i.expires_at > statement_timestamp()
      AND (t.status='active' OR (i.issued_as_platform AND t.status='pending_owner'))
$$;
REVOKE ALL ON FUNCTION isp.invitation_preview(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.invitation_preview(bytea) TO isp_app;

-- Bounded expiry auditing. Expired tokens already fail immediately; this
-- records lifecycle history without revoking them (resend can rotate them).
CREATE INDEX invitations_expiry_idx ON isp.invitations(expires_at)
    WHERE accepted_at IS NULL AND expiry_audited_at IS NULL;

CREATE FUNCTION isp.audit_expired_invitations() RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE n bigint;
BEGIN
    WITH due AS (
        SELECT id FROM isp.invitations
        WHERE accepted_at IS NULL AND expiry_audited_at IS NULL
          AND expires_at <= clock_timestamp()
          AND (revoked_at IS NULL OR revoked_at >= expires_at)
        ORDER BY expires_at LIMIT 100 FOR UPDATE SKIP LOCKED
    ), marked AS (
        UPDATE isp.invitations i SET expiry_audited_at=clock_timestamp()
        FROM due WHERE i.id=due.id RETURNING i.id,i.tenant_id
    )
    INSERT INTO isp.audit_log(tenant_id,action,outcome,target_type,target_id)
    SELECT tenant_id,'invitations.expire','success','invitation',id::text FROM marked;
    GET DIAGNOSTICS n = ROW_COUNT;
    RETURN n;
END
$$;
REVOKE ALL ON FUNCTION isp.audit_expired_invitations() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.audit_expired_invitations() TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (9);
