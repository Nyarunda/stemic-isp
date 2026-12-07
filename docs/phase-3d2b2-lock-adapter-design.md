# Phase 3D.2B.2 — lock adapter design (review only)

Status: design only. Builds on merged 3D.2B.1 (isp-wg-agent) and
3D.4 firewall policy. No implementation, deployment, migration or
live activation is authorized. The first adapter is lab-only and
dry-run; it cannot apply a WireGuard operation or dial a router.
The manager must approve this design before adapter code begins.

## Host lock

Use a dedicated non-login service identity and a protected runtime
directory, proposed /run/isp-wg-agent, provisioned by the operator
or service manager before startup. Directory owner is the service UID,
group is its dedicated group, mode 0700. The only permitted filename
is the compiled HOST_LOCK_NAME (isp-wg-agent.lock); no tenant-supplied
paths. Open/create a regular file with mode 0600, no symlink following,
close-on-exec and no truncation; verify owner, mode, regular file type
and link count on the opened descriptor. Verify directory ownership
and reject unsafe ancestors or substitutions. A safe Rust OS interface
must implement these checks; no unsafe in the agent. Use a nonblocking
exclusive OS file lock on the original descriptor. Never infer lock
ownership from a PID or file contents. Never unlink, replace or recreate
the lock file while any agent can run: that could split the lock across
inodes. Hold the descriptor for the whole run, including cleanup.
Verification checks the original descriptor and protected pathname
still identify the same file; unexpected replacement stops the run.
A trusted operator must not modify the directory during execution.

## PostgreSQL session lock

Use the existing SQLx PostgreSQL stack through one dedicated direct
PgConnection, not PgPool, a transaction-pooling proxy or a reconnecting
wrapper. Connect to the same designated primary database for every
agent controlling this gateway. Authenticate with a dedicated
least-privilege role, verified TLS or explicitly protected local
transport; credentials from protected configuration, never logs or
command arguments. No new migration or table grants in this increment.
Provision the role only in an approved lab later; it needs CONNECT and
the narrowly required advisory lock/catalog operations, no application
table access. Manager must review the final grants and public defaults.

Acquire pg_try_advisory_lock with the existing compiled GATEWAY_LOCK_KEY
once, on that session, after obtaining the host lock. False means busy:
release the host guard and exit. Record the original backend PID and
session identity, check the exact granted bigint advisory lock in
pg_locks for that backend on the same session before each preview;
do not call pg_try_advisory_lock again as a heartbeat (session locks
are reentrant). Reject missing or ambiguous results and lost sessions.
No reconnect, retry acquisition or automatic failover within a run.
Advisory locks are database-local and cooperative; all agents must use
the same primary database and key. Primary failover can invalidate the
lock; independent host exclusion and exclusive authorized writer remain
necessary. The later live design must address fencing across hosts
before activation. No claim that a query proves the lock stays valid
after the response.

## Lifetime, deadlines and cancellation

Acquire host then database, release database then host. Keep both
original guards across the run. Any acquisition failure releases only
resources actually acquired; it must not release another session's
lock. Preserve the current permanent-stop behavior in DryRun. The
adapter will use async deadlines or a bounded dedicated worker with
explicit cancellation acknowledgement; do not block Tokio's runtime
or spawn an unbounded thread per call. Review how the current
synchronous Lease/LockBackend contract is adapted before coding.

Five seconds per acquisition, verification or observation is the
provisional hard operation deadline (including connect/query). Bound
PostgreSQL server statement time as well as the client deadline. On
timeout, stop issuing requests; close the original dedicated connection
and ensure the local query task has terminated. Dropping a query future
alone does not guarantee server work stops. For uncertain server-side
lock acquisition, closing the session eventually releases it, but do
not claim instantaneous remote cleanup: refuse progress and require
a fresh run with both locks. Use bounded cleanup and fail-stop on
uncertain completion. Retain the host descriptor until local in-flight
work has terminated. A later process adapter must kill and reap any
timed-out child before releasing the host guard; no detached work.
Kernel operations that cannot be cancelled are not authorized in this
increment. Do not release a guard while a task that could act on its
authority is still running. If cleanup cannot be confirmed, keep the
run stopped and escalate to the supervisor; no further previews.
No command loop or actual mutation API is introduced.

## Ownership and dry-run boundary

For this increment interface observation remains injected/mock data.
Reuse the existing ownership record and identity checks; no live
WireGuard or netlink reads, no shell, no CAP_NET_ADMIN, no host routes.
The executable remains non-operational outside a future explicitly
approved lab. No host file or database connection is opened by default
or during unit tests. Real lock-only integration tests require a
separately approved disposable lab/test database and temporary lock
directory. No production configuration, networking or physical routers.

## Acceptance tests and manager review

Mock tests: contention at either lock, timeout during each acquisition
and verification stage, partial acquisition cleanup, failed session
verification, path replacement, permanent Stopped result, cancellation
acknowledgement and ordered release. In the later approved lock-only
lab, use two processes for the same file and two dedicated connections
for the same advisory key; prove refusal, release after process/session
termination, and reacquisition only by a new run. Test symlink, wrong
owner/mode and replaced inode rejection. No real network interface
needed. Audit only structured outcomes and durations, no keys or
credentials. Verify no new router-dialing path: all such connectivity
belongs to the Phase 5 isp-router-worker, not this agent.

Open technical decisions for manager: safe OS locking/open API and
toolchain compatibility; async guard contract versus bounded worker;
exact role grants and primary/failover policy; cancellation/cleanup
implementation and test harness. Prefer existing dependencies; any
new dependency requires review. The design consumes no migration:
0016 remains reserved for network applied-state infrastructure, and
0017 for Phase 6B. Do not create a placeholder migration just to fill
the sequence. Actual firewall/agent activation requires a verified lab
and separate user approval, beyond approval of this document.
