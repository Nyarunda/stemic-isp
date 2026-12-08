# Phase 3D.2B.10 — read leases and scheduled router jobs design

Status: read-lease refactor is mock-only. The scheduled worker and
router_jobs schema below are a design, NOT implementation. No live
MikroTik, WireGuard, firewall, payment or production connection. A
separate owner-approved implementation PR is required.

## Current mock read path (schema 22)

Migration 0022 preserves the latest attempt in router_observations and
the most recent complete observation in router_last_good_observations.
Both have a composite tenant/router FK, forced tenant RLS and at most
one row per router. Existing complete observations are backfilled.
The API retains the original top-level attempt fields and adds
last_good. The last good payload survives failures; an incomplete latest
attempt is never healthy even when that historical read is still fresh.
Health requires the latest attempt and last good to identify the same
complete, fresh, current-revision observation for a non-retired router.

The short initial transaction revalidates the user permission, snapshots
revision and pin, enforces the persisted jittered retry window, claims a
device and one of eight installation-wide slots, and loads encrypted
credentials only when a tenant/router-bound loopback mock is configured.
The process semaphore also caps work at eight. The claim table has at most
eight rows, a unique tenant/router key, a random claim identity, and a
fixed 45-second database-clock lease. It is inaccessible directly to the
runtime role; narrow definer functions derive tenant scope, use a fixed
search path, and serialize allocation/expired-row reclamation inside a
short transaction. No global inventory lookup or credential is exposed.
An ordinary router update does not consult the claim table.

After commit the mock TLS read runs without any SQL transaction,
connection, advisory lock or router row lock. The monotonic budget starts
before allocation, at most 30 seconds, and the existing five-second
operation limits and response limits remain. Cancellation releases the
process semaphore; expired database claims become reclaimable without
a background cleanup task. A final short transaction revalidates
authorization, locks and checks current router revision, exact pin and
non-retired status, consumes only the exact live claim, and commits the
attempt and (only for success) last-good update and redacted audit
atomically. An expired/replaced claim or changed router returns conflict
and publishes nothing. A failed final transaction leaves the lease to
expire. No token or secret appears in responses or audit.

A persisted lease bounds valid admissions, not physical network activity
during a process suspension, database clock jump or partition. The local
monotonic deadline and fixed 15-second margin are mock-read safeguards,
not a proof of remote fencing. The current transaction timeouts bound
individual SQL statements and lock waits, not every possible pool or
scheduler delay. A production design must independently address those
failure modes. No target is configured in the executable, and these
claims do not authorize mutation or a live read.

## Proposed router_jobs table (future migration 0023 or later)

Confirm the current schema version again before implementation; never
edit applied migrations. Proposed fields:

- Composite primary key (tenant_id, job_id), composite FK
  (tenant_id, router_id) to isp.routers.
- Type: scheduled_inventory_health or manual_test; fixed read command
  set only. Router revision and trust revision captured at claim.
- State: queued, leased, retry_wait, completed, cancelled, terminal.
  due_at, created_at, updated_at, attempt_count, bounded retry deadline.
- Stable logical idempotency key, payload digest, redacted outcome,
  correlation ID; no raw router response, endpoint, credentials or keys.
- Claim identity, worker incarnation, lease deadline and generation.
  No shared reusable token or grant in public API payloads.
- Tenant/status/due_at indexes, bounded history/retention, unique
  deduplication key for pending scheduled reads per device.

Force RLS with tenant-bound composite keys and least-privilege worker
grants; no BYPASSRLS. A dispatcher may enumerate authorized tenant IDs
and due-work counts through a reviewed narrow interface, never enumerate
other tenants' devices, credentials or job details from one tenant
context. Fresh tenant-scoped transaction per claim and completion.
Do not create the table, grants, worker or scheduler in this PR.

## Claim and scheduling protocol

One device lease shared by manual and scheduled reads, not one lease
per job type. Use the same installation-wide eight-slot budget across
replicas; no separate bypass pool. Claim due work in a short transaction
with row-level locking and SKIP LOCKED where appropriate, acquire the
device/slot and update the job claim atomically, commit before any
transport. Capture revision, trust and authorization; decrypt only for
the bounded verified transport. No queued secret or connection handle
in storage. Prefer a worker-specific least-privilege identity and
review its scope rather than reusing arbitrary end-user authority.

Fair round robin among authorized tenants with due work, initially one
active job per tenant, no unbounded dispatcher queues. Skip busy devices
rather than head-of-line blocking. Propose at most 100 pending distinct
device reads per tenant and a configured installation queue ceiling;
coalesce duplicate scheduled reads and replace superseded queued
revisions. Manual requests receive explicit backpressure when saturated;
never silently drop a durable entitlement (hotspot is not in scope).
Use due-time indexes and bounded scans/batches. No worker sleeps holding
a transaction, slot or database connection.

For a healthy read, schedule the next observation at an approved interval
with jitter. Transient failures use exponential backoff with bounded
random jitter (proposed 2–300 seconds, honoring the existing minimum
manual retry delays). TLS/credential/ownership failures require operator
review or credential revision change, not repeated login storms. Persist
next eligible time so restart cannot reset limits. Bound attempts and
job lifetime; a terminal failure preserves last good data and records
a redacted attempt. Never fabricate health from stale/partial data.

## Cancellation, retirement and stale or lost leases

Retirement/revision change prevents new claims, cancels/coalesces queued
work, and requests cancellation of in-flight reads without waiting for
a network transaction. Completion locks and revalidates the current
router, exact revision/trust/pin and current claim generation/deadline.
Lost, expired, superseded or cancelled claim means discard, not replay
or publish. An old worker cannot release its successor's claim. Lease
expiry reclaims a slot after a crashed worker; use bounded monotonic
transport deadlines and fail closed on clock or primary uncertainty.
Do not automatically renew an expired lease. A slow or suspended worker
must not infer authority from successful replies. Observe and audit
claim, expiry, discard, retry, retirement/drain, completion and terminal
failure; redact all secrets and opaque lease identities.

Retirement drain is complete only once prior work has terminated (not
merely because a lease expired). For read-only mocks, assert no new read
and no stale publication. For a real worker, prove termination and
containment before reassignment or activation.

## Future mutation fencing — BLOCKED

A database lease is scheduling coordination, not network fencing.
When mutations are separately proposed, require the dedicated cloud VPS
hub with independently verified resource-scoped firewall quarantine,
out-of-band provider console, original host/DB lock authority, durable
higher epoch and independent verifier, resource/process incarnation,
and an external watchdog/enforcer. The worker must not possess a direct
bypass path to a router: only the verified, scoped resource path can
carry commands. Loss of lease/epoch, process or authority must stop
dispatch, close that path independently and drain/terminate prior work.
A kernel-enforced bounded gate and independent effective-rule readback
are prerequisites, not implemented here.

Before each future effect validate current tenant, device, desired
revision, epoch and lease through the approved independent fencing
protocol. A lost reply or remote in-flight operation is uncertain:
quarantine, independently confirm termination and observed state, and
require explicit owner-authorized higher-epoch recovery. No automatic
reopen or blind mutation retry. A database timeout cannot undo a remote
effect. Tests must prove a stale worker cannot send further commands
even when suspended or partitioned. No real activation before verified
fencing/firewall and separate owner approval.

## Acceptance plan for a future scheduled worker

Use mock RouterOS and isolated database fixtures only. Exercise
cross-tenant claims, concurrent replicas, one lease per device, eight
slots, queue saturation, tenant fairness, jitter, expiry/reclaim,
cancellation, retirement and revision change, stale completion,
incorrect TLS, oversized/incomplete replies, restart and secret scans.
Measure DB connection usage during reads, memory/CPU bounds and
backpressure. No jobs table or mutation code in this phase.
