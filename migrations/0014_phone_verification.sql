-- Phase 1C.5: mobile number verification by SMS code.
--
-- The platform records whether a user's mobile number was confirmed. Codes
-- are never stored: only a SHA-256 hash bound to the user and the number
-- (computed by the API), valid for a few minutes, with a bounded number of
-- attempts. The table is reachable only through the SECURITY DEFINER
-- functions below; the application role cannot read or write it directly.

ALTER TABLE isp.users ADD COLUMN phone_verified_at timestamptz;
GRANT SELECT (phone_verified_at) ON isp.users TO isp_app;

CREATE TABLE isp.phone_verification_codes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES isp.users(id) ON DELETE CASCADE,
    phone text NOT NULL CHECK (phone ~ '^\+[1-9][0-9]{7,14}$'),
    code_hash bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 10),
    used_at timestamptz,
    CHECK (expires_at > created_at)
);
CREATE INDEX phone_verification_codes_user_idx
    ON isp.phone_verification_codes (user_id, created_at DESC);
ALTER TABLE isp.phone_verification_codes ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON isp.phone_verification_codes FROM PUBLIC;
REVOKE ALL ON isp.phone_verification_codes FROM isp_app;

-- Issues a code for the caller's own unverified number. Returns 'ok',
-- 'invalid' (no valid session), 'no_phone', 'verified', 'too_soon' (one a
-- minute) or 'limit' (five an hour). Earlier unused codes stop working.
CREATE FUNCTION isp.phone_code_issue(p_user uuid, p_session uuid, p_hash bytea, p_ttl_minutes integer)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_phone text;
    v_verified timestamptz;
BEGIN
    IF NOT isp.session_is_valid(p_user, p_session) THEN RETURN 'invalid'; END IF;
    IF p_hash IS NULL OR octet_length(p_hash) <> 32
       OR p_ttl_minutes IS NULL OR p_ttl_minutes NOT BETWEEN 1 AND 30 THEN
        RETURN 'invalid';
    END IF;
    SELECT phone, phone_verified_at INTO v_phone, v_verified
      FROM isp.users WHERE id = p_user FOR UPDATE;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    IF v_phone IS NULL THEN RETURN 'no_phone'; END IF;
    IF v_verified IS NOT NULL THEN RETURN 'verified'; END IF;
    IF EXISTS (SELECT 1 FROM isp.phone_verification_codes
                WHERE user_id = p_user AND created_at > clock_timestamp() - interval '60 seconds') THEN
        RETURN 'too_soon';
    END IF;
    IF (SELECT count(*) FROM isp.phone_verification_codes
         WHERE user_id = p_user AND created_at > clock_timestamp() - interval '1 hour') >= 5 THEN
        RETURN 'limit';
    END IF;
    UPDATE isp.phone_verification_codes SET used_at = clock_timestamp()
     WHERE user_id = p_user AND used_at IS NULL;
    INSERT INTO isp.phone_verification_codes (user_id, phone, code_hash, expires_at)
    VALUES (p_user, v_phone, p_hash, clock_timestamp() + make_interval(mins => p_ttl_minutes));
    RETURN 'ok';
END
$$;

-- Checks a code. Returns 'ok' (the number is now verified), 'invalid' (no
-- valid session), 'none' (no live code for the current number), 'expired',
-- 'locked' (five wrong attempts) or 'wrong'. Every attempt is counted, so
-- the caller must commit even when the answer is not 'ok'.
CREATE FUNCTION isp.phone_code_verify(p_user uuid, p_session uuid, p_hash bytea)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_code isp.phone_verification_codes%ROWTYPE;
    v_phone text;
BEGIN
    IF NOT isp.session_is_valid(p_user, p_session) THEN RETURN 'invalid'; END IF;
    IF p_hash IS NULL OR octet_length(p_hash) <> 32 THEN RETURN 'invalid'; END IF;
    SELECT phone INTO v_phone FROM isp.users WHERE id = p_user FOR UPDATE;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    SELECT * INTO v_code FROM isp.phone_verification_codes
     WHERE user_id = p_user AND used_at IS NULL
     ORDER BY created_at DESC LIMIT 1 FOR UPDATE;
    IF NOT FOUND THEN RETURN 'none'; END IF;
    IF v_phone IS DISTINCT FROM v_code.phone THEN
        UPDATE isp.phone_verification_codes SET used_at = clock_timestamp() WHERE id = v_code.id;
        RETURN 'none';
    END IF;
    IF v_code.expires_at <= clock_timestamp() THEN
        UPDATE isp.phone_verification_codes SET used_at = clock_timestamp() WHERE id = v_code.id;
        RETURN 'expired';
    END IF;
    IF v_code.attempts >= 5 THEN RETURN 'locked'; END IF;
    UPDATE isp.phone_verification_codes SET attempts = attempts + 1 WHERE id = v_code.id;
    IF v_code.code_hash <> p_hash THEN
        RETURN CASE WHEN v_code.attempts + 1 >= 5 THEN 'locked' ELSE 'wrong' END;
    END IF;
    UPDATE isp.phone_verification_codes SET used_at = clock_timestamp() WHERE id = v_code.id;
    UPDATE isp.users SET phone_verified_at = clock_timestamp(), updated_at = now() WHERE id = p_user;
    RETURN 'ok';
END
$$;

REVOKE ALL ON FUNCTION isp.phone_code_issue(uuid, uuid, bytea, integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.phone_code_verify(uuid, uuid, bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.phone_code_issue(uuid, uuid, bytea, integer) TO isp_app;
GRANT EXECUTE ON FUNCTION isp.phone_code_verify(uuid, uuid, bytea) TO isp_app;

-- Changing or removing the number removes its verification and cancels any
-- code sent to the old number. Same rules as before otherwise.
CREATE OR REPLACE FUNCTION isp.set_own_phone(p_user uuid, p_session uuid, p_phone text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT isp.session_is_valid(p_user, p_session) THEN RETURN 'invalid'; END IF;
    IF p_phone IS NOT NULL AND p_phone !~ '^\+[1-9][0-9]{7,14}$' THEN RETURN 'invalid'; END IF;
    IF p_phone IS NOT NULL AND EXISTS (SELECT 1 FROM isp.users WHERE phone = p_phone AND id <> p_user) THEN
        RETURN 'taken';
    END IF;
    UPDATE isp.users
       SET phone = p_phone,
           phone_verified_at = CASE WHEN phone IS NOT DISTINCT FROM p_phone THEN phone_verified_at ELSE NULL END,
           updated_at = now()
     WHERE id = p_user;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    UPDATE isp.phone_verification_codes SET used_at = clock_timestamp()
     WHERE user_id = p_user AND used_at IS NULL AND phone IS DISTINCT FROM p_phone;
    RETURN 'ok';
EXCEPTION WHEN unique_violation OR check_violation THEN
    -- Removing the last identifier, or a concurrent claim of the number.
    RETURN 'taken';
END
$$;

INSERT INTO isp.schema_version (version) VALUES (14);
