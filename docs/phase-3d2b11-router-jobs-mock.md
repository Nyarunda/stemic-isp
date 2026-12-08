# Phase 3D.2B.11 — scheduled mock router reads

This is a mock-only harness, not a production worker. It is never started
by the API executable. An explicit Rust test harness supplies numeric
loopback targets already bound to a tenant/router pair; registered
management addresses are never used. No router mutation or activation.

Migration 0024 reserves 0023 for the voucher lane. Coordinate merge order
before any deployment: if vouchers use 0023, apply both in ascending
order and reconcile the shared schema readiness/CI changes before merging
the later branch. If the voucher migration is deferred until after 0024
has been applied, renumber it to the next unused version instead. Do not
apply migrations out of order or edit an applied migration.

One recurring row per enrolled mock device (100 per tenant, 1000 total
including terminal/cancelled rows). Enrollment is idempotent and scoped
to a trusted system worker. The narrow enrollment function checks active
tenant and router, serializes capacity checks, and exposes no other tenant
details. No browser route, credential payload or job token is exposed.
The fixed job identity is the tenant/router pair, and the operation is
always the existing three-print read. Terminal/cancelled rows are retained
within the hard cap; operator-controlled archival/re-enrollment is deferred.

The harness rotates through configured tenants in bounded batches of eight,
one candidate per tenant per tick, and skips busy devices. The persistent
partial unique index also limits scheduled work to one lease per tenant
across replicas. Fairness is round-robin within the configured harness,
not a proof of globally fair arbitration across independent processes.
All work shares the existing eight-slot process semaphore and global
database read claims, including manual test-connection. No extra budget.
No database connection or locks during transport. A dropped tick aborts
its child tasks; a cancelled worker leaves only expiring claims.

Phase A is short: tenant scope, same tenant advisory lock as router edits,
maintenance, due and retry checks, router revision/pin snapshot, shared
read claim and job lease, decrypt mock credential, audit and commit.
Phase B invokes the existing API-SSL-only mock transport: same five-second
operation and 30-second monotonic budget. Phase C uses a short transaction,
current active tenant/router revision and pin, exact live worker/job claim,
and the original shared claim. If any no longer match, discard. A changed
router never produces healthy data. The existing shared publication helper
updates attempt and last good atomically. Retryable failures preserve
last good, authentication/TLS/blocked errors stop until revision change.
Success reschedules after 89–118 seconds; retry backoff is 149–178 seconds
then 240–269 seconds, at most five attempts and 24 hours per failure cycle.
The shared manual cooldown is also honored. Expired jobs recover with
bounded retry delay; prior tokens cannot consume successors.

Retired routers cannot be newly claimed; queued work is cancelled at the
next tenant sweep, in-flight reads are bounded and stale results discarded.
No claim expiry alone proves physical drain. No automatic cancellation
signal across processes or real remote fencing is implemented. Strict
production fairness, durable retirement drain, real TLS/firewall evidence
and independently verified fencing need separate approval before live
network work. The job lease is scheduling coordination, not authority
to grant access.
