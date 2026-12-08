# Phase 3D.2B.5 — execution fencing (design for manager review)

Status: design only. Base main b1759bb, including migration 0016.
No code, role grants, schema changes, privileged helpers, kernel
operations, deployment scripts or live networking. Migration 0017
belongs exclusively to Phase 6B; this design consumes no number.
Design approval does not authorize lab activation.

## 1. Problem and limits

The merged agent has a protected host file lock, a dedicated pinned
PostgreSQL session advisory lock (int4 pair 0x53545747,1), ownership
checks and a bounded dry-run planner. Migration 0016 adds a durable
database epoch, reporting_enabled/epoch_issued, desired revision and
verified observation evidence. Neither lock verification nor a
database epoch by itself fences a delayed kernel operation. The
WireGuard kernel does not understand our epochs. PostgreSQL failover
can leave an old primary accepting writes, and a restore can roll
a database counter backwards. A successful SQL readiness query is
not permission to open a connection or mutate a peer.

Goal: an old writer cannot execute any subsequent peer or firewall
operation after the new writer's generation is installed, even when
old requests remain queued, replayed, or its database is disconnected.
A failed, cancelled or uncertain operation leaves the path closed.
Do not claim instantaneous kernel revocation on remote DB failure:
there is a finite detection interval and an in-flight operation may
have completed. Explicitly bound it and quarantine independently.
Guarantees require control of the resource and exclusive writer
identity, not merely trusted caller-side checks.

First supported topology is ONE dedicated gateway host, ONE owned
management namespace/interface, ONE resource-owning helper, and one
operator-designated primary. No automatic gateway failover, database
failover or restore-to-service. Multi-host gateway HA is out of scope
until external resource fencing and primary fencing have their own
tested design. A privileged host-root or trusted control-plane
compromise is outside this claim.

## 2. Separate authority and resource ownership

Proposed split:
- isp-wg-agent: unprivileged coordinator. Owns existing host guard and
  pinned advisory session. Plans and requests typed operations; no
  CAP_NET_ADMIN, no direct kernel mutation or arbitrary shell.
- isp-wg-helper (provisional name): sole process with CAP_NET_ADMIN
  restricted to the owned gateway namespace. Owns mutation serialization,
  protected durable fencing journal and a distinct helper-instance OS
  lock. Verifies resource identity independently. No tenant API, no
  general-purpose command execution, no arbitrary destination/interface.
- Independent quarantine supervisor: operator-controlled service outside
  the managed namespace/resource helper. Owns a separate host-boundary
  deny mechanism not dependent on the helper's success. Can close path
  and terminate/reap helper on failure, even when helper is wedged.
  Actual mechanism and identities belong to firewall implementation.

Require a fixed local Unix IPC endpoint in protected directory,
dedicated service UIDs, descriptor/peer-credential validation
(SO_PEERCRED or equivalent safe API), explicit framing and bounded
message size, no untrusted socket clients. Peer UID alone is not
authorization: bind each admitted connection to one live epoch and
one controller incarnation. No shared TCP service, no tenant-provided
arguments, no ability to pass shell commands or arbitrary file
descriptors. Review minimal dependency/sandbox/capability set.
Controller cannot directly open the network path. Helper never
accepts a caller-supplied statement that a lock is held.

The existing host lock must remain held by the original coordinator
until helper confirms all its operations have terminated, or the
supervisor has fenced/reaped helper. Uncertain cleanup retains the
guard (existing quarantine semantics); exit/restart is not permission
to release a possibly active resource. Helper lock is separate from
agent lock, never replace/unlink either while in use. No second
privileged process may change the managed resource. Manual operator
changes require full stop/quarantine and explicit reprovisioning.

## 3. Epoch authority and binding to original DB session

Migration 0016 is already merged and immutable. Its ungranted
wireguard_begin_epoch() is not yet safe to expose to an agent: it
checks enabled, but not exclusive lock ownership. Reporting also
checks epoch/sequence, not the original session. Do not grant these
raw functions to runtime or the CONNECT-only role. A future separate
reviewed migration (next free number only after 0017 coordination)
or equivalent approved DB mechanism must provide narrow wrappers.

Proposed single-session protocol: on the pinned connection which
already owns the exact advisory pair, after host acquisition and
primary/read-write checks, invoke a SECURITY DEFINER issuance
wrapper. Wrapper verifies its own pg_backend_pid(), exact granted
ExclusiveLock, database OID, classid/objid and objsubid=2 using the
existing reviewed pg_locks predicate; no caller PID substitutes.
Check primary/read-write and reporting enabled. Bind issuance to
a helper-created random challenge and protected controller
incarnation, not a caller-selected epoch. Store issued epoch and
session binding atomically in PostgreSQL; commit confirmed before
helper may adopt. Record backend start time or equivalent session
incarnation to prevent PID reuse. Caller cannot choose epoch, token
or expiry. No issue on lock busy, uncertain commit or cancellation.
An uncertain committed epoch is burned, never recovered as a usable
grant by the old run. A fresh run must acquire both locks and obtain
a new epoch.

The future wrapper must make issuance unique per run/session;
repeated issuance calls must not silently grant authority to a stale
connection or reset sequence. Need narrow role/grant review: current
isp_wg_agent lock login is CONNECT-only. Explicitly approve any
additional privileges before wiring; do not grant raw epoch/control
or table writes. Reporting wrapper must validate same original
session/epoch and issue binding before recording evidence; no raw
function grant to bypass checks. Snapshot/revision read functions
remain restricted. No new role or migration here.

Helper independently authenticates the grant and checks it against
the designated primary with its own narrow read-only authority
(or a separately reviewed equivalent verifier). It must verify
committed current epoch, issued/enabled, session identity, lock
holder, challenge, controller incarnation and primary identity.
It cannot prove the other process holds a file lock by trusting a
boolean; independently validate host-lock ownership/identity via
reviewed host mechanism, or design helper-owned admission that
retains its own exclusion until the controller is fenced. Do not
treat a mere file path, PID, or pg_locks lookup without identity
binding as proof. This integration requires manager review.

The verification connection must not use a pool that silently
switches primary or substitute another session for the lock holder.
Pin service endpoint and TLS identity; primary identity includes
an operator-controlled installation/primary incarnation, not merely
a DNS name, certificate or pg_is_in_recovery(). Both sessions must
agree. A connection loss, recovery/read-only result, ambiguity or
changed incarnation invalidates authority; no automatic reconnect
for the admitted run. Read-only helper role must not be able to
issue or record epochs. SQLx credentials protected by existing
credential-file principles, separate service identity.

## 4. Durable resource-side high-water mark

An epoch stored only in PostgreSQL or agent memory is inadequate.
Helper stores highest admitted epoch and installation identity
on protected local persistent storage (not /run tmpfs).
Proposed root-provisioned dedicated directory under
/var/lib/isp-wg-helper; owner helper service UID, mode 0700,
state file mode 0600, one link, descriptor-relative nofollow,
verified filesystem/owner/device/mount, no tenant-controlled path.
Local durable filesystem with tested fsync/rename semantics;
no NFS, no automatic state-file creation after prior provisioning.
Trusted operator provisions initial record explicitly on a clean,
quarantined resource. Missing/malformed/truncated/replaced record,
unexpected install identity, rollback suspicion, full disk or I/O
failure => refuse admission, quarantine, operator investigation.
No default epoch zero on restart or recovery.

Journal record contains format version, installation identity,
gateway ownership identity, highest admitted epoch (positive bigint
range matching 0016), and recovery-required marker. No private
keys, passwords or arbitrary paths. Read/write size fixed and
bounded. Use create-exclusive temp in same verified directory,
write complete record, sync file, atomic rename, sync directory,
re-read/validate committed record before acknowledging admission.
Crash at any stage must leave old or new valid record, or a
fail-closed refusal. Lock held across sequence; no competing writer.
Integrity validation detects corruption, not malicious rollback.
A checksum alone is NOT protection against a restored disk snapshot.

On admission, require new DB epoch strictly greater than persisted
high-water and bound to fresh challenge. Persist it while all
traffic closed and prior work drained; only then admit connection.
Never reuse an epoch after helper or coordinator restart, even if
DB says current. If DB is behind/equal, no mutations, no reporting,
no automatic epoch catch-up loop or reset. Restore requires
operator-fenced old primary/old host and reconciliation against a
trusted external retained high-water. If both DB and local state
are rolled back together the local mark cannot detect it; require
operator re-provisioning under verified quarantine/new deployment
incarnation after fencing old resources. No unattended restore/HA
claim. Keep backups and disaster recovery procedure separate.

Before any actual mutation persist an unclean/recovery-required
marker (can be per admitted run, not per command). Do not clear it
until all operations are drained, paths quarantined or verified
according to reviewed shutdown policy, and durable state accepted.
On process crash/restart always start blocked; even clean marker
does not authorize automatic reactivation. Durable monotonic epoch
writes once per admission rather than every operation; sequence
state within live session need not survive a restart because the
epoch can never be reused.

## 5. Admission and command lifecycle

State machine (proposed):
 Quarantined -> Admitting -> Active -> Stopping -> Quarantined
 Any uncertain failure -> Stopped/RecoveryRequired.
 No transition from Stopped to Active within same run.
 Active here means authority to process bounded typed requests,
 not permission to open management traffic.

Admission sequence:
1. Supervisor verifies independent deny is in effect and blocks
   new/existing management flows, worker remains disabled.
2. Helper obtains its original exclusive resource lock, verifies
   namespace/interface ownership and persistent journal; ensure no
   old helper/child/kernel operation still in flight.
3. Coordinator obtains original host guard and DB lock, verifies
   session and primary. Helper supplies fresh challenge.
4. Committed bound epoch issuance through reviewed wrapper.
5. Helper independently verifies grant, prior drain and quarantine,
   persists strict higher epoch/recovery marker, then acknowledges.
6. Fresh complete desired + observed snapshot; no replay of prior
   commands. Reconcile removals first; verify actual state and
   firewall policy before a future separate authorization step.

A request carries installation/incarnation binding, admitted epoch,
strict next operation sequence (start 1, no gaps), desired revision,
typed operation, and a helper-issued fresh plan/snapshot binding.
No client-selected address/interface/route/port outside trusted
planner and firewall binding. Sequence positive checked arithmetic,
never wrap. Reject wrong epoch, connection, challenge, sequence,
expired request, revision or interface. Do not buffer next commands
while current operation outstanding. No concurrent commands; queue
capacity at most one admitted request. Consume sequence before
dispatch; duplicates/out-of-order must not execute. Uncertain reply
is not permission to resend. A future caller needs fresh observation
and fresh plan; uncertain mutation stops run, not automatic retry.

Per operation helper independently verifies its admission and
persistent epoch, original coordinator identity and DB evidence,
ownership, fresh committed desired revision, expected peer binding
and firewall/quarantine state. Verify desired authorization from
trusted snapshot, not request data alone. Removal authorization
covers unknown/drifted peer on owned interface, never another
interface. Add only an authorized exact /32 and only after complete
fresh observation proves revocations absent. Firewall allowlist
and peer updates serialized by same resource authority; no separate
unfenced writer. Use typed fixed operations only. Independently
check after operation; report verified state only after complete
post-mutation observation. A successful operation result alone
is not evidence; immediately publish report after applied batch.
Batch cap 128 from planner, reobserve/replan after each batch,
but one in-flight mutation at a time. No use of dry-run previews
as grants or evidence.

## 6. Timing, loss and stop protocol

Provisional limits for review, not measured guarantees:
- existing 5s operation hard deadline (including verification and
  completion; subordinate DB queries <=4s, lock timeout <=3s);
- helper admission proof freshness at most 5s, one operation per
  verified proof; no cached proof authorizing a later operation;
- independent supervisor heartbeat/check interval 1s, loss or
  stale proof closes host-boundary path, proposed <=5s detection/
  quarantine objective under healthy local supervisor scheduling;
- one in-flight operation, no automatic retry, no next operation
  when loss/timeout/unknown completion. Watchdog timeout cannot
  preempt all kernel calls. Measure actual worst cases in lab.

No distributed check can make lock loss and a later local kernel
call atomic. The critical protection is exclusive resource writer:
new epoch cannot be admitted while old work is in flight, and
helper serializes validation/dispatch against epoch changes.
When verification fails before dispatch, refuse. When it fails
during/after dispatch, result uncertain; quarantine independently,
stop admitting, cancel and join/reap any child/task, reobserve only
after confirmed quiescence, require new run/epoch. No success
report on uncertainty. Keep host/resource locks until cleanup
confirmed; if cannot confirm, retain authority in stopped process,
supervisor fences/reaps before new admission. Do not claim dropping
an async future stops the kernel or revokes packet flows.

Supervisor's host-boundary deny must precede helper termination,
cover both new and established traffic, survive helper crash and
restart, and not rely on the same ruleset being healthy. Actual
mechanism, failure injection and conntrack behavior are required
in firewall phase. No opening path in this design. On revoke,
rotation, tenant suspension, port/pin change, policy or revision
mismatch, existing flow invalidation belongs to reviewed firewall
and worker lifecycle; database invalidation alone cannot do it.

## 7. Failover and recovery policy

Single host, manual recovery only. Primary identity mismatch,
split-brain suspicion, promoted standby, unexpected database
timeline/restore, TLS failure or DB session loss => quarantine,
permanent stop. No automatic primary discovery or reconnect.
Operator must demonstrate old primary write-fenced (external
cluster/STONITH or documented verified shutdown/isolation),
old coordinator/helper stopped and reaped, old gateway network
path isolated, current durable epoch high-water preserved and
authoritative DB state restored/verified. A read-write SQL check
does not prove uniqueness of primary. If cannot prove, stay off.
Manual recovery may require new installation incarnation plus
independent physical/host fencing; do not authorize rollback of
epoch or replay old work. Multi-host proof requires external
exclusive resource fencing (e.g. infrastructure fencing), beyond
local advisory lock and disk state. No new helper on another host
without independent proof that old host cannot mutate or forward.
Separate design approval required for HA.

## 8. Mock implementation increments (after review)

A. Pure Rust fencing state machine, no new dependencies, no I/O.
   Private admission/operation types; monotonic high-water model,
   explicit quarantine/stop, sequence/epoch/revision validation,
   one in-flight permit and completion/uncertainty. Simulated
   independent verifier and durable-store acknowledgement; never
   label mocks as real proof. No mutation trait to real kernel.
B. Protected persistent journal adapter, tests on disposable
   directories only, crash/partial write/sync fault injection,
   ownership/no-follow and restart high-water. Separate review.
C. Dedicated DB issuance/verification/report wrappers and narrow
   grant plan; next free migration AFTER 0017, only if required,
   coordinate with Claude; test original session vs wrong PID,
   lock key, lost session, read-only/standby, commit ambiguity.
D. Local IPC admission + mock helper command loop, peer identity,
   bounded framing/cancellation, no CAP_NET_ADMIN.
E. Firewall isolation and independent quarantine adapter design
   and mock tests; only after separate review may isolated real
   namespace integration be proposed. Real WireGuard operations,
   actual privileges and activation require owner's explicit
   separate approval and approved disposable lab.

Existing #40 follow-ups can proceed independently: reject snapshot
captured before controller began read; shared allowed-IP limit;
post-mutation observation only when real executor design approved.
Real SQLx TLS/host-lock lab and cargo deny remain outstanding.
No mixed unreviewed changes to billing 0017.

## 9. Acceptance tests / safety claims

Mock tests must demonstrate:
- enable alone not authority; raw 0016 epoch/report APIs ungranted;
- missing/stale/uncertain grant; wrong primary/session/identity;
- higher epoch persisted BEFORE acceptance; failed sync refuses;
- old/equal epoch rejected after restart, stale/replayed/reordered
  command refused even when queued before transition;
- old operation in flight prevents new admission; timeout or lost
  proof stops and retains guards until confirmed termination;
- no two active operations; wrong revision/expired snapshot/foreign
  interface refused; removals verified before additions;
- old reports cannot claim current epoch; dry-run cannot report;
- restart defaults closed; DB epoch behind local journal refuses;
- helper cannot open path without independent firewall proof;
- no keys/credentials or raw commands in logs; redacted event,
  epoch, sequence, outcome, bounded latency and counts only.

Disposable lab (future approval) must include crash after journal
write/before acknowledgement, partial persistence, lost DB after
verification, delayed kernel/child completion, watchdog helper
hang, old primary still accepting writes, stale IPC messages,
host/resource lock contention, and independent quarantine on
failure and restart. Explicitly test that NO old operation can
mutate resource after new epoch admission; if old operation cannot
be proven terminated, new admission must be impossible. Verify
packet-flow denial and conntrack revocation separately. Test
performance at expected fleet size, not just correctness.

## 10. Manager decisions requested

1. Approve single-host/manual recovery scope and independent
   resource owner (coordinator unprivileged, helper only writer,
   separate supervisor quarantine).
2. Approve durable local high-water strategy and restore/failover
   limits; confirm persistence directory/identity and clean
   provisioning/recovery policy.
3. Review session-bound issuance wrapper, independent verifier
   and how to prove host ownership/primary incarnation. No raw
   0016 function grants. Exact SQL schema, role split and
   issuance proof protocol are NOT settled by this document.
4. Approve strict per-operation sequence, single in-flight
   serialization and no auto-retry; review proposed deadlines and
   loss/detection interval, not a claim of instantaneous fencing.
5. Confirm independent supervisor can close paths and prove old
   writer termination; actual firewall mechanism still pending.
6. Approve increment A only (pure mock state machine) as next
   implementation; defer persistent adapter and wrappers to
   reviewed increments. 0017 stays exclusively billing.

The unresolved primary/host identity and independent quarantine
proofs are blockers for any live effect, not reasons to pretend
advisory locks are fencing. No migration, privilege or networking
change in this design PR.
