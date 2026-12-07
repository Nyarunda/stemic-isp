#!/usr/bin/env bash
# Disposable PostgreSQL and TLS lab for the WireGuard agent's database lock.
#
# Starts throw-away PostgreSQL servers on 127.0.0.1 (and a Unix socket inside
# a private temporary directory), runs the lock and TLS cases from the
# approved design (docs/phase-3d2b2-lock-adapter-design.md), prints PASS or
# FAIL for each and removes everything on exit.
#
# Isolation: it never reads DATABASE_URL or any PG* variable, never connects
# to anything but its own servers, needs no network, uses no real credentials
# or routers, and refuses to run as root. It does not touch WireGuard,
# firewalls or MikroTik.
#
# What it proves: the SQL the agent runs (taken from the Rust source, so the
# two cannot drift) behaves as designed on a real server, and a server with
# TLS configured as documented is accepted or refused by a verifying client
# (libpq verify-full) in the right cases. The Rust client's own TLS behaviour
# (rustls through SQLx) is exercised by the ignored lab tests in the agent
# crate, not here.
#
# Usage:  scripts/lab/pg-lock-lab.sh            (newest PostgreSQL found)
#         PG_BIN=/usr/lib/postgresql/16/bin scripts/lab/pg-lock-lab.sh
set -euo pipefail

if [ "$(id -u)" -eq 0 ]; then
  echo "refusing to run as root: PostgreSQL will not start, and the lab must not hold privileges" >&2
  exit 2
fi
for name in $(env | sed -n 's/^\(PG[A-Z]*\)=.*/\1/p'); do unset "$name"; done
unset DATABASE_URL MIGRATION_DATABASE_URL TEST_DATABASE_URL 2>/dev/null || true

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
SOURCE="$REPO/backend/wg-agent/src/postgres_lock.rs"

if [ -z "${PG_BIN:-}" ]; then
  PG_BIN="$(ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1 || true)"
fi
[ -x "${PG_BIN:-/nonexistent}/initdb" ] || { echo "PostgreSQL binaries not found; set PG_BIN" >&2; exit 2; }
command -v openssl >/dev/null || { echo "openssl is required" >&2; exit 2; }
export PATH="$PG_BIN:$PATH"
PG_VERSION="$(postgres --version | sed 's/[^0-9]*\([0-9][0-9]*\).*/\1/')"

LAB="$(mktemp -d /tmp/stemic-pg-lab.XXXXXX)"
PORT="${LAB_PORT:-$((55000 + RANDOM % 2000))}"
STANDBY_PORT=$((PORT + 1))
K1=1398163271 # 0x53545747, GATEWAY_LOCK_KEY.0
K2=1          # GATEWAY_LOCK_KEY.1
PASS=0
FAIL=0

cleanup() {
  jobs -p | xargs -r kill 2>/dev/null || true
  for dir in "$LAB/standby" "$LAB/primary"; do
    [ -f "$dir/postmaster.pid" ] && pg_ctl -D "$dir" -m immediate stop >/dev/null 2>&1 || true
  done
  rm -rf "$LAB"
}
trap cleanup EXIT

ok() { PASS=$((PASS + 1)); echo "PASS  $1"; }
bad() { FAIL=$((FAIL + 1)); echo "FAIL  $1"; }
expect() { # expect "<name>" "<expected>" "<actual>"
  if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (expected '$2', got '$3')"; fi
}

sql() { # sql <port> <statement...>  (one statement, tuples only)
  local port="$1"; shift
  psql -X -qAt -h 127.0.0.1 -p "$port" -U postgres -d postgres -v ON_ERROR_STOP=1 -c "$*"
}

wait_for() { # wait_for <seconds> <command...>
  local limit="$1"; shift
  local end=$((SECONDS + limit))
  while [ "$SECONDS" -lt "$end" ]; do
    if "$@"; then return 0; fi
    sleep 0.1
  done
  return 1
}

lock_holders() { # count of agent-pair locks (objsubid 2) on the primary
  sql "$PORT" "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND objsubid=2 AND classid=$K1 AND objid=$K2"
}
lock_pid() {
  sql "$PORT" "SELECT pid FROM pg_locks WHERE locktype='advisory' AND objsubid=2 AND classid=$K1 AND objid=$K2 AND granted LIMIT 1"
}
is_held() { [ "$(lock_holders)" != "0" ]; }
is_free() { [ "$(lock_holders)" = "0" ]; }
try_lock() { # one-shot session; its lock ends with the session
  sql "$PORT" "SELECT pg_try_advisory_lock($K1::int4, $K2::int4)"
}

# ---- servers --------------------------------------------------------------

echo "== PostgreSQL $PG_VERSION lab on 127.0.0.1:$PORT (workdir $LAB)"
initdb -D "$LAB/primary" -U postgres -A trust >/dev/null
cat >>"$LAB/primary/postgresql.conf" <<EOF
listen_addresses = '127.0.0.1'
port = $PORT
unix_socket_directories = '$LAB'
wal_level = replica
max_wal_senders = 4
EOF
pg_ctl -D "$LAB/primary" -l "$LAB/primary.log" -w start >/dev/null

# ---- 1. contention, termination, key spaces -------------------------------

hold() { # hold a lock in a background session for up to a minute
  psql -X -qAt -h 127.0.0.1 -p "$PORT" -U postgres -d postgres \
    -c "SELECT pg_try_advisory_lock($K1::int4, $K2::int4)" -c "SELECT pg_sleep(60)" >/dev/null 2>&1 &
  wait_for 5 is_held
}

if hold; then
  expect "contention: a second session is refused" "f" "$(try_lock)"
  holder="$(lock_pid)"
  expect "unlock from another session does not release it" "f" \
    "$(sql "$PORT" "SELECT pg_advisory_unlock($K1::int4, $K2::int4)" 2>/dev/null)"
  sql "$PORT" "SELECT pg_terminate_backend($holder)" >/dev/null
  if wait_for 5 is_free; then ok "terminating the holder's session releases the lock"; else bad "lock still held after session termination"; fi
  expect "after termination a fresh session acquires it" "t" "$(try_lock)"
else
  bad "could not start the holding session"
fi

# A bigint lock with the same encoded value, and one using only the first key,
# must not block the two-integer lock (separate key space, objsubid 1 vs 2).
psql -X -qAt -h 127.0.0.1 -p "$PORT" -U postgres -d postgres \
  -c "SELECT pg_advisory_lock((($K1::bigint) << 32) | $K2)" -c "SELECT pg_advisory_lock($K1::bigint)" \
  -c "SELECT pg_sleep(60)" >/dev/null 2>&1 &
wait_for 5 test "$(sql "$PORT" "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND objsubid=1")" != 0 || true
sleep 0.3
expect "key spaces: bigint locks are present (objsubid 1)" "2" \
  "$(sql "$PORT" "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND objsubid=1 AND granted")"
expect "key spaces: bigint locks do not block the two-integer lock" "t" "$(try_lock)"
sql "$PORT" "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype='advisory' AND objsubid=1" >/dev/null || true
wait_for 5 test "$(sql "$PORT" "SELECT count(*) FROM pg_locks WHERE locktype='advisory'")" = 0 || true

# ---- 2. the agent's own verification query (taken from the Rust source) ---

VERIFY="$(awk '/^const VERIFY_SQL/{f=1;next} f&&/^"#;/{exit} f' "$SOURCE")"
VERIFY="${VERIFY#r#\"}"
[ -n "$VERIFY" ] || { echo "could not extract VERIFY_SQL from $SOURCE" >&2; exit 2; }
VERIFY_PSQL="$(printf '%s' "$VERIFY" | sed -e 's/\$1/:pid/g' -e 's/\$2/:k1/g' -e 's/\$3/:k2/g')"

verify_script() { # verify_script <pid offset> -> row from one session holding the lock
  cat <<EOF
\\set k1 $K1
\\set k2 $K2
SELECT pg_try_advisory_lock(:k1::int4, :k2::int4) \\gset
SELECT pg_backend_pid() + $1 AS pid \\gset
$VERIFY_PSQL;
EOF
}
run_verify() { # run_verify <port> <pid offset> [PGOPTIONS]
  verify_script "$2" | PGOPTIONS="${3:-}" psql -X -qAt -F, -h 127.0.0.1 -p "$1" -U postgres -d postgres -v ON_ERROR_STOP=1 | tail -1
}
expect "verify: same session holding the lock, primary, read-write" "t,t,t,t" "$(run_verify "$PORT" 0)"
expect "verify: a different backend pid is refused" "f,t,t,f" "$(run_verify "$PORT" 1)"
expect "verify: read-only session is refused" "t,t,f,t" "$(run_verify "$PORT" 0 '-c default_transaction_read_only=on')"

# ---- 3. standby ----------------------------------------------------------

pg_basebackup -h 127.0.0.1 -p "$PORT" -U postgres -D "$LAB/standby" -R -X stream >/dev/null 2>&1
cat >>"$LAB/standby/postgresql.conf" <<EOF
port = $STANDBY_PORT
hot_standby = on
EOF
pg_ctl -D "$LAB/standby" -l "$LAB/standby.log" -w start >/dev/null
expect "standby: reports recovery" "t" "$(sql "$STANDBY_PORT" "SELECT pg_is_in_recovery()")"
expect "standby: verify says not primary and read-only" "t,f,f,t" "$(run_verify "$STANDBY_PORT" 0)"
pg_ctl -D "$LAB/standby" -m fast stop >/dev/null

# ---- 4. server acquires the lock after the client has gone ----------------

# The lock is taken, then the statement keeps running for 3 s. The client is
# killed after 0.5 s: the server session stays and keeps the lock until it
# notices the closed socket when the statement ends.
psql -X -qAt -h 127.0.0.1 -p "$PORT" -U postgres -d postgres \
  -c "SELECT pg_try_advisory_lock($K1::int4, $K2::int4), pg_sleep(3)" >/dev/null 2>&1 &
client=$!
wait_for 5 is_held || true
kill -9 "$client" 2>/dev/null || true
wait "$client" 2>/dev/null || true
expect "late acquisition: a fresh run sees the lock busy after the client died" "f" "$(try_lock)"
if wait_for 10 is_free; then ok "late acquisition: it becomes free once the orphan session ends"; else bad "orphan session still held the lock after 10 s"; fi
expect "late acquisition: a fresh run then acquires" "t" "$(try_lock)"

# ---- 5. TLS --------------------------------------------------------------

T="$LAB/tls"; mkdir "$T"
mkca() { # mkca <name>
  openssl req -x509 -newkey rsa:2048 -nodes -days 3 -subj "/CN=Stemic lab $1 CA" \
    -keyout "$T/$1.key" -out "$T/$1.crt" 2>/dev/null
}
mkca ca
mkca otherca
cat >"$T/ext.cnf" <<EOF
subjectAltName = DNS:db.lab.test, IP:127.0.0.1
extendedKeyUsage = serverAuth
EOF
openssl req -newkey rsa:2048 -nodes -subj "/CN=db.lab.test" -keyout "$T/server.key" -out "$T/server.csr" 2>/dev/null
openssl x509 -req -in "$T/server.csr" -CA "$T/ca.crt" -CAkey "$T/ca.key" -CAcreateserial \
  -days 2 -extfile "$T/ext.cnf" -out "$T/server.crt" 2>/dev/null
# An expired certificate from the same CA (OpenSSL 3.0 has no -not_before for
# `x509`, so use the `ca` command with explicit dates).
mkdir "$T/ca-db"; : >"$T/ca-db/index.txt"; echo 1000 >"$T/ca-db/serial"
cat >"$T/ca.cnf" <<EOF
[ca]
default_ca = lab
[lab]
database = $T/ca-db/index.txt
serial = $T/ca-db/serial
new_certs_dir = $T/ca-db
certificate = $T/ca.crt
private_key = $T/ca.key
default_md = sha256
policy = any
copy_extensions = none
[any]
commonName = supplied
EOF
openssl ca -batch -config "$T/ca.cnf" -in "$T/server.csr" -out "$T/expired.crt" \
  -startdate 20200101000000Z -enddate 20200102000000Z -extfile "$T/ext.cnf" 2>/dev/null
chmod 600 "$T"/*.key
install_cert() { cp "$T/$1.crt" "$LAB/primary/server.crt"; cp "$T/server.key" "$LAB/primary/server.key"; chmod 600 "$LAB/primary/server.key"; }
install_cert server
cat >>"$LAB/primary/postgresql.conf" <<EOF
ssl = on
ssl_cert_file = 'server.crt'
ssl_key_file = 'server.key'
EOF
pg_ctl -D "$LAB/primary" -l "$LAB/primary.log" -w restart >/dev/null

tls() { # tls <host name> <root cert> -> prints 1 on success
  psql -X -qAt "host=$1 hostaddr=127.0.0.1 port=$PORT user=postgres dbname=postgres sslmode=verify-full sslrootcert=$2 connect_timeout=5" \
    -c "SELECT 1" 2>/dev/null || echo "refused"
}
expect "tls: control, verification off, connects" "1" \
  "$(psql -X -qAt "host=db.lab.test hostaddr=127.0.0.1 port=$PORT user=postgres dbname=postgres sslmode=require" -c "SELECT ssl FROM pg_stat_ssl WHERE pid=pg_backend_pid()" 2>/dev/null | sed 's/t/1/')"
expect "tls: valid private CA and matching host name" "1" "$(tls db.lab.test "$T/ca.crt")"
expect "tls: wrong CA is refused" "refused" "$(tls db.lab.test "$T/otherca.crt")"
expect "tls: wrong host name is refused" "refused" "$(tls wrong.lab.test "$T/ca.crt")"
install_cert expired
pg_ctl -D "$LAB/primary" reload >/dev/null; sleep 1
expect "tls: expired certificate is refused" "refused" "$(tls db.lab.test "$T/ca.crt")"
install_cert server
pg_ctl -D "$LAB/primary" reload >/dev/null; sleep 1
expect "tls: valid certificate works again after reload" "1" "$(tls db.lab.test "$T/ca.crt")"

echo "== $PASS passed, $FAIL failed (PostgreSQL $PG_VERSION)"
[ "$FAIL" -eq 0 ]
