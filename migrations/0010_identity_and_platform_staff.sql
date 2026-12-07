-- Phase 1C.4: sign-in by email, mobile number or username; platform support
-- staff with per-person permissions; temporary passwords that must be changed.

-- Identifiers. Email becomes optional because support staff sign in with a
-- username they are given; every account keeps at least one identifier.
ALTER TABLE isp.users ALTER COLUMN email DROP NOT NULL;
ALTER TABLE isp.users
    ADD COLUMN phone text UNIQUE CHECK (phone ~ '^\+[1-9][0-9]{7,14}$'),
    ADD COLUMN username text UNIQUE CHECK (username ~ '^[a-z][a-z0-9._-]{2,31}$'),
    ADD COLUMN must_change_password boolean NOT NULL DEFAULT false,
    ADD COLUMN password_expires_at timestamptz,
    ADD CONSTRAINT users_has_identifier CHECK (email IS NOT NULL OR phone IS NOT NULL OR username IS NOT NULL),
    -- A temporary password always carries an expiry.
    ADD CONSTRAINT users_temporary_password_expires CHECK (NOT must_change_password OR password_expires_at IS NOT NULL);
GRANT SELECT (phone, username, must_change_password) ON isp.users TO isp_app;

-- Credentials by identifier kind. Same narrow shape as auth_credentials, plus
-- the temporary-password state.
CREATE FUNCTION isp.auth_credentials_by(p_kind text, p_value text)
RETURNS TABLE (
    user_id uuid, password_hash text, status text, mfa_enabled boolean,
    failed_logins integer, locked_until timestamptz,
    must_change_password boolean, password_expires_at timestamptz
)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT id, password_hash, status, mfa_enabled, failed_logins, locked_until,
           must_change_password, password_expires_at
    FROM isp.users
    WHERE CASE p_kind
        WHEN 'email' THEN email = lower(btrim(p_value))
        WHEN 'phone' THEN phone = p_value
        WHEN 'username' THEN username = lower(btrim(p_value))
        ELSE false
    END
$$;
REVOKE ALL ON FUNCTION isp.auth_credentials_by(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.auth_credentials_by(text, text) TO isp_app;

-- A signed-in user's valid session (the same rules as request authentication).
CREATE FUNCTION isp.session_is_valid(p_user uuid, p_session uuid) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT p_user = isp.current_user_id() AND EXISTS (
        SELECT 1 FROM isp.sessions s JOIN isp.users u ON u.id = s.user_id
        WHERE s.id = p_session AND u.id = p_user AND u.status = 'active'
          AND s.revoked_at IS NULL
          AND s.idle_expires_at > clock_timestamp() AND s.absolute_expires_at > clock_timestamp()
          AND (NOT u.mfa_enabled OR s.mfa_verified))
$$;

-- Own mobile number. 'taken' when another account uses it.
CREATE FUNCTION isp.set_own_phone(p_user uuid, p_session uuid, p_phone text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.session_is_valid(p_user, p_session) THEN RETURN 'invalid'; END IF;
    IF p_phone IS NOT NULL AND p_phone !~ '^\+[1-9][0-9]{7,14}$' THEN RETURN 'invalid'; END IF;
    IF p_phone IS NOT NULL AND EXISTS (SELECT 1 FROM isp.users WHERE phone = p_phone AND id <> p_user) THEN
        RETURN 'taken';
    END IF;
    UPDATE isp.users SET phone = p_phone, updated_at = now() WHERE id = p_user;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    RETURN 'ok';
EXCEPTION WHEN unique_violation OR check_violation THEN
    -- Removing the last identifier, or a concurrent claim of the number.
    RETURN 'taken';
END
$$;

-- Own password change. The caller has verified the current password with
-- Argon2 outside the database; this records the new hash, clears the
-- temporary state and ends the user's other sessions.
CREATE FUNCTION isp.change_own_password(p_user uuid, p_session uuid, p_hash text) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF p_hash NOT LIKE '$argon2id$v=19$%' THEN RETURN false; END IF;
    -- A session that must change its password has no MFA yet for new staff,
    -- so validity here does not require the MFA step for temporary passwords.
    IF p_user IS DISTINCT FROM isp.current_user_id() OR NOT EXISTS (
        SELECT 1 FROM isp.sessions s JOIN isp.users u ON u.id = s.user_id
        WHERE s.id = p_session AND u.id = p_user AND u.status = 'active'
          AND s.revoked_at IS NULL
          AND s.idle_expires_at > clock_timestamp() AND s.absolute_expires_at > clock_timestamp()
          AND (NOT u.mfa_enabled OR s.mfa_verified OR u.must_change_password))
    THEN
        RETURN false;
    END IF;
    UPDATE isp.users SET password_hash = p_hash, password_changed_at = now(),
        must_change_password = false, password_expires_at = NULL,
        failed_logins = 0, locked_until = NULL, updated_at = now()
    WHERE id = p_user;
    UPDATE isp.sessions SET revoked_at = now()
    WHERE user_id = p_user AND id <> p_session AND revoked_at IS NULL;
    RETURN true;
END
$$;

REVOKE ALL ON FUNCTION isp.session_is_valid(uuid, uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.set_own_phone(uuid, uuid, text) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.change_own_password(uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.session_is_valid(uuid, uuid) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.set_own_phone(uuid, uuid, text) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.change_own_password(uuid, uuid, text) TO isp_app;

-- Platform permissions: what each member of the platform team may do.
CREATE TABLE isp.platform_permissions (
    key text PRIMARY KEY CHECK (key ~ '^platform\.[a-z_]+\.[a-z_]+$'),
    description text NOT NULL
);
INSERT INTO isp.platform_permissions (key, description) VALUES
    ('platform.tenants.read', 'View ISPs, their status and member counts'),
    ('platform.tenants.manage', 'Create ISPs, manage owner invitations and recover owners'),
    ('platform.members.read', 'View the staff accounts and roles of an ISP'),
    ('platform.audit.read', 'View ISP and platform activity logs'),
    ('platform.transactions.read', 'View an ISP''s accounts and journal transactions'),
    ('platform.staff.manage', 'Create platform staff, assign permissions, reset passwords, suspend');

CREATE TABLE isp.platform_staff_permissions (
    user_id uuid NOT NULL REFERENCES isp.users(id),
    permission_key text NOT NULL REFERENCES isp.platform_permissions(key),
    granted_by uuid REFERENCES isp.users(id),
    granted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, permission_key)
);
ALTER TABLE isp.platform_permissions ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.platform_staff_permissions ENABLE ROW LEVEL SECURITY;
CREATE POLICY platform_permissions_read ON isp.platform_permissions FOR SELECT TO isp_app USING (true);
CREATE POLICY platform_staff_permissions_read ON isp.platform_staff_permissions FOR SELECT TO isp_app
    USING (user_id = isp.current_user_id() OR isp.is_platform_staff());
GRANT SELECT ON isp.platform_permissions, isp.platform_staff_permissions TO isp_app;

-- Existing platform staff (created by isp-migrate) are administrators.
INSERT INTO isp.platform_staff_permissions (user_id, permission_key)
SELECT u.id, p.key FROM isp.users u CROSS JOIN isp.platform_permissions p
WHERE u.is_platform_staff;

-- Whether the current request's user holds a platform permission, checked
-- against the grants table (not a request setting).
CREATE FUNCTION isp.has_platform_permission(p_key text) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT isp.is_platform_staff() AND EXISTS (
        SELECT 1 FROM isp.platform_staff_permissions g JOIN isp.users u ON u.id = g.user_id
        WHERE g.user_id = isp.current_user_id() AND g.permission_key = p_key
          AND u.is_platform_staff AND u.status = 'active')
$$;
REVOKE ALL ON FUNCTION isp.has_platform_permission(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.has_platform_permission(text) TO isp_app;

-- Support access to financial data and activity logs is enforced in the
-- database too: only staff granted the permission can read across ISPs.
-- The scalar subquery is evaluated once per query, not once per row.
CREATE POLICY accounts_platform_read ON isp.accounts FOR SELECT TO isp_app
    USING ((SELECT isp.has_platform_permission('platform.transactions.read')));
CREATE POLICY journal_entries_platform_read ON isp.journal_entries FOR SELECT TO isp_app
    USING ((SELECT isp.has_platform_permission('platform.transactions.read')));
CREATE POLICY journal_lines_platform_read ON isp.journal_lines FOR SELECT TO isp_app
    USING ((SELECT isp.has_platform_permission('platform.transactions.read')));
DROP POLICY audit_select ON isp.audit_log;
CREATE POLICY audit_select ON isp.audit_log FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR (SELECT isp.has_platform_permission('platform.audit.read')));

-- Staff administration. Each function re-checks, in the database, that the
-- caller is active platform staff with MFA and holds platform.staff.manage,
-- and that every permission granted is one the caller holds.
CREATE FUNCTION isp.platform_caller_may_manage_staff() RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT isp.has_platform_permission('platform.staff.manage') AND EXISTS (
        SELECT 1 FROM isp.users WHERE id = isp.current_user_id() AND mfa_enabled)
$$;

-- Staff changes are serialised, and at least one active staff manager must
-- remain (two managers cannot disable each other at the same moment).
CREATE FUNCTION isp.platform_staff_lock() RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT pg_advisory_xact_lock(hashtextextended('isp.platform_staff', 0))
$$;

CREATE FUNCTION isp.platform_assert_staff_manager_remains() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM isp.platform_staff_permissions g JOIN isp.users u ON u.id = g.user_id
        WHERE g.permission_key = 'platform.staff.manage' AND u.is_platform_staff AND u.status = 'active'
    ) THEN
        RAISE EXCEPTION 'at least one active staff manager must remain' USING ERRCODE = '23514';
    END IF;
END
$$;

CREATE FUNCTION isp.platform_create_staff(
    p_id uuid, p_username text, p_display_name text, p_hash text,
    p_expires timestamptz, p_permissions text[]
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE v_inserted uuid;
BEGIN
    IF NOT isp.platform_caller_may_manage_staff() THEN RETURN 'forbidden'; END IF;
    IF p_hash NOT LIKE '$argon2id$v=19$%' OR p_expires <= clock_timestamp()
       OR p_expires > clock_timestamp() + interval '7 days' THEN
        RETURN 'invalid';
    END IF;
    IF EXISTS (SELECT 1 FROM unnest(p_permissions) k
               WHERE NOT isp.has_platform_permission(k)) THEN
        RETURN 'forbidden';
    END IF;
    INSERT INTO isp.users (id, username, display_name, password_hash, is_platform_staff,
                           must_change_password, password_expires_at)
    VALUES (p_id, lower(btrim(p_username)), btrim(p_display_name), p_hash, true, true, p_expires)
    ON CONFLICT DO NOTHING RETURNING id INTO v_inserted;
    IF v_inserted IS NULL THEN RETURN 'taken'; END IF;
    INSERT INTO isp.platform_staff_permissions (user_id, permission_key, granted_by)
    SELECT p_id, k, isp.current_user_id() FROM unnest(p_permissions) k;
    RETURN 'created';
END
$$;

-- Replaces a staff member's permissions. Nobody changes their own grants, and
-- the last holder of platform.staff.manage cannot lose it.
CREATE FUNCTION isp.platform_set_staff_permissions(p_user uuid, p_permissions text[]) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.platform_caller_may_manage_staff() THEN RETURN 'forbidden'; END IF;
    IF p_user = isp.current_user_id() THEN RETURN 'self'; END IF;
    PERFORM isp.platform_staff_lock();
    PERFORM 1 FROM isp.users WHERE id = p_user AND is_platform_staff FOR UPDATE;
    IF NOT FOUND THEN RETURN 'not_found'; END IF;
    -- Both what is added and what is removed must be within the caller's own rights.
    IF EXISTS (
        SELECT 1 FROM (
            SELECT k FROM unnest(p_permissions) k
            UNION SELECT permission_key FROM isp.platform_staff_permissions WHERE user_id = p_user
        ) changed(k) WHERE NOT isp.has_platform_permission(changed.k)
    ) THEN
        RETURN 'forbidden';
    END IF;
    DELETE FROM isp.platform_staff_permissions WHERE user_id = p_user;
    INSERT INTO isp.platform_staff_permissions (user_id, permission_key, granted_by)
    SELECT DISTINCT p_user, k, isp.current_user_id() FROM unnest(p_permissions) k;
    PERFORM isp.platform_assert_staff_manager_remains();
    RETURN 'ok';
END
$$;

-- Suspends or reactivates a staff member; suspension ends their sessions.
CREATE FUNCTION isp.platform_set_staff_status(p_user uuid, p_status text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.platform_caller_may_manage_staff() THEN RETURN 'forbidden'; END IF;
    IF p_user = isp.current_user_id() THEN RETURN 'self'; END IF;
    IF p_status NOT IN ('active', 'disabled') THEN RETURN 'invalid'; END IF;
    PERFORM isp.platform_staff_lock();
    -- Cannot act on someone holding a permission the caller lacks.
    IF EXISTS (SELECT 1 FROM isp.platform_staff_permissions
               WHERE user_id = p_user AND NOT isp.has_platform_permission(permission_key)) THEN
        RETURN 'forbidden';
    END IF;
    UPDATE isp.users SET status = p_status, updated_at = now()
    WHERE id = p_user AND is_platform_staff;
    IF NOT FOUND THEN RETURN 'not_found'; END IF;
    IF p_status = 'disabled' THEN
        UPDATE isp.sessions SET revoked_at = now() WHERE user_id = p_user AND revoked_at IS NULL;
        PERFORM isp.platform_assert_staff_manager_remains();
    END IF;
    RETURN 'ok';
END
$$;

-- Issues a new temporary password (forgotten password, first login missed).
-- Clears MFA so the person enrols again with the new credential, and ends
-- their sessions.
CREATE FUNCTION isp.platform_reset_staff_password(p_user uuid, p_hash text, p_expires timestamptz) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.platform_caller_may_manage_staff() THEN RETURN 'forbidden'; END IF;
    IF p_user = isp.current_user_id() THEN RETURN 'self'; END IF;
    IF p_hash NOT LIKE '$argon2id$v=19$%' OR p_expires <= clock_timestamp()
       OR p_expires > clock_timestamp() + interval '7 days' THEN
        RETURN 'invalid';
    END IF;
    IF EXISTS (SELECT 1 FROM isp.platform_staff_permissions
               WHERE user_id = p_user AND NOT isp.has_platform_permission(permission_key)) THEN
        RETURN 'forbidden';
    END IF;
    UPDATE isp.users SET password_hash = p_hash, password_changed_at = now(),
        must_change_password = true, password_expires_at = p_expires,
        mfa_enabled = false, mfa_secret = NULL, mfa_failed_logins = 0, mfa_locked_until = NULL,
        mfa_last_step = NULL,
        failed_logins = 0, locked_until = NULL, updated_at = now()
    WHERE id = p_user AND is_platform_staff;
    IF NOT FOUND THEN RETURN 'not_found'; END IF;
    UPDATE isp.sessions SET revoked_at = now() WHERE user_id = p_user AND revoked_at IS NULL;
    RETURN 'ok';
END
$$;

REVOKE ALL ON FUNCTION isp.platform_caller_may_manage_staff() FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_staff_lock() FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_assert_staff_manager_remains() FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_create_staff(uuid, text, text, text, timestamptz, text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_set_staff_permissions(uuid, text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_set_staff_status(uuid, text) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.platform_reset_staff_password(uuid, text, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.platform_create_staff(uuid, text, text, text, timestamptz, text[]) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.platform_set_staff_permissions(uuid, text[]) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.platform_set_staff_status(uuid, text) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.platform_reset_staff_password(uuid, text, timestamptz) TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (10);
