#!/usr/bin/env bash
# Carries out "Back up now" requests made on the Platform health page. Schedule it every minute:
#   * * * * *  cd /opt/stemic/deploy/docker && ./backup-watch.sh >> /var/log/stemic-backup.log 2>&1
# It takes at most one waiting request, runs ./backup.sh (the same script as the nightly backup) and marks the
# request done or failed with nothing but a state and a size. It reads no text from the database and runs only
# that one fixed script, so a request cannot change what runs.
set -uo pipefail
cd "$(dirname "$0")"
exec 9>/tmp/stemic-backup-watch.lock
flock -n 9 || exit 0

sql() { docker compose exec -T db psql -U isp_owner -d isp -tA -v ON_ERROR_STOP=1 -c "$1"; }

id=$(sql "UPDATE isp.backup_requests SET state = 'running', started_at = now() \
           WHERE id = (SELECT id FROM isp.backup_requests WHERE state = 'requested' \
                        ORDER BY requested_at LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING id" 2>/dev/null | head -n 1) || exit 0
[[ "$id" =~ ^[0-9a-f-]{36}$ ]] || exit 0

if ./backup.sh; then
  bytes=$(cut -d' ' -f2 "${BACKUP_STATUS_DIR:-/var/lib/stemic-backup-status}/last-backup")
  [[ "$bytes" =~ ^[0-9]+$ ]] || bytes=0
  sql "UPDATE isp.backup_requests SET state = CASE WHEN $bytes > 0 THEN 'done' ELSE 'failed' END, \
         finished_at = now(), bytes = NULLIF($bytes, 0) WHERE id = '$id'" > /dev/null
else
  sql "UPDATE isp.backup_requests SET state = 'failed', finished_at = now() WHERE id = '$id'" > /dev/null
fi
