# Phase 3D.2B.2B — PostgreSQL lock adapter (lab-only)

Implements the approved #34 lock design using the existing SQLx/Tokio
stack, with native async Lease, DatabaseLease and LockBackend traits
and consuming DryRun::shutdown. The executable is unchanged and still
non-operational. LabLockBackend can only return injected interface
identity. No WireGuard, firewall, router or process operations exist.

The two-int4 pair (0x53545747, 1) is reserved for this agent, separate
from all application bigint advisory locks. The dedicated direct
PgConnection is never pooled or reconnected. It checks primary and
read-write state before acquisition, uses one try-advisory-lock, and
checks the approved pg_locks predicate and original PID after acquiring
and on each verification. Exact single-row results required. Session
statement/lock timeout 4s/3s, TCP server keepalive idle/interval/count
30s/10s/3. Try-lock is nonwaiting; the five-second client deadline
covers connection, acquisition and requests. Server-side TCP keepalive
settings are not a client socket guarantee.

A single Tokio actor owns the connection and a strong reference to the
original host guard. The request channel has capacity one. Explicit
release verifies, unlocks on that connection, closes and joins. Timeout
aborts and joins before local guard release. Dropping or cancelling a
caller cannot release the last host descriptor while the actor exists.
If join times out, return CleanupUncertain; the actor's guard reference
remains until its future is destroyed. No resumed previews. A remote
session may still hold the lock briefly after local task termination;
a new run must refuse DatabaseBusy rather than reacquire in a loop.
No claim that a query proves subsequent ownership or fences old hosts.

Credential delivery is intentionally narrower than the design: only
systemd's service-readable credential copy at
/run/credentials/isp-wg-agent.service/database-url is accepted via
WG_AGENT_DATABASE_URL_FILE. Operator keeps root-owned 0400 source;
service copy must be regular, mode 0400, one link, root/service-owned,
under protected no-follow ancestors. No raw credential env, PG*
environment overrides, pgpass, arbitrary URL query parameters or
insecure TLS. Explicit TCP host, role isp_wg_agent, password and
database; require VerifyFull with the existing SQLx Rustls trust
configuration. No plain local socket support yet. Role creation,
PUBLIC privilege review and TLS provisioning remain operator-only lab
tasks. No actual credentials or database connection used by tests.

Dependencies: reuse workspace SQLx/Tokio, already locked url 2.5.9
and percent-encoding 2.3.2 for strict URL parsing; no new registry
packages. Lockfile adds only local package dependency references.
Default tests are mock-only, including timeout join/host reference,
explicit release, PID/primary/read-only facts and URL validation.
The approved real lab cases (actual two-key separation, standby,
late server acquisition after client timeout, real pg_locks and
independent process lock) are not executed here; require a disposable
database and approved test harness. Fencing remains mandatory before
any activation. No migrations; 0016 and 0017 remain reserved.
