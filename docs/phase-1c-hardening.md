# Phase 1C — hardening increment

The branch adds journal sealing using an epoch-aware PostgreSQL transaction ID, request fingerprints, reserved reversal keys, checked totals, MFA replay and independent failure state, bounded password hashing and process-local authentication rate limits. Tenant membership mutations acquire a tenant-scoped advisory lock before rechecking the actor. Selected financial and credential mutations acquire its shared counterpart.

Migration 0008 preserves prior migration checksums. Old journal entries are sealed without rewriting financial history; retries of legacy entries compare the original fields and lines. The API expects schema version 8.

## Boundaries

- The existing account auto-link path is blocked, not replaced by a full invitation workflow. New accounts still use initial passwords. Token-based consent, secure invitation delivery, password recovery and recovery codes remain required.
- Authentication rate limits use only the TCP peer and are process-local. Trusted proxy and distributed enforcement remain deployment gates.
- Database policies are defense in depth; a compromised runtime database session is not equivalent to an authenticated user. Privileged DB administrators can change triggers.
- Tenant mutation locks protect cooperating application routes, not arbitrary superuser operations. Session revocation outside these locks has a separate authorization boundary.
- Exactly-once database effects are not exactly-once external delivery.
- No new dependencies or external services. No router connections or real payment processing.

## Review follow-ups

- **Hashing queue.** Workers stay bounded (`PASSWORD_HASH_CONCURRENCY`), but a burst now waits up to 5 seconds in a bounded queue (8 per worker) instead of failing immediately; only a full queue is refused with 429. Both permits move into the blocking task, so cancellation cannot free a slot early.
- **Rate-limit keys.** IPv6 peers are limited per /64 (a single host or subscriber usually controls the whole /64); IPv4-mapped IPv6 is treated as IPv4. The global ceiling is 6,000 attempts a minute: CPU is already bounded by the hashing pool, and a low global limit would let a distributed attacker block every legitimate sign-in.
- **Reversal retries.** Reversing an already reversed entry returns the existing reversal regardless of memo; request fingerprints still reject conflicting ordinary postings.
- **Owner creation.** The existing-account check runs before the expensive hash; the unreachable linking branch is removed.
- **Negative control (CI job `negative-control`).** `tests/phase1c_negative_control.sql` runs against schema 7 and must reproduce both database holes (late balanced lines on a committed entry; runtime overwrite of a member's password hash), then against schema 8, where both must be refused, including for entries posted before the migration.

## Validation

Run locked Rust builds, formatting, clippy, unit tests, PostgreSQL integration tests, upgrade tests and dependency checks. Added tests target late journal lines, idempotency collisions, checked totals, TOTP replay, counter independence, hashing cancellation, rate limits and concurrent owner changes. CI and regression results are required before merging. Database-level negative controls run in CI. Application-level fixes (MFA counters, TOTP replay, fingerprints, owner serialisation, hashing cancellation) are covered by tests that would fail on the Phase 1B code paths, but are not re-run against the old binary. Sustained load benchmarks and the invitation and trusted-proxy work remain outstanding.
