# Phase 3D.2B.36 — PR 5A: owner loop and drain inspection

**Preparation only. No execution approval.** Base main f50bd38,
schema 34. Follow-ups 1–4 have been reviewed and merged.
All twelve previous execution switches and the new owner-loop
switch remain False. No VM access, installation, packet capture,
tracing, root dry run, reboot, teardown, 3B or 3C. Owner self-review
remains the explicit independence exception.

## Scope and reason for splitting PR 5

Runtime integration is too large for one security review. This
first slice addresses the three priority findings on #113. It
does not supply the remaining live service wiring or certify
whole-tree drain. Each subsequent slice needs its own review
and merge; no approval to execute follows from any merge.

## Supervisor protocol and loop

SupervisorFrames uses the existing strict heartbeat validator
only for supervisor_heartbeat_not_proof. It recognizes the exact
five terminal/diagnostic event types emitted by contain_3a,
validates their fields and monotonic order, and preserves bounded
diagnostic event names. Terminal events are valid protocol but
always demand containment; never refresh heartbeat or certify
drain. Unknown, malformed, replayed, oversized or late frames
also demand containment. A later heartbeat cannot clear a fault.

SupervisorPipe is a gated candidate reader for an independently
authenticated nonblocking supervisor pipe and pidfd. It checks
pipe identity, reads bounded chunks, classifies complete frames
and reports death/pipe loss. owner_step feeds that reader before
checking the heartbeat deadline and polling the independent
firewall reader. owner_loop drives that step at the existing
250 ms proposed interval, including when no frames arrive.
Witness faults/timeouts, stop and unexpected errors dispatch
the existing close-and-drain path. No grant or restart. The
loop is not standalone; trusted exact child creation, sole
pipe-writer proof, witness state binding and bounded retention
must still be provided by reviewed runtime wiring. The poll
interval and eight-second heartbeat deadline are not measured
guarantees. Terminal diagnostics may be truncated by process
death; the owner must still close independently.

## Real read-only drain inspection candidate

DrainInspector derives the exact five fixture network namespace
identities and one child user namespace identity from the reviewed
manifest. It checks cgroup population before/after two bounded
host procfs scans, visits each visible thread's net/user namespace
and descriptor identities, rejects fixture membership, and permits
only exact preverified retained namespace FDs of the single-threaded
external owner. Missing approved retained FDs, unexpected holders,
repopulated group, outstanding operations, unreaped children or
ambiguous access are inconclusive. No signals or writes in this
inspector. It does not output raw PID, FD, namespace or address
values. A process disappearing during the scan can fail it safely.

The owner binding now has a concrete read-only inspector instead
of an arbitrary successful drain callback. **Its final verify
method deliberately returns False**, even if visible inventory
checks pass. A procfs scan cannot establish absence of every
kernel-held reference, including sockets created in another
namespace, mount references, and races between tasks. The current
operation-state adapter still requires authentic sealed admission,
exact direct-child reaping and operation tracking. Independent
kernel-reference inventory, mount/descriptor provenance,
exclusive lifecycle ownership and actual root dry-run evidence
must be reviewed before complete drain certification. No release
of pins or verified teardown follows from visible absence.

If peer identity cannot be verified: **isolation unverified, use
the console**. Attempt the other verified peer. Never guess
targets or blindly delete mounts. Refresh exact reviewed commit
and installed-byte digests after every reviewed change; add
runtime_owner_sha256. Refreshing a digest is not run approval.

## Remaining review slices

- 5B: authenticate external owner, supervisor and reader child
  creation, process/pipe provenance, complete operation tracking,
  durable evidence retention and exact systemd unit/stop wiring.
  Root-owned unit must match stemic-3a-fixture.service exactly;
  Restart=no, Delegate=no, KillMode=control-group, separate
  external close-only stop mechanism. Verify owner independent
  of the fixture process tree and no automatic boot admission.
- 5C: scoped independent packet descriptor and direct-child
  trace acquisition, full independent network inventory and
  controlled link-up sequencing against close. No resource
  ACCEPT rule. No link-up lease from stale evidence.
- 5D: verified fault/reboot/teardown adapters and root dry-run
  protocol with previous-boot approvals explicitly refused or
  removed and complete resource and control cleanup. Split
  further if necessary.

The remaining R01–R17 implementation and review gates stay
binding. No later slice is started here. Actual root dry run
and traffic/fault/reboot tests require separate explicit owner
authorization and reviewed implementation.

## R14 findings and carry-forward

- Actuator uid 0 in the child user namespace is a trusted role.
  Seccomp cannot inspect netlink payloads and the existing
  setsockopt/sendto arguments are not tightly constrained.
  Confirm scoped CAP_NET_ADMIN cannot affect host namespaces;
  verify all capability/descriptor boundaries and the NSID helper.
- Measure IPv6 multicast/neighbour noise; unexpected frames stay
  inconclusive unless a separately reviewed accounting rule
  is introduced. Never silently filter noise.
- Pin exact protected strace path, version and digest. If absent,
  stop; package installation requires separate authorization.
- Measure namespace-cookie and packet-statistics behaviour on
  the approved kernel and actual reader/heartbeat/closure timing.
- Verify down-interface routes/neighbours, DAD and persistence
  through controlled link-up; no failed lookup counts as denial.
- Connect actual authenticated witness/readback faults to external
  containment; mock dispatch is not real fault evidence.
- Reboot may erase /run latches but /etc approvals persist.
  Reject stale boot authority or remove it by reviewed procedure;
  no snapshot restore or automatic restart.
- Complete independent process and kernel-reference drain proof
  before teardown; maintain management and unrelated controls.
- Parallel peer closure and measured timing before 3C only.

## Offline CI

Tests use the actual worker emitter schemas for normal and
terminal messages, fragmented frames, replay, heartbeat feed
order, absorbing fault dispatch, retained-handle identity and
incomplete drain refusal. They mock runtime operations; no
procfs scan, process launch, privileged action or VM operation
is performed in CI. Green tests establish contract behaviour,
not actual kernel or VM proof.
