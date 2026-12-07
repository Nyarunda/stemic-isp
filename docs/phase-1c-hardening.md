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

## Validation

Run locked Rust builds, formatting, clippy, unit tests, PostgreSQL integration tests, upgrade tests and dependency checks. Added tests target late journal lines, idempotency collisions, checked totals, TOTP replay, counter independence, hashing cancellation, rate limits and concurrent owner changes. CI and regression results are required before merging. Negative controls, sustained load benchmarks and remaining invitation/proxy work are still outstanding.
