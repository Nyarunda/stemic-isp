#!/usr/bin/env bash
set -euo pipefail

# Runs once, on an empty data volume (Docker entrypoint), or from CI with
# PGHOST/PGPASSWORD and MIGRATIONS_DIR set. Not an upgrade runner for an
# existing database: a migration runner arrives in the next increment.
MIGRATIONS_DIR="${MIGRATIONS_DIR:-/platform-migrations}"

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
  --set=app_password="$APP_DB_PASSWORD" <<'SQL'
CREATE ROLE isp_app LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD :'app_password';
REVOKE CONNECT ON DATABASE isp FROM PUBLIC;
GRANT CONNECT ON DATABASE isp TO isp_app;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
SQL

# Apply every migration in filename order (0001_, 0002_, ...).
shopt -s nullglob
migrations=("$MIGRATIONS_DIR"/[0-9][0-9][0-9][0-9]_*.sql)
if [ "${#migrations[@]}" -eq 0 ]; then
  echo "No migrations found in $MIGRATIONS_DIR" >&2
  exit 1
fi
for migration in "${migrations[@]}"; do
  echo "Applying $(basename "$migration")"
  psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" -f "$migration"
done
