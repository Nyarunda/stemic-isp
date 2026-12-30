#!/usr/bin/env bash
# Daily database backup for the Docker setup: compressed dump, checksum, proof it can be read back.
# You schedule it, for example:  17 2 * * *  cd /opt/stemic/deploy/docker && ./backup.sh >> /var/log/stemic-backup.log 2>&1
# Copy a recent dump OFF this server as well (see docs/operations.md). Keeps 14 days here.
set -euo pipefail
cd "$(dirname "$0")"
BACKUP_DIR="${BACKUP_DIR:-/var/backups/stemic}"
umask 077
mkdir -p "$BACKUP_DIR"
out="$BACKUP_DIR/stemic-$(date -u +%Y%m%dT%H%M%SZ).dump"
docker compose exec -T db pg_dump -U isp_owner --format=custom --no-owner isp > "$out"
sha256sum "$out" > "$out.sha256"
docker compose exec -T db pg_restore --list < "$out" > /dev/null
echo "backup written: $out"
find "$BACKUP_DIR" -name 'stemic-*.dump*' -mtime +14 -delete
