# Phase 3D.2B.3 — dry-run reconciliation controller

Scope: bounded single-cycle orchestration around the merged planner
and lock/ownership guard. Mock-only, no live executor or executable
wiring. No migrations or dependencies. This is not an applied-state
writer, firewall controller or kernel adapter.

Each cycle checks both leases and owned interface, reads a complete
desired snapshot with nonzero revision and complete observed snapshot
with strictly increasing nonzero sequence. The future trusted provider
must supply consistent full snapshots; a completeness flag is a contract,
not proof of completeness. Maximum peers and allowed IPs follow the
existing domain planner. Reject incomplete/malformed/stale input,
revision regression and reused observations. Local monotonic snapshot
age must be at most five seconds; reject future timestamps. Both reads
and revision queries are bounded by the existing five-second deadline.

Use the domain planner's remove-before-add priority, at most 128 typed
operations. Preview each operation under the existing lock/ownership
checks and recheck the desired revision and snapshot freshness before
each preview. Recheck locks and revision even for Converged. Return
only revision, observation sequence, kind and operation count, no keys
or addresses. No writes or claimed success. A fresh read next cycle
must actually show revocations absent before an addition can be planned;
a previous removal preview has no effect on observed state.

Every error or caller cancellation stops the controller; no internal
retry, no cached commands, and no automatic reacquisition. Caller must
explicitly shut down using the existing consuming cleanup contract.
A future live supervisor will need bounded retry/backoff, a resource
fencing epoch, verified firewall and quarantine, post-mutation observation,
and independently enforced mutation authority. Those are not provided
by a dry-run summary or a successful lock query. Snapshot providers and
live scheduling are separate increments. Five-second freshness is
deliberately conservative: slow large batches fail rather than weaken
the window; measure and revisit before activation.

Tests use only injected local state: repeated removal previews, rotation,
convergence, batch limit, stale/reused/incomplete/duplicate snapshots,
revision change, lock loss and cancelled read. Real host/network/DB
access is not introduced. Rustfmt and compilation require CI (local
toolchain unavailable). Migration 0016 remains reserved for applied
state, followed by billing 0017. No live activation approved.

## Follow-up: acquisition window and shared bound

For every desired and observed read, record the local monotonic start
immediately before the provider call. Reject captured times preceding
that start, future timestamps and snapshots older than the existing
five-second limit. Check each read before requesting the next; retain
all original age/revision/lock checks. This prevents accidental cached
answers with old capture times, even inside the general TTL. It does
not authenticate a dishonest provider or prove kernel observation.
Both the planner and observed-snapshot constructor use the domain's
MAX_ALLOWED_IPS (64). Tests cover cached desired and observed data,
future capture, permanent stop and the shared bound. No live provider,
mutation, reporting grant, migration or new dependency. Post-mutation
observation and resource fencing remain separate reviewed increments.
