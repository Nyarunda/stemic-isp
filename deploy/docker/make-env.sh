#!/usr/bin/env bash
# Writes .env with random secrets. Run once, by you, on the server. Safe: refuses to overwrite.
#   BASE_DOMAIN=stemicbilling.net ACME_EMAIL=you@example.com ./make-env.sh
set -euo pipefail
cd "$(dirname "$0")"
: "${BASE_DOMAIN:?set BASE_DOMAIN, for example stemicbilling.net}"
: "${ACME_EMAIL:?set ACME_EMAIL (for certificate notices)}"
[ -e .env ] && { echo ".env already exists; not touching it." >&2; exit 1; }
rand() { openssl rand -base64 48 | tr -d '\n=+/' | cut -c1-"$1"; }
umask 077
cat > .env <<ENV
BASE_DOMAIN=${BASE_DOMAIN}
ACME_EMAIL=${ACME_EMAIL}
# Stemic holds ports 80 and 443 and gets its own certificates. To sit behind another proxy instead,
# use compose.behind-proxy.yaml here and set PROXY_NETWORK (see README.md).
COMPOSE_FILE=compose.yaml:compose.https.yaml
POSTGRES_PASSWORD=$(rand 32)
MIGRATOR_DB_PASSWORD=$(rand 32)
APP_DB_PASSWORD=$(rand 32)
ISP_MASTER_KEYS=1:$(openssl rand -base64 32)
RADIUS_AUTH_TOKEN=$(rand 48)
ENV
echo "Wrote .env (mode 600). Next: COPY the ISP_MASTER_KEYS line to a"
echo "safe place OFF this server. Without that key, saved router logins cannot be opened after a restore."
