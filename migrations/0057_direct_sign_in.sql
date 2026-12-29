-- Sign-in details handed over directly: an ISP owner or staff member gets a username (and optionally a
-- mobile number and email) plus a temporary password that must be changed at first sign-in. Many ISPs do not
-- use email, so email is never required. Each function re-checks the caller in the database.

-- Accounts created this way belong to one ISP, which may reset their password. An account that signs in
-- to more than one ISP, or that was created by an invitation, is never reset by an ISP.
ALTER TABLE isp.users ADD COLUMN managed_by_tenant uuid REFERENCES isp.tenants (id);
CREATE INDEX users_managed_by_tenant_idx ON isp.users (managed_by_tenant) WHERE managed_by_tenant IS NOT NULL;
GRANT SELECT (managed_by_tenant) ON isp.users TO isp_app;

-- Rank of the current user in the current ISP when they are active, in an active ISP, satisfy the role's
-- MFA rule and hold the permission; NULL otherwise.
CREATE FUNCTION isp.tenant_actor_rank(p_permission text) RETURNS integer
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT r.rank
    FROM isp.memberships m
    JOIN isp.users u ON u.id = m.user_id
    JOIN isp.tenants t ON t.id = m.tenant_id
    JOIN isp.roles r ON r.key = m.role_key
    JOIN isp.role_permissions rp ON rp.role_key = r.key
    WHERE m.tenant_id = isp.current_tenant_id() AND m.user_id = isp.current_user_id()
      AND m.status = 'active' AND u.status = 'active' AND t.status = 'active'
      AND (NOT r.requires_mfa OR u.mfa_enabled)
      AND rp.permission_key = p_permission
$$;

-- An ISP's staff (users.manage) creates a member with a temporary password.
CREATE FUNCTION isp.tenant_create_member_direct(
    p_id uuid, p_username text, p_phone text, p_email text, p_display_name text,
    p_hash text, p_expires timestamptz, p_role text
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_rank integer;
    v_target integer;
    v_inserted uuid;
BEGIN
    IF isp.current_tenant_id() IS NULL THEN RETURN 'forbidden'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(isp.current_tenant_id()::text, 1937011369));
    v_rank := isp.tenant_actor_rank('users.manage');
    IF v_rank IS NULL THEN RETURN 'forbidden'; END IF;
    SELECT rank INTO v_target FROM isp.roles WHERE key = p_role;
    IF v_target IS NULL THEN RETURN 'invalid'; END IF;
    IF v_target > v_rank THEN RETURN 'forbidden'; END IF;
    IF p_hash NOT LIKE '$argon2id$v=19$%' OR p_expires <= clock_timestamp()
       OR p_expires > clock_timestamp() + interval '7 days' THEN
        RETURN 'invalid';
    END IF;
    INSERT INTO isp.users (id, username, phone, email, display_name, password_hash,
                           must_change_password, password_expires_at, managed_by_tenant)
    VALUES (p_id, lower(btrim(p_username)), p_phone, lower(btrim(p_email)), btrim(p_display_name),
            p_hash, true, p_expires, isp.current_tenant_id())
    ON CONFLICT DO NOTHING RETURNING id INTO v_inserted;
    IF v_inserted IS NULL THEN RETURN 'taken'; END IF;
    INSERT INTO isp.memberships (tenant_id, user_id, role_key, created_by)
    VALUES (isp.current_tenant_id(), p_id, p_role, isp.current_user_id());
    RETURN 'created';
END
$$;

-- An ISP's staff resets the password of a member that ISP created. Never their own, never someone ranked
-- above them, never an account that is shared with another ISP or that signs in on its own.
CREATE FUNCTION isp.tenant_reset_member_password(p_user uuid, p_hash text, p_expires timestamptz) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_rank integer;
    v_target integer;
BEGIN
    IF isp.current_tenant_id() IS NULL THEN RETURN 'forbidden'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(isp.current_tenant_id()::text, 1937011369));
    v_rank := isp.tenant_actor_rank('users.manage');
    IF v_rank IS NULL THEN RETURN 'forbidden'; END IF;
    IF p_user = isp.current_user_id() THEN RETURN 'self'; END IF;
    IF p_hash NOT LIKE '$argon2id$v=19$%' OR p_expires <= clock_timestamp()
       OR p_expires > clock_timestamp() + interval '7 days' THEN
        RETURN 'invalid';
    END IF;
    SELECT r.rank INTO v_target
    FROM isp.memberships m JOIN isp.roles r ON r.key = m.role_key
    WHERE m.tenant_id = isp.current_tenant_id() AND m.user_id = p_user;
    IF v_target IS NULL THEN RETURN 'not_found'; END IF;
    IF v_target > v_rank THEN RETURN 'forbidden'; END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.users WHERE id = p_user AND NOT is_platform_staff
                   AND managed_by_tenant = isp.current_tenant_id())
       OR (SELECT count(*) FROM isp.memberships WHERE user_id = p_user) <> 1 THEN
        RETURN 'unmanaged';
    END IF;
    UPDATE isp.users SET password_hash = p_hash, password_changed_at = now(),
        must_change_password = true, password_expires_at = p_expires,
        mfa_enabled = false, mfa_secret = NULL, mfa_failed_logins = 0, mfa_locked_until = NULL,
        mfa_last_step = NULL, failed_logins = 0, locked_until = NULL, updated_at = now()
    WHERE id = p_user;
    UPDATE isp.sessions SET revoked_at = now() WHERE user_id = p_user AND revoked_at IS NULL;
    RETURN 'ok';
END
$$;

-- Platform support gives a new or ownerless ISP its first owner a sign-in, instead of an email invitation.
CREATE FUNCTION isp.platform_create_owner_direct_inner(
    p_tenant uuid, p_id uuid, p_username text, p_phone text, p_email text, p_display_name text,
    p_hash text, p_expires timestamptz
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE v_inserted uuid;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM isp.tenants WHERE id = p_tenant AND status IN ('pending_owner', 'active')) THEN
        RETURN 'not_found';
    END IF;
    IF EXISTS (SELECT 1 FROM isp.memberships m JOIN isp.users u ON u.id = m.user_id
               WHERE m.tenant_id = p_tenant AND m.role_key = 'owner'
                 AND m.status = 'active' AND u.status = 'active') THEN
        RETURN 'has_owner';
    END IF;
    IF p_hash NOT LIKE '$argon2id$v=19$%' OR p_expires <= clock_timestamp()
       OR p_expires > clock_timestamp() + interval '7 days' THEN
        RETURN 'invalid';
    END IF;
    INSERT INTO isp.users (id, username, phone, email, display_name, password_hash,
                           must_change_password, password_expires_at, managed_by_tenant)
    VALUES (p_id, lower(btrim(p_username)), p_phone, lower(btrim(p_email)), btrim(p_display_name),
            p_hash, true, p_expires, p_tenant)
    ON CONFLICT DO NOTHING RETURNING id INTO v_inserted;
    IF v_inserted IS NULL THEN RETURN 'taken'; END IF;
    INSERT INTO isp.memberships (tenant_id, user_id, role_key, created_by)
    VALUES (p_tenant, p_id, 'owner', isp.current_user_id());
    UPDATE isp.tenants SET status = 'active' WHERE id = p_tenant AND status = 'pending_owner';
    -- Any invitation still open for this ISP's owner is replaced by this sign-in.
    UPDATE isp.invitations SET revoked_at = clock_timestamp()
    WHERE tenant_id = p_tenant AND issued_as_platform AND accepted_at IS NULL AND revoked_at IS NULL;
    RETURN 'created';
END
$$;


CREATE FUNCTION isp.platform_create_owner_direct(
    p_tenant uuid, p_id uuid, p_username text, p_phone text, p_email text, p_display_name text,
    p_hash text, p_expires timestamptz
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_inserted uuid;
    v_previous text := pg_catalog.current_setting('app.tenant_id', true);
    v_result text;
BEGIN
    IF NOT (isp.has_platform_permission('platform.tenants.manage')
            AND EXISTS (SELECT 1 FROM isp.users WHERE id = isp.current_user_id() AND mfa_enabled)) THEN
        RETURN 'forbidden';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(p_tenant::text, 1937011369));
    -- The tables written below only let this function in for the ISP in context; the caller has already
    -- been checked as platform staff, so the context is set to this one ISP and put back afterwards.
    PERFORM pg_catalog.set_config('app.tenant_id', p_tenant::text, true);
    v_result := isp.platform_create_owner_direct_inner(p_tenant, p_id, p_username, p_phone, p_email,
                                                       p_display_name, p_hash, p_expires);
    PERFORM pg_catalog.set_config('app.tenant_id', coalesce(v_previous, ''), true);
    RETURN v_result;
END
$$;

REVOKE ALL ON FUNCTION isp.platform_create_owner_direct_inner(uuid, uuid, text, text, text, text, text, timestamptz) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.tenant_actor_rank(text) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.tenant_create_member_direct(uuid, text, text, text, text, text, timestamptz, text) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.tenant_reset_member_password(uuid, text, timestamptz) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_create_owner_direct(uuid, uuid, text, text, text, text, text, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.tenant_actor_rank(text) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.tenant_create_member_direct(uuid, text, text, text, text, text, timestamptz, text) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.tenant_reset_member_password(uuid, text, timestamptz) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.platform_create_owner_direct(uuid, uuid, text, text, text, text, text, timestamptz) TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (57);
