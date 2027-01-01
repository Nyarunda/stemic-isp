-- Cheap revision check for the WireGuard agent's reader login: one number, not the whole peer list.
-- The agent re-checks the desired revision before every operation, so this must not return rows per peer.
CREATE FUNCTION isp.wg_reader_desired_revision() RETURNS bigint
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE v_revision bigint;
BEGIN
    IF session_user <> 'isp_wg_reader'
    THEN RAISE EXCEPTION 'WireGuard reader role required' USING ERRCODE='42501'; END IF;
    SELECT d.revision INTO STRICT v_revision
      FROM isp.wireguard_desired_revision d WHERE d.singleton;
    RETURN v_revision;
END
$$;
REVOKE ALL ON FUNCTION isp.wg_reader_desired_revision() FROM PUBLIC, isp_app;
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname='isp_wg_reader') THEN
        GRANT EXECUTE ON FUNCTION isp.wg_reader_desired_revision() TO isp_wg_reader;
    END IF;
END $$;

INSERT INTO isp.schema_version(version) VALUES (73);
