# Phase 3D.2B.31 — fault, reboot and teardown preparation

**PREPARATION ONLY. NO RUN OR MERGE AUTHORIZATION.** Base main 7bcee64,
schema 34. PR #108 is merged. All eight EXECUTION_READY switches
remain False. This PR supplies an offline lifecycle model, not a
real OS fault injector, reboot tool or teardown executor. Even
changing the new switch cannot dispatch a real operation. No VM
connection, root dry-run, packet, namespace, firewall, production,
3B or 3C operation is authorized or performed.

Owner-reported management prerequisites remain completed: dedicated
lab-only provider firewall tested, key-only SSH, VNC off outside
use. Recheck locally during separately authorized preflight, not
from this PR. No public addresses, credentials, local machine/boot
IDs or local approval files in the repository. The owner is both
operator and reviewer; this is weaker than independent human
review. Each sign-off must record owner self-review. AI collaborators
are not independent reviewers. Before 3C nominate a separate reviewer
or explicitly re-accept self-review.

## 1. Lifecycle and fault model

scripts/lab/fault_lifecycle_3a.py is an offline event reducer.
Events have a synthetic boot identity, consecutive sequence, monotonic
capture time, fixed source label and exact required claims. The model
does not authenticate an event source or collect actual observations.
Future trusted local adapters must bind evidence to pinned processes,
descriptors, boot/fixture identity and independently observed state.
No model output grants authority or opens a link.

Starting from down-only, the readiness checkpoint needs all four:
- exact DROP inventory from independent readback while links down;
- active supervisor AND external lifecycle owner, tracked roles and
  live independent readback stream, no containment latch;
- isolated fixture addressing/routing/static-neighbor setup with DAD
  off, reviewed role privileges, no management path and down links;
- independent unrelated-path delivery and management connectivity.

READY is a review checkpoint, not a lease or permission. The eventual
real link-up actuator must revalidate every current prerequisite,
fresh readback and independent owner/supervisor liveness immediately
before the fixed synthetic action, and serialize against close.
No path permits ACCEPT in the resource. Do not change the ordinary
worker's strict link-local policy to get a passing result: actual
target-kernel fixture evidence must be reviewed first.

The synthetic fault matrix covers observer/enforcer/readback exit or
stall, stale readback, unexpected interface or peer identity, policy
mismatch, uncertain write, partial dump, supervisor exit or stall,
descendant stall, first-peer error, latch failure and operator stop.
An independently observed fault latches; no healthy heartbeat clears
it. Record both peer attempts, both exact peer administrative-down
readbacks and both resource-side carrier-loss observations. Only
then is containment evidence a candidate for review. One uncertain
peer blocks acceptance but never excuses trying the other. A lost
carrier alone is not firewall-denial evidence. An unverified result
demands independent console containment, not retry-to-open.

The existing supervisor close_all handler now isolates all ordinary
exceptions per peer and attempts a separate readback even if the
close call raises after the target has been verified. Uncertain ACK
does not become success. Latch write failure does not prevent either
attempt. This does not guarantee progress on interpreter termination,
SIGKILL, machine loss or indefinite blocking; those require an
independent lifecycle owner and measured OS evidence. Sequential
peer closure is retained for 3A; no five-second guarantee.

## 2. Future real fault orchestration requirements

An external lifecycle owner outside the watched process tree must
hold the exclusive fixture lifecycle boundary and pinned descriptors.
The owner must be able to close the two fixed peers independently of
the supervisor, enforcer, observer, probe/readback and DB. The supervisor
cannot certify its own death. A future reviewed close-only actuator
must use minimal scoped privileges and retain no initial namespace
authority or unrelated descriptors in child workers. The operator's
out-of-band console remains the emergency stop path; no software
mechanism can guarantee progress during a whole-VM scheduler failure.

Proposed process tracking: dedicated cgroup v2 subtree for all
fixture worker roles and descendants, no ability for roles to migrate
out or delegate, external owner outside that subtree. Before link-up,
verify the actual hierarchy, membership, pinned identity, write
permissions and complete worker coverage including readback, endpoint
and witness subprocesses. At shutdown use reviewed whole-subtree
termination and verify emptiness (including populated state and
independent process/descriptor inventory), reap direct children,
prove no outstanding operation and no process retained namespace
handles. Do not treat a direct pidfd exit, an empty single process
list or a successful termination request as proof of complete drain.
No cgroup creation, kill, signal injection or system service is
implemented or executed by this PR. Kernel compatibility and
safe identity/cleanup behavior must be reviewed in separate code.

In future tests use only fixed fixture identities and faults,
never caller-supplied arbitrary targets. Observe actual fault
injection, before/during/after controls, all close attempts,
independent policy and carrier readbacks, and actual process drain.
A failed/uncertain fault injection is inconclusive, not a pass.
Do not run the next fault in an old or uncertain fixture; any
subsequent fixture requires explicit review and a fresh lifecycle.
Do not claim root dry-run is a completed traffic or reboot test.

## 3. Verified teardown (ordered, no automatic recovery)

The offline reducer requires this sequence:
1. Stop admission and latch closure. Independently verify both
   exact peers down and resource carriers lost; maintain DROP
   policy during drain. If any identity, close outcome or state
   is unknown, demand console containment. Do not perform blind
   deletion or unmount of an uncertain fixture.
2. Terminate and independently verify the whole fixture process
   tree drained, direct children reaped, no outstanding operation.
   External lifecycle owner remains alive and retains the pins.
3. Revoke bootstrap and active run approvals; prevent auto-start
   or reuse. Preserve protected local redacted evidence and the
   review disposition. Never clear a latch to restart a fixture.
4. Only after closure and drain, remove only verified synthetic
   fixture links, release only owned mounts/pins and close owned
   namespace descriptors. No recursive guessed cleanup, host
   firewall flush, eth0 modification, or deletion of unrelated
   network namespaces. Retain enough local identity evidence for
   independent absence verification.
5. Independently verify absence of fixture namespaces/handles,
   links, mounts, cgroup and active approval. An unmounted name
   alone is not proof that the namespace has no surviving holder.
6. Verify unrelated-path delivery and management connectivity
   and unchanged host management baseline. Keep the unrelated
   control fixture long enough for the post-teardown check, then
   tear it down by the same verified close/drain/identity protocol
   and verify its absence too. Report no final clean-host sign-off
   until all test artifacts, including controls, are verified gone.

The model's FINISHED state is a *resource teardown evidence
candidate*, not actual clean-host proof; the final unrelated-control
teardown and local evidence retention protocol must be implemented
and reviewed by the real adapter. Root-owned logs/evidence explicitly
retained by the operator are not live fixture resources.
Any missing evidence blocks acceptance. The runtime teardown
adapter is a separate mandatory follow-up; no teardown is run now.

## 4. Reboot ordering

The offline model accepts a new boot identity only from the
external boot witness; discard every prior readiness flag, process
state and proof. Monotonic timestamps are scoped to a boot; never
compare them across reboot. Old approval cannot be reused even
if the reviewed commit, host identity and IP are unchanged.
The independent boot reader must observe no old workers, no
auto-start, no restored open policy or usable fixture links,
unchanged management and actual boot ordering. Require explicit
old-boot refusal and post-reboot positive controls. Do not create
fresh fixture authority automatically. A reboot check is not an
authorization to recreate the resource or raise links. No reboot
command, startup unit, service, or recovery endpoint is supplied.

Later runtime proof must cover reboot during down-only provisioning,
after verified policy and synthetic link-up, during fault/close,
and during teardown. Capture via independent operator console
and local boot-bound evidence, not just an after-the-fact status.
Missing/corrupt baseline or stale boot approval must leave the
fixture absent or down; no restore of snapshots or approvals.
No snapshot/restore test permitted. Reboot and root dry-run are
separate explicitly authorized stages.

## 5. Consolidated mandatory pre-run requirements (single gate list)

Status definitions: PREPARED means offline code/design exists, not
actual proof. OPEN means implementation or integration remains.
Every item is mandatory before the appropriate run stage; any
runtime evidence that can only be acquired during a separately
approved root dry-run must be a gate for later traffic/fault/reboot
execution. No owner run approval given. No flag may be enabled
by this PR, CI, a merge or a marker file.

| ID | Requirement and acceptance evidence | Status |
| --- | --- | --- |
| R01 | Fix #108 control-link name collision: distinct fixed names matching control topology; test endpoint pairing, identities, address/family restrictions, wrong names, overlap and source binding. | OPEN |
| R02 | Separate reviewed probe sandbox/launcher: zero capabilities, exact UID/GID maps and fixed namespace/role; permit only required synthetic UDP sockets, not the worker filter; verify effective restrictions and descriptors. | OPEN |
| R03 | Static IPv4/IPv6 neighbors, DAD off for synthetic IPv6 links; verify no RA/autoconfiguration or neighbor-discovery failure masquerading as denial; confirm actual link-local forms before ordinary worker integration. | OPEN |
| R04 | Fixed isolated link-up only after fresh independent full closed-policy readback, active supervisor and external owner, no latch, verified identity and serialized lifecycle; never allow resource traffic. | OPEN |
| R05 | Isolated forwarding/routes and unrelated-control topology, no route or peer to management eth0, no host forwarding/rule changes; actual route/neighbor/path proof for every family/hook/side. | OPEN |
| R06 | Actual independent packet witness (ingress nonce/sequence, independent OUTPUT syscall observation), separately bound process/pipe provenance, receiver readiness and before/after controls; positive delivery in control path, zero denied deliveries plus exact counter attribution. | OPEN |
| R07 | Supervisor death/stall: external lifecycle owner can independently close both peers, detects loss, records actual fault and verified containment; emergency console stop available. | OPEN; offline fault model |
| R08 | Whole-process-tree cleanup: dedicated scoped cgroup/descendant tracking, termination and independent empty/handle/drain evidence, not just pidfd exits. | OPEN; offline order model |
| R09 | Containment actuator privilege restrictions: separate scoped child authority, least privilege, exact capabilities/descriptor boundaries and fixed targets, no initial-namespace cap retention; root dry-run must verify. | OPEN |
| R10 | Verified teardown: close, drain, revoke approvals, remove only identity-verified fixture artifacts, independent absence and post-controls including final unrelated fixture cleanup. | OPEN; offline order model |
| R11 | Both peers always attempted despite per-peer or latch errors; no unknown ACK accepted; real bounded error/timeout and external fallback evidence. | PREPARED ordinary-exception fix; runtime evidence OPEN |
| R12 | Parallel peer closure and measured timing under load before 3C. Sequential 3A is not proof of timed expiry. No 3C implementation here. | OPEN; 3C gate only |
| R13 | Periodic independent full firewall readback and resource-side carrier observation; integrate readback launcher and stream into external supervisor, enforce freshness continuously even on death/stall, no heartbeat substitution. | PREPARED reader; integration OPEN |
| R14 | Root dry-run implementation and separately approved actual cases from #106 section 4: identity/namespace entry, exact privilege drop, sandbox install, actual ip and nft under filter, child privileges, filesystem/descriptors, fail-closed paths. | OPEN |
| R15 | Exact owner-confirmed VM/OS/kernel/nftables, dependency digests and filesystem/mount preflight; provider SSH restricted, keys only, VNC off outside use, console recovery, snapshots/backups off, no snapshot/restore, no production/hub; local approval remains boot-bound. | Owner-reported subset complete; actual local preflight OPEN |
| R16 | Reviewed real fault orchestration and reboot harness: no auto-start, boot-closed ordering, stale approval refusal, independent external observations and positive controls before/during/after each applicable fault. | PREPARED offline model; runtime OPEN |
| R17 | Full end-to-end evidence and owner sign-off, no secret/public-address disclosure, record self-review exception, separate explicit owner authorization for each execution stage. | OPEN; no authorization |

R01–R11 and R13–R17 are 3A blockers at their appropriate
preparation/dry-run/actual-case stages. R12 is an additional 3C
gate, not a reason to begin 3C or assert a measured bound.
The actual root dry-run cannot supply its own authorization.
Prior to asking for any run approval, complete and review all
implementation/integration items and the safe dry-run protocol.
Prior to traffic/fault/reboot execution, require separately
authorized successful dry-run evidence and explicit owner decision.
Never count a mock event, green CI or an owner-reported claim as
actual OS proof.

## 6. Split remaining work into small reviewed PRs

A complete runtime implementation of all of the above is too large
and security-sensitive for this single PR. The current PR is the
offline fault lifecycle/acceptance contract and narrow ordinary
exception fix only. Proposed separate follow-ups, in dependency
order, each as a draft for review before the next:

A. Endpoint naming regression and fixed probe-role launcher/sandbox
   (split further if needed); role maps and exact socket/descriptor
   boundaries. R01–R02.
B. Isolated synthetic fixture networking and controlled link-up
   lifecycle, control namespaces, static neighbors/DAD/forwarding,
   staged link-local evidence integration. R03–R05.
C. Independent attempt witness and readback/evidence process
   integration, control and management witness binding. R06, R13.
D. Minimal scoped actuator and external lifecycle owner, whole-tree
   supervision and error fallback. R07–R09, R11.
E. Runtime fault orchestration, verified teardown and reboot,
   including control cleanup and root dry-run implementation. R10,
   R14–R17. Split fault, teardown and reboot if needed.

Review order may be adjusted to enforce dependency order (external
lifecycle/containment before any link-up can be enabled). All
follow-ups remain preparation only; no actual fixture is raised,
closed, destroyed or rebooted without separate authorization.
No new PR is automatically authorized by this proposal. R12 remains
outside 3A and requires a later separately authorized slice.

## 7. Offline CI

Pure model and mocked supervisor tests cover the complete listed
fault matrix, both peer attempts despite ordinary unexpected errors,
missing policy/wrong source, no early teardown, no direct-child-only
drain, old boot/replay/clock rollback, and missing post-controls.
The model's runtime entry is unconditionally blocked. CI runs no
real fault, signal, reboot, privileged operation or network probe.
Existing worker and fixture switches remain unchanged. No migration.
