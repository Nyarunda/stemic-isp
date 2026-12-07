# Phase 3D.2B.2 — lock adapter design (review only)

Status: design only. Builds on merged 3D.2B.1 (isp-wg-agent) and
3D.4 firewall policy. No implementation, deployment, migration or
live activation is authorized. The first adapter is lab-only and
dry-run; it cannot apply a WireGuard operation or dial a router.
The manager must approve this revised design before adapter code begins.

## Host lock

Use a dedicated non-login service identity and a protected runtime
directory, /run/isp-wg-agent, provisioned by the operator or service
manager before startup. Require a local tmpfs mount; reject network
filesystems, unexpected mounts and unsafe ancestors. Directory owner
is the service UID, group its dedicated group, mode 0700. The only
permitted filename is the compiled HOST_LOCK_NAME (isp-wg-agent.lock);
no tenant-supplied paths. Anchor the open to the verified directory
descriptor, open/create without truncation, with O_NOFOLLOW and
O_CLOEXEC, mode 0600. Reject nonregular files without blocking on a
FIFO; verify the directory and file descriptors before acquiring a
nonblocking exclusive OS lock on the original file descriptor.

At startup and every verification, fstat the open descriptor:
regular file, owner equal to effective service UID, mode exactly 0600
(including no special mode bits), link count exactly one. Compare its
(dev, ino) with lstat of the fixed pathname (not a followed symlink).
Also verify the runtime directory identity, owner, permissions and
local tmpfs filesystem. Any mismatch stops the run. Never infer lock
ownership from a PID or file contents. Never unlink, replace or
recreate the lock file while any agent can run: that splits exclusion
across inodes. Hold the descriptor for the whole run, including
cleanup. A trusted operator must not modify the directory during
execution. Local filesystem calls are bounded by this deployment
assumption; do not claim that an async timer preempts a synchronous
kernel call.

Use std File::try_lock and MetadataExt where supported by the pinned
Rust toolchain, plus the small reviewed rustix crate (safe API, minimal
fs/process features) for descriptor-relative no-follow open, effective
UID and filesystem checks. Prefer rustix safe nonblocking locking if
the pinned std version lacks the required API. Use one consistent lock
primitive for every agent. No unsafe or direct libc calls in the
agent. Review the exact version, features and dependency graph; run
cargo deny and the existing RustSec/advisory checks on it before
merging implementation. No dependency is added by this design.

## PostgreSQL session lock

Use the existing SQLx PostgreSQL stack through one dedicated direct
PgConnection, not PgPool, a transaction-pooling proxy or a reconnecting
wrapper. Connect to the same designated primary database for every
agent controlling this gateway. Reject standbys and read-only sessions
before acquisition, verify again immediately after acquisition and at
every subsequent check. Require verified TLS or explicitly protected
local transport. No reconnect, retry acquisition or automatic failover
within a run.

The only database credential source is a protected file: the environment
variable WG_AGENT_DATABASE_URL_FILE names the file, never the URL or
password itself. The operator's source file is root-owned, mode 0400.
For an unprivileged service, the service manager must securely deliver
a service-readable, read-only credential copy (for example systemd
LoadCredential, under its protected credentials directory); the variable
then names that copy. Do not broaden the source file's permissions or
run the agent as root. Verify ownership, permission, regular-file and
no-symlink requirements appropriate to the approved delivery mechanism.
Missing, unsafe or unreadable credentials fail closed. Never put the
URL/password in environment values, argv, error text, tracing, logs,
frontend or Git; minimize its lifetime in memory. No child process
inherits credential contents.

The operator creates a dedicated login only in an approved lab, never
by migration. Explicit database privilege is CONNECT only; no application
table/schema access, writes, role memberships, superuser, BYPASSRLS,
creation privileges or replication. The required advisory and catalog
operations use PostgreSQL built-in privileges. PUBLIC grants are inherited
by every role, so revoking only a direct grant from this role is not
sufficient. Before approval, audit effective privileges: database CONNECT
and TEMPORARY (revoke PUBLIC and explicitly restore CONNECT/TEMP only to
roles that require them); CREATE/USAGE on public and application schemas
(revoke PUBLIC where present, restore only to legitimate roles); default
PUBLIC EXECUTE on application functions/procedures, PUBLIC USAGE on
application types/languages as applicable, and any existing PUBLIC
table/sequence privileges. Audit role memberships and default privileges
for future application objects too. Do not blanket-revoke PostgreSQL
system catalog or built-in function access: the lock and verification
queries require it. Changes affecting existing roles require a reviewed
operator grant plan and tests; no production grants or migration here.
A CONNECT-only role still has ordinary catalog visibility and built-in
function access; this is not a claim that PostgreSQL has an advisory-only
network protocol.

### Dedicated key space and acquisition

Replace the existing bigint GATEWAY_LOCK_KEY in the later adapter PR
with a compiled two-i32 constant pair (proposed 0x53545747, 1).
Use pg_try_advisory_lock($1::int4, $2::int4) exactly once on the original
session, after the host lock and primary/read-write checks. This
two-integer namespace (pg_locks.objsubid = 2) cannot collide with the
application's existing single-bigint locks (objsubid = 1), including
hashtextextended-based locks. Reserve the pair in the project lock
catalogue; no caller-supplied or tenant-derived keys. False means busy:
release only the resources acquired by this run and exit.

Record the backend PID returned by pg_backend_pid() and the original
session identity on that same direct connection before acquisition.
For every verification, including after interface observation, require
exactly one result row from this query and all four conditions true.
Bind $1 to the recorded PID, $2 and $3 to the two positive int4 keys.

```sql
SELECT
    pg_backend_pid() = $1::int4 AS same_backend,
    NOT pg_is_in_recovery() AS is_primary,
    current_setting('transaction_read_only') = 'off' AS is_read_write,
    (
        SELECT count(*)
        FROM pg_catalog.pg_locks
        WHERE locktype = 'advisory'
          AND granted
          AND pid = $1::int4
          AND database = (
              SELECT oid
              FROM pg_catalog.pg_database
              WHERE datname = current_database()
          )
          AND classid = ($2::int4)::oid
          AND objid = ($3::int4)::oid
          AND objsubid = 2
          AND mode = 'ExclusiveLock'
    ) = 1 AS holds_lock;
```

Before acquisition check the PID, recovery and read-only properties on
the same connection without requiring a lock that has not yet been
acquired. After successful acquisition require the full query above.
Require the exact recorded PID and original connection, not merely
another connection with a matching lock. Do not call try-lock again
as a heartbeat: advisory locks are reentrant. Missing/ambiguous rows,
false/null values, changed PID, recovery/read-only status, timeout or
lost session permanently stop this run.

Advisory locks are database-local and cooperative. Host exclusion
protects a single gateway host; the DB lock adds cross-control-plane
host coordination only when every controller uses the same primary,
database and key. A primary failover can invalidate the lock; the
checks do not guarantee validity between observations. Until a
separate fencing mechanism is approved and verified, this design is
valid only for one gateway host, not multi-host live execution.

## Async contract, lifetime, deadlines and cancellation

The adapter PR will change the current synchronous Lease/LockBackend
contract to native async traits, using the existing Tokio runtime.
Acquisition, verification and observation are async with explicit
deadlines. Add an explicit consuming async release(self, deadline)
for the database lease (and explicit run shutdown); normal cleanup
must be awaited, not left to Drop. Keep both original guards for
the run; acquire host then database and release database then host.
Host try-lock and descriptor checks need no per-call worker thread;
the approved local tmpfs assumption avoids network filesystem waits.
No unbounded threads, queues or detached tasks.

A single task owns the dedicated connection for its entire lifetime.
A bounded request/response interface serializes calls; there is never
a second query or a second connection acting for the lease. Use
tokio::time::timeout with a five-second total acquisition/verification/
observation deadline, including connection setup and query handling.
Set statement_timeout and lock_timeout below the client deadline
(proposed 4 s and 3 s), plus TCP keepalives. A read-only or recovery
connection is rejected, not switched to another host.

Normal release: on the original connection explicitly execute
pg_advisory_unlock($1::int4, $2::int4) for the exact pair, check the
boolean result, close the connection and await the owning task's
termination before releasing the host descriptor. False or an
uncertain response is a cleanup failure, not permission to continue.
Drop cannot await: its fallback must stop/abort the owning task and
ensure the socket closes, never unlock via another connection.
The normal and error paths must explicitly await cleanup; cancellation
of a caller must not detach a task that still holds authority. The
supervisor owns the host guard and the task handle until termination
is confirmed, including when a request future is dropped.

On any database timeout, stop issuing requests, abort the task owning
the original connection and await its JoinHandle to confirm it ended.
Dropping a query future alone is insufficient. Connection closure
eventually releases a session lock, including one acquired server-side
after the client timed out; remote release is not necessarily immediate.
After confirmed local task termination, the host guard may be released
even if remote session cleanup is still pending. A new run encountering
DatabaseBusy until that session ends is the safe fail-closed direction.
It must release its own host lock and exit, not retry within that run.
A fresh invocation may acquire both locks only after the old session
ends. If local termination cannot be confirmed within bounded cleanup,
stop permanently, retain the host guard and escalate to the supervisor;
do not resume previews or release authority to a possibly running task.
A later process adapter must kill and reap any timed-out child before
releasing the host guard. Kernel mutation calls are not authorized here.

## Ownership and dry-run boundary

For this increment interface observation remains injected/mock data.
Reuse the existing ownership record and identity checks; no live
WireGuard or netlink reads, no shell, no CAP_NET_ADMIN, no host routes.
The executable remains non-operational outside a future explicitly
approved lab. No host file or database connection is opened by default
or during unit tests. Real lock-only integration tests require a
separately approved disposable lab/test database and local tmpfs test
directory. No production configuration, networking or physical routers.
No command loop or actual mutation API is introduced.

## Acceptance tests and manager review

Required mock tests: contention at either lock, timeout during each
acquisition and verification stage, partial acquisition cleanup, failed
session verification, path replacement, permanent Stopped result,
cancellation acknowledgement and ordered release. Add these five
explicit cases:

1. Key-space separation: another session holding the bigint lock with
   the same encoded pair does not block the int4/int4 agent lock;
   another session using the exact pair does block it.
2. Standby/read-only refusal: initial and subsequent recovery or
   transaction_read_only checks reject the run without further previews.
3. Backend PID mismatch: even an otherwise matching pg_locks result
   cannot authorize a different backend session.
4. Late server-side acquisition after client timeout: the first run
   stops; a fresh run sees DatabaseBusy while that session holds the
   lock, and only succeeds after session termination.
5. Timeout cleanup: cancellation is followed by a confirmed task join,
   no leftover connection-owning task, no further operations and the
   host guard released only after local termination.

In the later approved lock-only lab, use two processes for the same
file and two direct PostgreSQL connections for the same advisory pair;
prove refusal, release after process/session termination, and
reacquisition only by a new run. Confirm key-space separation against
PostgreSQL and the real pg_locks predicate; exercise standby and
read-only fixtures, delayed/uncertain acquisition and task cleanup.
Test symlink, wrong owner/mode, hard links, non-tmpfs and replaced
inode rejection. No real network interface is needed. Audit only
structured outcomes and durations, no keys or credentials. All
router dialing belongs to the Phase 5 isp-router-worker, not this agent.

### Mandatory fencing gate before any activation

The real executor and firewall helper must reject operations carrying
a stale lock generation before every mutation, including operations
queued before a lock loss, failover or restart. A proposed solution
is a durable monotonically increasing fencing epoch assigned atomically
on successful exclusive acquisition, independently validated by the
resource-owning helper. A value stored only in agent memory or a
non-reentrant advisory lock alone is insufficient. Specify how the
helper rejects older generations and how the old primary and old
writer are independently fenced; fail closed on uncertainty. The
generation mechanism, storage and failover guarantees require their
own design and review. No schema is introduced here.

Before any activation, the disposable lab must demonstrate that an
old holder cannot apply a peer or firewall mutation after a new
generation is issued, even if its DB connection is lost or stale
work survives. Test reordered, delayed and replayed operations and
failover/lock loss; the independent quarantine must remain closed.
No live effect is authorized until fencing, firewall isolation,
ownership and lab checks pass and the user separately approves
activation. Single-host dry-run does not waive this gate.

Open implementation details for manager review: exact rustix version,
MSRV and minimal features, final privilege/credential-delivery plan,
timeout and supervisor cleanup mechanics, and later fencing design.
The design consumes no migration: 0016 remains reserved for network
applied-state infrastructure and 0017 for Phase 6B. Do not create a
placeholder migration just to fill the sequence.
