# Phase 3D.2B.14 — mock hotspot entitlement staging (schema 29)

This slice implements a database-only mock job path, NOT a router or
RADIUS worker. It adds no HTTP endpoint, executable startup hook, network
target, credentials, mutation commands, active state or session grant.
Every processed job ends as blocked_fencing or expired. Even synthetic
successful preparation does not imply actual access.

Canonical identity is (tenant_id, pass_id). Source is exactly one immutable
order or voucher, validated against the pass and existing journal amounts
and source timestamps. The original pass timestamp is the transaction-start
timestamp that becomes authoritative after commit; redeem_by is persisted
once at +24 hours for both sources. A historical pass is staged only on
explicit demand, with its original deadline, never a migration-time reset.
No financial writes or payment changes occur.

The initial one-device binding is a synthetic 32-byte pseudonym and key
version supplied by a trusted disposable lab caller; no actual MAC, device
authentication, HMAC key management, session identity or rebind protocol is
implemented. No production or browser caller may supply it. Retention is
bounded by redeem_by + 30 days; explicit bounded prune removes the mock
pseudonym. Automatic production retention, real device authentication,
key custody, sessions and router-local cleanup require later approval.

Three narrow invoker-rights functions are granted only to isp_migrator.
The existing API runtime role cannot execute them or access their tables.
Each operation requires explicit tenant and system-worker scope. Stage
requires an active tenant, valid source/journal and exact same synthetic
device on replay. Tenant-local admission serializes and caps queued work
at 100; history is one row per pass. A tick processes at most 20 queued
rows with SKIP LOCKED in a short database transaction. No shared network
read slot is taken because no transport exists. No global dispatcher,
site mapping, real session state, activation clock or fencing evidence
is claimed by this slice.

CI builds a disposable database and exercises both pass sources, invalid
backing, duplicate requests, wrong devices, immutable deadline, expiry,
tenant isolation, permissions, and zero activation; additionally tests
router recovery live-claim restore, per-tenant capacity, archival and
archive/enroll concurrency. Existing loopback simulator tests cover an
old worker's rejected completion with a successor claim. No external
router, real TLS/RADIUS lab, WireGuard, firewall, payments or SMS calls.

The merged #76 design remains authoritative for future phases.
Real activation stays BLOCKED until the independent fencing/firewall
and native expiry/confirmation gates are proven and explicitly approved.
