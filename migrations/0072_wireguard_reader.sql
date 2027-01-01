-- Read-only desired-state source for the WireGuard agent (docs/wg-agent-build-plan.md, slice 3).
-- One function, callable only by the dedicated login isp_wg_reader, which has no table access.
-- It returns one consistent snapshot: the desired revision and peer count on every row so a
-- truncated result is detectable; an empty desired set is one row with no key and no address.
CREATE FUNCTION isp.wg_reader_desired_snapshot()
RETURNS TABLE (revision bigint, peer_count bigint, public_key bytea, tunnel_ip inet)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE v_revision bigint; v_count bigint;
BEGIN
    IF session_user <> 'isp_wg_reader'
    THEN RAISE EXCEPTION 'WireGuard reader role required' USING ERRCODE='42501'; END IF;
    SELECT d.revision INTO STRICT v_revision
      FROM isp.wireguard_desired_revision d WHERE d.singleton;
    SELECT count(*) INTO v_count FROM isp.wireguard_desired_peers();
    IF v_count > 65533 THEN RAISE EXCEPTION 'desired snapshot too large'; END IF;
    IF v_count = 0 THEN
        RETURN QUERY SELECT v_revision, 0::bigint, NULL::bytea, NULL::inet;
    ELSE
        RETURN QUERY SELECT v_revision, v_count, w.public_key, w.tunnel_ip
          FROM isp.wireguard_desired_peers() w ORDER BY w.public_key;
    END IF;
END
$$;
REVOKE ALL ON FUNCTION isp.wg_reader_desired_snapshot() FROM PUBLIC, isp_app;
-- The login is created by the owner outside migrations; grant only if it exists.
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname='isp_wg_reader') THEN
        GRANT EXECUTE ON FUNCTION isp.wg_reader_desired_snapshot() TO isp_wg_reader;
    END IF;
END $$;

INSERT INTO isp.schema_version(version) VALUES (72);
