# Router scheduler recovery (mock only)

Migration 0026 follows 0025_sms_notices. No live targets, payments, firewall,
WireGuard, or automatic activation. The executable does not start the scheduler.

Once the mock transport has ended, if publication fails or is discarded,
a separate short tenant-scoped transaction attempts to abandon the exact
unexpired job/worker claim and release its matching shared read claim.
No tenant advisory lock or router row lock is required in this fallback.
It publishes no observation, preserves the attempt count, deadline and
bounded jittered retry policy, and audits abandonment. A SQL failure,
cancellation or expired lease leaves normal expiry/recovery as fallback.
If the worker is cancelled mid-job, before abandon can execute, the
persisted claim remains until the original 45-second lease expires;
no early release or proof of physical termination is assumed.
A lost or replaced claim cannot release its successor.

Operator-only invoker-rights archive/restore functions require the
isp_migrator role, explicit transaction-local tenant scope, exact job ID,
and short tenant and capacity locks. Archive terminal/cancelled rows only,
with no current shared read claim. Archived rows are hidden from the
worker and excluded from the 100/1000 active job caps. Enrollment does
not resurrect them. One tombstone per inventoried router remains; the
archive is not a storage purge. Restore requires an active tenant/router,
newer router revision, no live shared read claim and available capacity,
then generates a new job ID and records a redacted audit event.
These are database operator actions, not HTTP routes. No archive
permission is granted to the application role.

Lease release after a completed mock operation is not a physical fence.
Expiry does not prove drain. No implementation or lab activity for live
fencing, quarantine or activation is authorized by this change.
