-- Password verification is intentionally outside a database transaction.
-- Lock and revalidate the exact credential snapshot before using its result.
-- A password reset, identifier change, suspension or concurrent password
-- change must not authorize a session using an older credential.
CREATE FUNCTION isp.auth_recheck_credentials(
    p_user uuid, p_kind text, p_value text, p_observed_hash text
) RETURNS TABLE (
    user_id uuid, password_hash text, status text, locked_until timestamptz,
    must_change_password boolean, password_expires_at timestamptz
)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
    SELECT u.id, u.password_hash, u.status, u.locked_until,
           u.must_change_password, u.password_expires_at
    FROM isp.users u
    WHERE u.id = p_user AND u.password_hash = p_observed_hash
      AND CASE p_kind
          WHEN 'email' THEN u.email = lower(btrim(p_value))
          WHEN 'phone' THEN u.phone = p_value
          WHEN 'username' THEN u.username = lower(btrim(p_value))
          ELSE false
      END
    FOR UPDATE OF u
$$;
REVOKE ALL ON FUNCTION isp.auth_recheck_credentials(uuid,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.auth_recheck_credentials(uuid,text,text,text) TO isp_app;

-- Replace the unguarded three-argument password-change function. The exact
-- hash which the application verified is part of the compare-and-set.
DROP FUNCTION isp.change_own_password(uuid,uuid,text);
CREATE FUNCTION isp.change_own_password(
    p_user uuid, p_session uuid, p_observed_hash text, p_hash text
) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF p_user IS DISTINCT FROM isp.current_user_id()
       OR p_hash IS NULL OR p_hash NOT LIKE '$argon2id$v=19$%' THEN
        RETURN false;
    END IF;

    -- Same user-row lock as login revalidation. Administrative password
    -- resets update this row before revoking sessions in their transaction.
    PERFORM 1 FROM isp.users
    WHERE id = p_user AND password_hash = p_observed_hash AND status = 'active'
      AND (locked_until IS NULL OR locked_until <= clock_timestamp())
      AND (NOT must_change_password OR password_expires_at > clock_timestamp())
    FOR UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;

    IF NOT EXISTS (
        SELECT 1 FROM isp.sessions s JOIN isp.users u ON u.id = s.user_id
        WHERE s.id = p_session AND u.id = p_user
          AND s.revoked_at IS NULL
          AND s.idle_expires_at > clock_timestamp()
          AND s.absolute_expires_at > clock_timestamp()
          AND (NOT u.mfa_enabled OR s.mfa_verified)
    ) THEN RETURN false; END IF;

    UPDATE isp.users SET password_hash = p_hash, password_changed_at = now(),
        must_change_password = false, password_expires_at = NULL,
        failed_logins = 0, locked_until = NULL, updated_at = now()
    WHERE id = p_user;
    UPDATE isp.sessions SET revoked_at = now()
    WHERE user_id = p_user AND id <> p_session AND revoked_at IS NULL;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION isp.change_own_password(uuid,uuid,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.change_own_password(uuid,uuid,text,text) TO isp_app;

-- Session authentication needs only the expiry, never the password hash.
GRANT SELECT (password_expires_at) ON isp.users TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (11);
