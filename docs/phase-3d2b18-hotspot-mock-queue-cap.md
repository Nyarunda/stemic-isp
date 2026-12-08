# Phase 3D.2B.18 — global mock hotspot queue cap

Schema 33, after monitoring migration 0032. Mock only. The existing
100 queued jobs per tenant in stage is unchanged; a proposed hard
installation-wide cap of 1000 queued rows now applies to job table
inserts and transitions. Terminal history is not counted. No real
worker, activation, requeue API, transport or network changes.

A singleton counter is initialized from all queued rows under a
write-excluding table lock. The migration's temporary migrator read
policy is removed in the same transaction. If more than 1000 queued
rows exist, migration fails closed; explicitly drain before retrying.
There is no silent deletion. A row trigger updates the counter in
the same transaction as queue insertion, terminal transition or
deletion, serializing across tenants on the singleton row. A cap
rejection rolls back the entire stage call and returns full; no
partially admitted intent, binding or audit. A failed/missing counter
is an error, not permission to queue. Rollback also restores capacity.
TRUNCATE and terminal-state reopening are rejected. The trusted schema
owner can still alter database objects; this is not protection against
a malicious migrator or superuser. No isp_app grant to the counter.

Keep existing tenant admission hash seed 280028 reserved exclusively
for hotspot mock staging/recovery. It is not a migration number to
renumber. Do not allocate a new advisory key for the global cap: use
the singleton row's transactional lock instead. Hash collisions are
possible and can serialize unrelated tenants, never grant capacity.
Future lock changes must check the repository's advisory lock
namespaces and document lock order before implementation. The global
row is a possible contention point; measure it before real workers.

The CI SQL fixture fills all 1000 slots across ten tenants, rejects a
1001st direct insert and a stage call from another tenant, verifies
atomic rollback, releases a slot with tick, verifies replay and slot
reuse, rejects terminal reopening and checks the rolled-back count.
Concurrent cross-tenant stress and upgrade with pre-existing queued
rows remain useful additional tests. No actual capacity claim follows
from a synthetic count test.

Requeue remains design-only: future operator-approved generation-based
recovery must revalidate source, binding, deadline, capacity and
independent evidence. Existing jobs still end only blocked_fencing
or expired. No live MikroTik, WireGuard, firewall, TLS lab, RADIUS,
payment or activation is authorized.

## Follow-up: populated upgrade and cross-tenant contention

PR #89 merged after all seven checks passed on commit
03d50c019fe1658671dabcd7db12816869eb7237
([CI run 48139321244](https://github.com/Nyarunda/stemic-isp/actions/runs/48139321244)).
The original composite assertion combined mutations and snapshot reads;
separate assertions passed without changing the capacity logic.

The next test-only slice creates a separate disposable hotspot_cap_ci
database at schema 32, inserts 1001 synthetic queued rows, and requires
the 0033 migration to reject the over-cap upgrade atomically. After
draining two jobs, the migration must backfill exactly 999 queued rows,
preserve both terminal jobs, and remove its temporary broad read policy.
Then two distinct tenants with committed synthetic paid-order journals
compete for the final slot through hotspot_mock_stage. The test observes
the actual blocking PID relationship. A committed winner must cause
the loser to return full with no partial intent, binding, job or audit;
a rolled-back winner must release capacity for the waiter. It checks
counter and actual row count after each race, same-pass replay at full,
and terminal slot reuse. No new migration or runtime implementation
in this follow-up. CI results for the new tests are pending review.

This is concurrency and upgrade evidence only, not production
throughput, fencing or independent firewall evidence.
