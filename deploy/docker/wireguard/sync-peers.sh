#!/bin/bash
# Makes the server's WireGuard peers match the routers registered in Stemic. Run by a timer (below); nobody
# edits wg0.conf per router. It only READS the list from the database and only ever touches peers on wg0.
#   - A peer is added or updated only if its key and address pass strict checks (a /32 inside 100.96.0.0/16,
#     never .0.0, .0.1 or .255.255). Anything else in the database is ignored and logged.
#   - If the database cannot be read, nothing is changed (a failed read never removes peers).
set -uo pipefail
IFACE="${WG_IFACE:-wg0}"
DB_CONTAINER="${STEMIC_DB_CONTAINER:-stemic-db-1}"
log() { logger -t stemic-wg-sync -- "$*"; echo "$*"; }

ip link show "$IFACE" >/dev/null 2>&1 || { log "interface $IFACE is not up; nothing done"; exit 0; }
rows=$(docker exec "$DB_CONTAINER" psql -U isp_owner -d isp -At -F ' ' \
  -c "SELECT encode(public_key,'base64'), host(tunnel_ip) FROM isp.wireguard_peers WHERE revoked_at IS NULL ORDER BY tunnel_ip" 2>/dev/null) \
  || { log "could not read the router list; no peers changed"; exit 1; }

declare -A want
while read -r key addr; do
  [ -z "${key:-}" ] && continue
  if [[ "$key" =~ ^[A-Za-z0-9+/]{43}=$ ]] && [[ "$addr" =~ ^100\.96\.([0-9]{1,3})\.([0-9]{1,3})$ ]] \
     && [ "${BASH_REMATCH[1]}" -le 255 ] && [ "${BASH_REMATCH[2]}" -le 255 ] \
     && [ "$addr" != "100.96.0.0" ] && [ "$addr" != "100.96.0.1" ] && [ "$addr" != "100.96.255.255" ]; then
    want["$key"]="$addr"
  else
    log "ignored a peer entry that failed the checks"
  fi
done <<< "$rows"

added=0; removed=0
for key in "${!want[@]}"; do
  current=$(wg show "$IFACE" allowed-ips 2>/dev/null | awk -v k="$key" '$1==k {print $2}')
  if [ "$current" != "${want[$key]}/32" ]; then
    wg set "$IFACE" peer "$key" allowed-ips "${want[$key]}/32" && added=$((added+1))
  fi
done
for key in $(wg show "$IFACE" peers); do
  if [ -z "${want[$key]+x}" ]; then
    wg set "$IFACE" peer "$key" remove && removed=$((removed+1))
  fi
done
[ "$added" -gt 0 ] || [ "$removed" -gt 0 ] && log "peers added or changed: $added, removed: $removed"
exit 0
