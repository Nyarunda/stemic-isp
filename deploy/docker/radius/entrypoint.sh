#!/bin/sh
# Refuse to start on a bad configuration or a missing token, instead of running half-configured.
set -eu
[ "${#RADIUS_AUTH_TOKEN}" -ge 32 ] || { echo "RADIUS_AUTH_TOKEN must be at least 32 characters" >&2; exit 1; }
[ -f /etc/freeradius/3.0/clients.conf ] || { echo "clients.conf is missing (see deploy/docker/README.md)" >&2; exit 1; }
freeradius -C -lstdout >/dev/null || { echo "FreeRADIUS configuration check failed; run: docker compose run --rm radius freeradius -CX" >&2; exit 1; }
exec freeradius -f -lstdout
