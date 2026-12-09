# Phase 3D.2B.29 — independent close-only containment supervisor

**Preparation only; no run or merge authorization.** Base main 332d4aa,
schema 34. All five execution switches remain False. No connection
to the VM, actual privileged operation, firewall change, migration,
3B/3C or live infrastructure access. Owner-approved management
prerequisites remain owner-reported. The owner is both operator
and reviewer; each sign-off must state self-review and the weakened
independence safeguard. AI collaborators are not independent reviewers.

## 1. Boundary and lifecycle

The candidate scripts/lab/contain_3a.py is an operator-controlled
process outside the resource network namespace and separate from
the enforcer and observer. It owns the fixed worker launch and
close-only containment sequence, retains peer namespace pins,
and watches direct child process identities via pidfds and bounded
local stdout event frames. No remote endpoint, generic command,
grant, link-up, firewall mutation, or automatic restart is provided.
The supervisor is trusted initial root, not an application service.
Its short-lived actuator/readback children enter only the approved
peer network namespace. They currently retain trusted root authority;
a fully reviewed minimal capability/descriptor confinement of these
children is outstanding and blocks run approval. Worker roles retain
the separate restricted privilege arrangement from #105.

The hard execution interlock is checked before the local approval
or any OS operation. In a future separately authorized run, check
the existing active approval, approved host/boot/kernel, fixed
installed file digests (including supervisor_sha256), and all peer
manifest identities. The operator must bind the supervisor digest
in the protected active record; no actual approval file is shipped.
The supervisor uses an exclusive root-owned boot-local lock file.
Never adopt a stale lock, clear a containment latch or restart
automatically. The final fault/reboot harness must serialize all
other fixture lifecycle writers against this owner.

Before starting workers, independently check both exact peer links
are down. Use pinned namespace device/inode and user namespace
ownership, FD-bound resource namespace ID query, matching reciprocal
ifindices and veth kind. The existing launcher starts enforcer
and observer as separate fixed roles. No interface is raised by
this component. A later reviewed orchestration must establish closed
readback and all peer topology prerequisites before any link-up.
Current namespace and ifindex checks are snapshots: the remaining
lifecycle integration must prevent concurrent replacement between
verification and mutation. No assumption that an ifindex or name is
an immutable device identity.

## 2. Liveness is not permission

The enforcer now emits a liveness-only heartbeat after initial
installation acknowledgment; the observer emits one after each
successful local topology observation. Neither provides independent
proof of actual traffic denial. These are candidate local pipe
events, not a credential, owner authorization or health lease.
Each role has a distinct process/pipe, timestamps must be fresh,
monotonic and strictly increasing, and frames and event types
are bounded. Replay, invalid data, process exit, lost pipe, explicit
containment demand or stalled heartbeat causes a latched close.
An ordinary heartbeat never clears a fault or allows a link-up.

Proposed poll interval 250 ms, startup timeout 10 s and heartbeat
timeout 8 s. These are initial review values, not measured limits.
Existing command reads can consume time; false-positive quarantine
is preferable to accepting stale liveness. Revisit actual bounds
after root dry-run evidence. No five-second isolation claim: that
belongs to a separate 3C approval and is not established here.

## 3. Close-only actuator and readback

On fault or orderly stop, record an exclusive local containment
latch and attempt both peer-link closes, even if the first fails.
Latch storage is in /run (boot-local, not durable across reboot).
Latch write failure must not prevent closure. Do not export local
host/namespace IDs, raw replies or credentials.

For each of the two fixed peer targets:
1. Rebind the resource namespace ID with the actual pinned FD.
2. Enter the verified peer netns in a short-lived trusted-root child.
3. Query the exact ifindex and check name, reciprocal index,
   resource netnsid and veth kind from the kernel response.
4. If still up, use a fixed RTM_NEWLINK request with flags zero
   and change mask IFF_UP only. No other attribute or link-up
   path. Never touch eth0, host routing or host firewall.
5. Require a matching ACK; then a fresh GETLINK readback. Launch
   a separate read-only child for a second observation, not an
   acknowledgment substitute. Unknown ACK is not counted as
   success even if later readback shows down.
6. Both peers must have verified administrative-down observations.
   This is not proof of packet denial or complete isolation;
   the next collector provides independent traffic evidence.

Use no name-based fallback, guessed target, retry-to-open or
arbitrary link deletion. If either target cannot be identified or
a write/readback is uncertain, report isolation unverified and
request operator console containment. Never report success based
on a single peer. No code here performs an emergency VM stop:
that remains an independent operator action via console.

After close attempts, signal the exact watched direct children
via pidfds and reap them with bounded waits. No automatic restart.
Direct-child exit is not proof that every descendant or in-flight
kernel operation has drained. Actual whole-process-tree tracking,
supervisor death/stall handling by an independent external lifecycle
owner, and verified teardown are mandatory in the fault/reboot PR.
An uninterruptible child or uncertain reaping must stop the run.
The closed kernel baseline remains in place; do not flush it.
SIGTERM/SIGINT request a normal stop. SIGKILL or VM loss cannot
be handled by the same process; independent supervision and boot
ordering remain blockers, not guaranteed by this candidate.

## 4. Offline verification and remaining review

Tests use synthetic byte messages, manifest fixtures and mocked
operations only: exact close-only request, peer substitution,
malformed replies, liveness deadline/replay, both-peer attempts
despite one failure, and hard execution interlock. CI does not
start workers, create sockets, change namespace or run an actuator.
The supervisor remains preparation-only and not a complete runnable
harness. Review actual kernel ABI, subprocess and namespace lifetime,
trusted-root actuator boundary, bounded fault paths, and the complete
privilege/drop requirements before any execution decision.

Remaining PRs, one at a time after owner review:
- Independent packet probes and evidence collector, including
  unrelated positive controls and synthetic-only local fixture setup.
- Fault orchestration and reboot harness, including external
  supervisor monitoring and complete teardown/cleanup, root dry-run
  implementation and exact proof of drain and boot-closed ordering.

No run approval is given. No merge, next component or execution
follows automatically from this draft.
