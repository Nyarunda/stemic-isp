#!/usr/bin/env bash
# Restore a backup into a NEW, EMPTY database so it can be checked before anything is switched over.
# It refuses to touch a database that already has tables, so it cannot overwrite live data.
# Usage: ./restore-database.sh /path/stemic-<stamp>.dump postgres://.../stemic_restore_check
set -euo pipefail
dump="${1:?path to .dump}"; target="${2:?URL of an empty database}"
sha256sum -c "$dump.sha256"
existing="$(psql "$target" -Atc "select count(*) from information_schema.tables where table_schema not in ('pg_catalog','information_schema')")"
if [ "$existing" != "0" ]; then echo "refusing: target is not empty ($existing tables)" >&2; exit 1; fi
pg_restore --no-owner --exit-on-error --dbname "$target" "$dump"
echo "restored. newest schema version:"
psql "$target" -Atc "select max(version) from isp.schema_version"
echo "next: run the checks in docs/operations.md before using this database"
