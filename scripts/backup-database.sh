#!/usr/bin/env bash
# Take a compressed, checksummed backup of the platform database.
# Not run by the platform and never run against production by Claude. You schedule it.
# Needs: pg_dump, sha256sum. The password comes from PGPASSWORD or ~/.pgpass, never from this file.
# Usage: DATABASE_URL=postgres://... BACKUP_DIR=/var/backups/stemic ./backup-database.sh
set -euo pipefail
: "${DATABASE_URL:?set DATABASE_URL (without a password; use ~/.pgpass)}"
: "${BACKUP_DIR:?set BACKUP_DIR}"
umask 077
mkdir -p "$BACKUP_DIR"
stamp="$(date -u +%Y%m%dT%H%M%SZ)"
out="$BACKUP_DIR/stemic-$stamp.dump"
pg_dump --format=custom --no-owner --dbname "$DATABASE_URL" --file "$out"
sha256sum "$out" > "$out.sha256"
# Prove the file can be read back before calling it a backup.
pg_restore --list "$out" > /dev/null
echo "backup written: $out"
# Keep 14 days; copy a recent file OFF this machine as well (see docs/operations.md).
find "$BACKUP_DIR" -name 'stemic-*.dump*' -mtime +14 -delete
