#!/usr/bin/env bash
# One-command setup of a Stemic ISP pilot server (Ubuntu 22.04 / 24.04, run as root).
# Written for you to read and run yourself. It has not been run by anyone yet, so read it first.
#
#   sudo DOMAIN=isp.example.com EMAIL=you@example.com bash pilot-setup.sh
#
# What it does: installs PostgreSQL 16 / nginx / Rust / Node, creates the database and its two
# restricted accounts, writes /etc/stemic/stemic.env (mode 0600, random secrets), builds the code,
# applies migrations, installs a systemd service for the API, puts nginx with HTTPS in front,
# and takes the first backup. It does NOT install FreeRADIUS, touch any router, or enable live M-Pesa.
# Safe to re-run: existing secrets and the database are kept.
set -euo pipefail

# Separate addresses (optional): ADMIN_HOST=admin.stemic.net SUPPORT_HOST=support.stemic.net
#   BASE_DOMAINS=stemic.net,stemic.com,stemic.cloud   (ISPs get <name>.<one of these>)
# They only take effect once the host-routing change (docs/host-routing.md) is deployed.
ADMIN_HOST="${ADMIN_HOST:-}"; SUPPORT_HOST="${SUPPORT_HOST:-}"; BASE_DOMAINS="${BASE_DOMAINS:-}"
DOMAIN="${DOMAIN:-$ADMIN_HOST}"
: "${DOMAIN:?set DOMAIN, or ADMIN_HOST (a name already pointing at this server)}"
: "${EMAIL:?set EMAIL (for the HTTPS certificate)}"
REPO="${REPO:-https://github.com/Nyarunda/stemic-isp}"
BRANCH="${BRANCH:-main}"
APP_DIR=/opt/stemic
ENV_DIR=/etc/stemic
ENV_FILE=$ENV_DIR/stemic.env
BACKUP_DIR=/var/backups/stemic
[ "$(id -u)" = 0 ] || { echo "run as root (sudo)"; exit 1; }

say() { printf '\n== %s\n' "$*"; }
rand() { openssl rand -base64 "$1" | tr -d '\n=+/' | cut -c1-"$2"; }

say "1/9 Packages"
export DEBIAN_FRONTEND=noninteractive
apt-get update -y
apt-get install -y postgresql postgresql-contrib nginx certbot python3-certbot-nginx \
  git curl build-essential pkg-config libssl-dev openssl ca-certificates ufw
# The frontend needs Node 22.12+ (or 24+); install Node 22 when node is missing or older.
node_ok() { command -v node >/dev/null && node -e 'const [a,b]=process.versions.node.split(".").map(Number);process.exit((a===22&&b>=12)||a>=24?0:1)'; }
node_ok || { curl -fsSL https://deb.nodesource.com/setup_22.x | bash -; apt-get install -y nodejs; }
node_ok || { echo "Node 22.12+ is required for the frontend build" >&2; exit 1; }
id stemic >/dev/null 2>&1 || useradd --system --create-home --home-dir "$APP_DIR" --shell /usr/sbin/nologin stemic
if ! sudo -u stemic bash -c 'test -x "$HOME/.cargo/bin/cargo"'; then
  sudo -u stemic bash -c 'curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal'
fi

say "2/9 Code"
if [ -d "$APP_DIR/src/.git" ]; then
  sudo -u stemic git -C "$APP_DIR/src" fetch origin "$BRANCH"
  sudo -u stemic git -C "$APP_DIR/src" checkout "$BRANCH"
  sudo -u stemic git -C "$APP_DIR/src" reset --hard "origin/$BRANCH"
else
  sudo -u stemic git clone --branch "$BRANCH" "$REPO" "$APP_DIR/src"
fi

say "3/9 Secrets and settings (kept if the file exists)"
mkdir -p "$ENV_DIR"; chmod 750 "$ENV_DIR"; chown root:stemic "$ENV_DIR"
if [ ! -f "$ENV_FILE" ]; then
  APP_PW="$(rand 32 32)"; MIG_PW="$(rand 32 32)"
  MASTER_KEY="$(openssl rand -base64 32)"
  umask 077
  cat > "$ENV_FILE" <<ENV
DATABASE_URL=postgres://isp_app:${APP_PW}@127.0.0.1:5432/stemic
MIGRATION_DATABASE_URL=postgres://isp_migrator:${MIG_PW}@127.0.0.1:5432/stemic
ISP_MASTER_KEYS=1:${MASTER_KEY}
ISP_ACTIVE_MASTER_KEY=1
API_BIND=127.0.0.1:8787
APP_ORIGIN=https://${DOMAIN}
ADMIN_HOST=${ADMIN_HOST}
SUPPORT_HOST=${SUPPORT_HOST}
ISP_BASE_DOMAINS=${BASE_DOMAINS}
COOKIE_SECURE=true
PORTAL_MOCK_PAYMENTS=false
TRUSTED_PROXIES=127.0.0.1, ::1
RADIUS_AUTH_TOKEN=$(rand 48 48)
# Instant disconnects stay OFF until a router has a saved target and you have tested it:
# RADIUS_DISCONNECT_WORKER=1
ENV
  chown root:stemic "$ENV_FILE"; chmod 640 "$ENV_FILE"
  # Passwords for the database accounts are the same ones written above.
  echo "$APP_PW" > /root/.stemic_app_pw; echo "$MIG_PW" > /root/.stemic_mig_pw; chmod 600 /root/.stemic_*_pw
fi
set -a; . "$ENV_FILE"; set +a

say "4/9 Database"
sudo -u postgres psql -tAc "SELECT 1 FROM pg_database WHERE datname='stemic'" | grep -q 1 \
  || sudo -u postgres createdb stemic
APP_PW="$(sed -n 's#^DATABASE_URL=postgres://isp_app:\([^@]*\)@.*#\1#p' "$ENV_FILE")"
MIG_PW="$(sed -n 's#^MIGRATION_DATABASE_URL=postgres://isp_migrator:\([^@]*\)@.*#\1#p' "$ENV_FILE")"
sudo -u postgres psql -v ON_ERROR_STOP=1 -d stemic -v migrator_password="$MIG_PW" -v app_password="$APP_PW" \
  -f "$APP_DIR/src/infrastructure/postgres/bootstrap.sql"

say "5/9 Build (takes several minutes)"
sudo -u stemic bash -c "cd $APP_DIR/src && . \$HOME/.cargo/env && cargo build --release --bin isp-api --bin isp-migrate"
sudo -u stemic bash -c "cd $APP_DIR/src/frontend && npm ci && npm run build"

say "6/9 Migrations"
sudo -u stemic bash -c "set -a; . $ENV_FILE; set +a; cd $APP_DIR/src && ./target/release/isp-migrate"

say "7/9 API service"
cat > /etc/systemd/system/stemic-api.service <<UNIT
[Unit]
Description=Stemic ISP API
After=network.target postgresql.service
[Service]
User=stemic
EnvironmentFile=$ENV_FILE
WorkingDirectory=$APP_DIR/src
ExecStart=$APP_DIR/src/target/release/isp-api
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now stemic-api
sleep 3
systemctl is-active --quiet stemic-api || { journalctl -u stemic-api -n 30 --no-pager; exit 1; }

say "8/9 nginx and HTTPS"
SERVER_NAMES="$DOMAIN"
[ -n "$SUPPORT_HOST" ] && SERVER_NAMES="$SERVER_NAMES $SUPPORT_HOST"
CERT_NAMES=(-d "$DOMAIN"); [ -n "$SUPPORT_HOST" ] && CERT_NAMES+=(-d "$SUPPORT_HOST")
for base in ${BASE_DOMAINS//,/ }; do SERVER_NAMES="$SERVER_NAMES *.$base"; done
cat > /etc/nginx/sites-available/stemic <<NGINX
server {
    listen 80;
    server_name ${SERVER_NAMES};
    root ${APP_DIR}/src/frontend/dist;
    index index.html;
    add_header X-Content-Type-Options nosniff always;
    add_header X-Frame-Options DENY always;
    add_header Referrer-Policy same-origin always;
    add_header Content-Security-Policy "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'" always;
    location /api/ {
        proxy_pass http://127.0.0.1:8787;
        proxy_set_header Host \$host;
        proxy_set_header X-Forwarded-For \$remote_addr;
        proxy_set_header X-Forwarded-Proto \$scheme;
        client_max_body_size 1m;
    }
    location / { try_files \$uri /index.html; }
}
NGINX
ln -sf /etc/nginx/sites-available/stemic /etc/nginx/sites-enabled/stemic
rm -f /etc/nginx/sites-enabled/default
nginx -t && systemctl reload nginx
certbot --nginx "${CERT_NAMES[@]}" -m "$EMAIL" --agree-tos --no-eff-email --redirect -n
ufw allow OpenSSH >/dev/null; ufw allow 'Nginx Full' >/dev/null; ufw --force enable >/dev/null

say "9/9 First backup and daily schedule"
mkdir -p "$BACKUP_DIR"; chown postgres:postgres "$BACKUP_DIR"; chmod 700 "$BACKUP_DIR"
# The backup password goes in the postgres user's ~/.pgpass (mode 600), not on the cron line.
PG_HOME="$(getent passwd postgres | cut -d: -f6)"
PGPASS="$PG_HOME/.pgpass"
touch "$PGPASS"; grep -v '^127.0.0.1:5432:stemic:isp_migrator:' "$PGPASS" > "$PGPASS.new" || true
printf '127.0.0.1:5432:stemic:isp_migrator:%s\n' "$MIG_PW" >> "$PGPASS.new"
mv "$PGPASS.new" "$PGPASS"; chown postgres:postgres "$PGPASS"; chmod 600 "$PGPASS"
cat > /etc/cron.d/stemic-backup <<CRON
17 2 * * * postgres DATABASE_URL=postgres://isp_migrator@127.0.0.1:5432/stemic BACKUP_DIR=$BACKUP_DIR bash $APP_DIR/src/scripts/backup-database.sh >> /var/log/stemic-backup.log 2>&1
CRON
sudo -u postgres env DATABASE_URL=postgres://isp_migrator@127.0.0.1:5432/stemic BACKUP_DIR="$BACKUP_DIR" \
  bash "$APP_DIR/src/scripts/backup-database.sh"

cat <<DONE

DONE. Next, by hand:
 1. Create the first platform administrator. Type a strong password when asked (it is not shown or saved in history):
      read -rs -p "Admin password: " ISP_ADMIN_PASSWORD; echo; export ISP_ADMIN_PASSWORD
      sudo -E -u stemic bash -c 'set -a; . $ENV_FILE; set +a; cd $APP_DIR/src && ./target/release/isp-migrate create-platform-admin --email $EMAIL --name "Your Name"'
      unset ISP_ADMIN_PASSWORD
    Then sign in and set up two-step sign-in when asked.
 2. Open https://${DOMAIN}/login and then Platform health. Cookies, HTTPS, trusted proxies and RADIUS should read OK.
 3. Copy the newest file in $BACKUP_DIR to another machine, and rehearse the restore (docs/operations.md).
 4. Install FreeRADIUS from infrastructure/freeradius/ and follow docs/pilot-runbook.md.
 4b. ISP addresses (only if BASE_DOMAINS was set): every ISP address (oxywifi.stemic.net, ...) needs a
    wildcard DNS record (*.stemic.net -> this server) and a wildcard certificate, which Let's Encrypt only
    issues through a DNS challenge. For each base domain, using your DNS provider's certbot plugin
    (cloudflare, route53, ...) or by hand:
      certbot certonly --manual --preferred-challenges dns -d "*.stemic.net" -m $EMAIL --agree-tos
    Then add a second nginx server block for "*.stemic.net" listening on 443 with that certificate, the
    same location blocks as /etc/nginx/sites-available/stemic, and reload nginx. Platform staff then give
    each ISP its name on the ISP page (Web addresses).
 5. The RADIUS token is in $ENV_FILE (RADIUS_AUTH_TOKEN). Keep that file private. Back up the master key
    (ISP_MASTER_KEYS) somewhere separate and offline: without it stored router logins cannot be opened.
Updating later: re-run this script. It keeps your secrets, pulls the branch, rebuilds and migrates.
DONE
