# Phase 5 — Router Manager (design for approval)

Status: design only. No code, migration or network activity is authorized by
this document. It is written so the pieces already merged (3A–3C inventory,
3D.1 peers, 3D.2A planner, 2 RouterOS engine, 3E probe, 3F lifecycle) can be
joined without weakening any of their rules.

## Goal

Keep an up-to-date, tenant-isolated health record for every registered
router, using the lifecycle manager, so the API and screens can show
"reachable / degraded / down / action required" and so later phases
(monitoring, provisioning, billing actions) know which routers they may
send work to.

## Gates: the manager does not dial anything until all are true

1. PR #19 executor design approved and the executor deployed on an approved
   lab host, with the 3D.4 firewall design approved. Without both, there is
   no isolated route to a router and the manager must not start.
2. The router has a current, non-revoked WireGuard peer (3D.1) **and** the
   executor has reported it as applied. An unapplied peer is not a route.
3. A deployment switch (`ROUTER_MANAGER_ENABLED`, default off) set by the
   operator. A second switch per environment is not needed: off means no
   process is started.

## What is dialed

Never `routers.management_ip`. That address is only an inventory constraint
and may overlap across tenants. The worker dials the router's **overlay
address** from its current peer (`100.96.x.y`, assigned by the allocator) on
the registered API-SSL port, and nothing else. The worker refuses any address
outside `100.96.0.0/16`, the gateway address and the reserved addresses, so a
database error or a malicious inventory edit cannot redirect it to the host,
a metadata service or another network.

## Process and privilege

- A separate Rust binary, `isp-router-worker`, not part of `isp-api`. The API
  never holds router credentials in memory and gains no routing to routers.
- Its own database role `isp_worker`: no table access at all. It may only
  execute narrowly scoped `SECURITY DEFINER` functions (below), which pin
  `search_path` and take no tenant id from the caller that they do not check.
- It holds the key ring needed to decrypt router credentials (the same
  envelope scheme as inventory). Credentials are decrypted just before a
  probe, kept in `Password` (never printed), and dropped afterwards. They are
  never logged, never put in an error, never written back.
- It runs as an unprivileged user. It needs no `CAP_NET_ADMIN`; it only opens
  outbound TCP through the overlay the executor maintains.
- One worker instance per deployment: a PostgreSQL advisory lock held on a
  dedicated connection for the life of the process; a second instance exits.
  Losing the lock stops all probing at once and the process exits.

## Database (migration 0014 or later; nothing is altered in 0001–0013)

`isp.router_health`, one row per router:

| Column | Purpose |
|---|---|
| `tenant_id`, `router_id` | key; FK to `isp.routers(tenant_id,id)` |
| `state` | `unknown`, `reachable`, `degraded`, `down`, `action_required` |
| `action` | `fix_credentials`, `verify_certificate`, `upgrade_router` or null |
| `consecutive_failures` | integer, capped |
| `last_failure_stage`, `last_failure_class` | the 3E classification, never router text |
| `latency_ms`, `last_success_at`, `state_since`, `checked_at` | timestamps and numbers only |
| `peer_id` | the peer that was dialed, to tie a result to a route |
| `revision` | increments on every write; guards stale writers |

Rules:

- Row-level security: tenants can `SELECT` their own rows (needs
  `routers.read`); no tenant can insert, update or delete. Only the worker
  functions write.
- `isp.router_health_transitions` (append-only): `from_state`, `to_state`,
  `at`, `failure_class`; same tenant policy; pruned after 90 days. Every
  transition is also an audit event (`routers.health_changed`) with no
  secret and no router text.
- Retiring a router (or revoking its peer) sets its health to `unknown` and
  stops probing in the same transaction.

Worker functions (all `SECURITY DEFINER`, `search_path` pinned, `EXECUTE`
only for `isp_worker`):

- `worker_due_routers(limit)`: routers with a live peer reported applied,
  not retired, whose next check is due; returns ids, overlay address, port,
  pin and credential name, ordered fairly across tenants, never more than
  `limit` rows.
- `worker_record_health(tenant, router, peer, expected_revision, ...)`:
  validates that the router and peer still match, writes the snapshot and
  transition, and rejects a stale revision so a slow probe cannot overwrite
  newer data (for example a rotated credential or a retired router).
- `worker_credentials(tenant, router)`: returns the encrypted secret blob for
  a live router only; the decryption happens in the worker.
- `worker_resume(tenant, router)`: called by the API through a tenant-scoped
  function when a user fixes credentials or the pin, so the lifecycle manager
  runs a full login check again.

## Schedule, fairness and limits

- Loop every 5 s: fetch up to 64 due routers, run `check_due` with
  concurrency 16, at most 4 concurrent probes per tenant, per-probe hard
  limit 30 s (the 3E ceiling).
- Healthy routers every 60 s plus jitter; failing routers back off 15 s up to
  5 min; `action_required` routers are never probed (3F). A router needing
  action costs the platform nothing.
- Credential or certificate rejections are written immediately, and an
  `action_required` notification goes to the tenant's owners and admins in
  the existing notification path (design of notification delivery is out of
  scope here).
- Memory per router is a few hundred bytes of tracker state, rebuilt from
  `router_health` at start. A restart never forgets `action_required`.
- On database or lock trouble the worker stops probing instead of guessing.

## API and screens

- `GET /api/routers` and `/api/routers/{id}` gain a `health` object: state,
  action, failures, since, last success, latency. Tenant-scoped, same
  permission as inventory.
- `POST /api/routers/{id}/health/resume`: requires `routers.credentials` and
  verified MFA, like credential changes; clears `action_required` and asks
  for an immediate full check. It never dials by itself.
- The inventory screen shows the state and, for `action_required`, the exact
  instruction ("Router rejected the password: update the credential").

## Tests required before merge of the implementation

- Tenant isolation: a tenant cannot read another's health, cannot write any.
- The worker role cannot read tables, cannot call functions with another
  tenant's router, and cannot dial an address outside the overlay (unit test
  of the address guard with hostile inventory values).
- A stale revision write is rejected (credential rotated mid-probe).
- Retiring a router mid-probe discards the result.
- Single-instance lock: a second worker exits; lost lock stops probing.
- Mock-router end to end: reachable, outage and recovery, wrong password
  stops probing, changed certificate stops probing, resume re-checks.
- No secret in logs, errors, health rows, audit rows or API output (test
  scans them for the test password and pin).
- A soak case with 2,000 mock routers: bounded memory and CPU.

## Out of scope

Metrics collection (Phase 4), configuration changes on routers, customer
provisioning, notification delivery, and any real router. Production
activation is a separate approval after lab testing on real MikroTik
hardware.

## Decisions requested

1. Approve the separate `isp-router-worker` binary and `isp_worker` role.
2. Approve dialing only overlay addresses, never `management_ip`.
3. Approve the schedule (60 s healthy, 15 s to 5 min backoff, 30 s ceiling)
   and the per-tenant limit of 4 concurrent probes.
4. Confirm the gates: nothing runs before the executor and firewall designs
   are approved and deployed on a lab host.
