#!/usr/bin/env bash
set -euo pipefail

# Docker entrypoint hook: runs once, on an empty data volume. Creates the
# migrator and application roles and the isp schema. Schema migrations are
# applied afterwards by `cargo run -p isp-api --bin isp-migrate`, which also
# upgrades existing Phase 1A databases.
BOOTSTRAP="${BOOTSTRAP_SQL:-/platform-bootstrap/bootstrap.sql}"

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
  -v migrator_password="$MIGRATOR_DB_PASSWORD" \
  -v app_password="$APP_DB_PASSWORD" \
  -f "$BOOTSTRAP"
