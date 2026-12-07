# Disposable PostgreSQL and TLS lab

`scripts/lab/pg-lock-lab.sh` starts throw-away PostgreSQL servers on
127.0.0.1 inside a private temporary directory, runs the lock and TLS cases
from `docs/phase-3d2b2-lock-adapter-design.md`, prints PASS or FAIL per case
and deletes everything on exit. CI runs it on PostgreSQL 16 and 17 (job
"PostgreSQL lock lab"); locally it runs on whatever `PG_BIN` points at.

It reads no `DATABASE_URL` or `PG*` variable, connects to nothing but its own
servers, refuses to run as root and touches no WireGuard, firewall or router.
Locally, as root, run it as another user:
`su postgres -s /bin/bash -c "bash scripts/lab/pg-lock-lab.sh"`.

| Case | What it shows |
|---|---|
| Contention | A second session is refused while the lock is held |
| Termination | Ending the holder's session frees the lock; another session's unlock does nothing |
| Key spaces | Bigint locks (including the same encoded value) do not block the two-integer lock |
| Verify query | The agent's own `VERIFY_SQL`, read from `postgres_lock.rs`, returns all-true for the holder, refuses a wrong pid, refuses a read-only session |
| Standby | A streaming standby reports recovery and is refused as not primary |
| Late acquisition | The server keeps the lock after the client dies; a fresh run sees busy, then succeeds when the orphan ends |
| TLS | verify-full accepts the private CA with the right name; refuses a wrong CA, a wrong host name and an expired certificate; accepts again after a valid certificate is reloaded |

Limits: the TLS cases use libpq to check the server's certificates. The
agent's own client (rustls through SQLx) is covered by the ignored lab tests
in `isp-wg-agent`, which still need an approved lab run. Cleanup-uncertainty
and host-guard behaviour are covered by the agent's unit tests, not here.
This lab authorises nothing: no live WireGuard, firewall or MikroTik work.
