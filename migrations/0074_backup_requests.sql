-- "Back up now" from the platform health page. The API only records that a backup was asked for; it never
-- runs a dump and has no access to the database owner or the dumps. A small script on the server
-- (deploy/docker/backup-watch.sh, scheduled by the owner) picks the request up, runs backup.sh, and marks it
-- done or failed. Only a state and a size are ever recorded: no text from the script, no file names.

CREATE TABLE isp.backup_requests (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    requested_by uuid NOT NULL REFERENCES isp.users (id),
    requested_at timestamptz NOT NULL DEFAULT now(),
    state text NOT NULL DEFAULT 'requested' CHECK (state IN ('requested', 'running', 'done', 'failed')),
    started_at timestamptz,
    finished_at timestamptz,
    bytes bigint CHECK (bytes IS NULL OR bytes > 0)
);
CREATE INDEX backup_requests_recent_idx ON isp.backup_requests (requested_at DESC);
-- At most one request waiting or running at a time.
CREATE UNIQUE INDEX backup_requests_one_active ON isp.backup_requests ((true))
    WHERE state IN ('requested', 'running');

ALTER TABLE isp.backup_requests ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.backup_requests FORCE ROW LEVEL SECURITY;
CREATE POLICY backup_requests_all ON isp.backup_requests FOR ALL TO isp_app
    USING (isp.is_platform_staff()) WITH CHECK (isp.is_platform_staff());
GRANT SELECT, INSERT ON isp.backup_requests TO isp_app;
-- The only change the app may make: give up on a request nobody picked up (the server script is not running).
GRANT UPDATE (state, finished_at) ON isp.backup_requests TO isp_app;

CREATE FUNCTION isp.backup_requests_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, isp AS $$
BEGIN
    IF current_user = 'isp_app'
       AND NOT (OLD.state IN ('requested', 'running') AND NEW.state = 'failed') THEN
        RAISE EXCEPTION 'the app may only give up on a backup request' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER backup_requests_guard BEFORE UPDATE ON isp.backup_requests
FOR EACH ROW EXECUTE FUNCTION isp.backup_requests_guard();

INSERT INTO isp.schema_version(version) VALUES (74);
