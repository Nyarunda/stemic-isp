-- Database bootstrap: roles, schema ownership and connection rights.
--
-- Run by the database administrator (the container superuser locally, a
-- managed-database admin in production). Idempotent: safe to rerun, and it
-- upgrades a Phase 1A database in place (objects created by the admin are
-- handed to isp_migrator).
--
--   psql -v ON_ERROR_STOP=1 -v migrator_password=... -v app_password=... -f bootstrap.sql
--
-- Roles:
--   isp_migrator  owns the isp schema and runs migrations (isp-migrate). Not a superuser.
--   isp_app       runtime account for the API. Never a superuser, never BYPASSRLS,
--                 no DDL rights; only the grants each migration gives it.
\set ON_ERROR_STOP on

SELECT format('CREATE ROLE isp_migrator LOGIN PASSWORD %L', :'migrator_password')
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'isp_migrator') \gexec
SELECT format('CREATE ROLE isp_app LOGIN PASSWORD %L', :'app_password')
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'isp_app') \gexec

SELECT format('ALTER ROLE isp_migrator PASSWORD %L', :'migrator_password') \gexec
SELECT format('ALTER ROLE isp_app PASSWORD %L', :'app_password') \gexec

ALTER ROLE isp_migrator NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
ALTER ROLE isp_app NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
ALTER ROLE isp_migrator SET search_path = isp;
ALTER ROLE isp_app SET search_path = isp;

SELECT format('REVOKE CONNECT ON DATABASE %I FROM PUBLIC', current_database()) \gexec
SELECT format('GRANT CONNECT ON DATABASE %I TO isp_migrator, isp_app', current_database()) \gexec
REVOKE CREATE ON SCHEMA public FROM PUBLIC;

CREATE SCHEMA IF NOT EXISTS isp AUTHORIZATION isp_migrator;
ALTER SCHEMA isp OWNER TO isp_migrator;
REVOKE ALL ON SCHEMA isp FROM PUBLIC;
GRANT USAGE ON SCHEMA isp TO isp_app;

-- Upgrade path from Phase 1A: tables, views and functions created by the
-- admin account are handed to isp_migrator so migrations can alter them.
DO $$
DECLARE
    obj record;
BEGIN
    FOR obj IN
        SELECT c.relname, c.relkind
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'isp'
          AND c.relkind IN ('r', 'p', 'v', 'm')
          AND pg_get_userbyid(c.relowner) <> 'isp_migrator'
    LOOP
        EXECUTE format(
            'ALTER %s isp.%I OWNER TO isp_migrator',
            CASE obj.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' ELSE 'TABLE' END,
            obj.relname
        );
    END LOOP;

    FOR obj IN
        SELECT p.oid::regprocedure AS signature
        FROM pg_proc p
        JOIN pg_namespace n ON n.oid = p.pronamespace
        WHERE n.nspname = 'isp'
          AND pg_get_userbyid(p.proowner) <> 'isp_migrator'
    LOOP
        EXECUTE format('ALTER FUNCTION %s OWNER TO isp_migrator', obj.signature);
    END LOOP;
END
$$;

SELECT 'bootstrap complete' AS result;
