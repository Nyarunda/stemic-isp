-- Phase 1C: seal committed journal entries and separate MFA state.
-- Existing entries have NULL posting_xid and are already sealed.
ALTER TABLE isp.journal_entries
    ADD COLUMN posting_xid xid8,
    ADD COLUMN request_fingerprint bytea CHECK (request_fingerprint IS NULL OR octet_length(request_fingerprint) = 32);

CREATE FUNCTION isp.stamp_journal_entry() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    NEW.posting_xid := pg_current_xact_id();
    RETURN NEW;
END $$;
CREATE TRIGGER journal_entry_stamp BEFORE INSERT ON isp.journal_entries
FOR EACH ROW EXECUTE FUNCTION isp.stamp_journal_entry();

CREATE FUNCTION isp.reject_late_journal_line() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM isp.journal_entries e
        WHERE e.tenant_id = NEW.tenant_id AND e.id = NEW.entry_id
          AND e.posting_xid = pg_current_xact_id()
    ) THEN
        RAISE EXCEPTION 'journal lines must be inserted in the original posting transaction'
            USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER journal_line_sealed BEFORE INSERT ON isp.journal_lines
FOR EACH ROW EXECUTE FUNCTION isp.reject_late_journal_line();
REVOKE ALL ON FUNCTION isp.stamp_journal_entry() FROM PUBLIC;
REVOKE ALL ON FUNCTION isp.reject_late_journal_line() FROM PUBLIC;

ALTER TABLE isp.users
    ADD COLUMN mfa_failed_logins integer NOT NULL DEFAULT 0 CHECK (mfa_failed_logins >= 0),
    ADD COLUMN mfa_locked_until timestamptz,
    ADD COLUMN mfa_last_step bigint CHECK (mfa_last_step IS NULL OR mfa_last_step >= 0);
REVOKE UPDATE (display_name, status, password_hash, password_changed_at, mfa_enabled,
               failed_logins, locked_until) ON isp.users FROM isp_app;
DROP POLICY users_update ON isp.users;
CREATE POLICY users_update ON isp.users FOR UPDATE TO isp_app
    USING (id = isp.current_user_id() AND NOT mfa_enabled)
    WITH CHECK (id = isp.current_user_id() AND NOT mfa_enabled);

CREATE FUNCTION isp.auth_lock_mfa_user(p_user uuid) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
BEGIN
    IF p_user IS DISTINCT FROM isp.current_user_id() THEN RETURN false; END IF;
    PERFORM 1 FROM isp.users WHERE id = p_user AND status = 'active' FOR UPDATE;
    RETURN FOUND;
END $$;
REVOKE ALL ON FUNCTION isp.auth_lock_mfa_user(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.auth_lock_mfa_user(uuid) TO isp_app;

-- Called after the API has acquired the user's lock and checked the TOTP.
CREATE FUNCTION isp.auth_mfa_attempt(
    p_user uuid, p_step bigint, p_enable boolean, p_max_failures integer, p_lock interval
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_enabled boolean;
    v_locked timestamptz;
    v_failures integer;
    v_last_step bigint;
    v_now timestamptz := clock_timestamp();
BEGIN
    IF p_user IS DISTINCT FROM isp.current_user_id() OR p_max_failures < 1
       OR p_lock <= interval '0 seconds' THEN
        RETURN 'rejected';
    END IF;
    SELECT mfa_enabled, mfa_locked_until, mfa_failed_logins, mfa_last_step
      INTO v_enabled, v_locked, v_failures, v_last_step
      FROM isp.users WHERE id = p_user AND status = 'active' AND mfa_secret IS NOT NULL
      FOR UPDATE;
    IF NOT FOUND OR v_enabled = p_enable THEN RETURN 'rejected'; END IF;
    IF v_locked > v_now THEN RETURN 'locked'; END IF;
    IF p_step IS NOT NULL AND p_step >= 0 AND (v_last_step IS NULL OR p_step > v_last_step) THEN
        UPDATE isp.users SET mfa_last_step = p_step, mfa_failed_logins = 0,
            mfa_locked_until = NULL, mfa_enabled = true, updated_at = v_now WHERE id = p_user;
        RETURN 'accepted';
    END IF;
    IF v_locked IS NOT NULL THEN v_failures := 0; END IF;
    v_failures := least(v_failures::bigint + 1, p_max_failures)::integer;
    UPDATE isp.users SET mfa_failed_logins = v_failures,
        mfa_locked_until = CASE WHEN v_failures >= p_max_failures THEN v_now + p_lock ELSE NULL END,
        updated_at = v_now WHERE id = p_user;
    IF v_failures >= p_max_failures THEN RETURN 'locked'; END IF;
    RETURN 'rejected';
END $$;
REVOKE ALL ON FUNCTION isp.auth_mfa_attempt(uuid, bigint, boolean, integer, interval) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.auth_mfa_attempt(uuid, bigint, boolean, integer, interval) TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (8);
