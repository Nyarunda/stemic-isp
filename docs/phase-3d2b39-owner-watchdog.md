# Phase 3D.2B.39 — supervised owner and periodic guard checks

**Preparation only.** Base ee5d05a, schema 34. All sixteen existing
EXECUTION_READY switches remain False. No VM connection, unit installation
or activation, daemon reload, root dry run, packet capture, tracing,
reboot, teardown, 3B or 3C. This is a narrow follow-up to #116 before 5C;
it does not implement link-up or independent packet acquisition.

## Independent owner service candidate

The fourth review-only unit, stemic-3a-owner.service, is separate from
the fixture, guard and fallback cgroups. It is Type=notify, NotifyAccess=main,
WatchdogSec=8s, WatchdogSignal=SIGKILL, Restart=no, Delegate=no and
KillMode=control-group, with no Install section. It has explicit ordering,
BindsTo and PartOf relationships with the fixture and guard. Owner
admission is separate; neither the anchor nor the guard starts the owner.
An explicit owner start may pull in its dependencies; static is not
proof of no dependency activation. No boot enablement is proposed.

OnFailure points at the standalone close-only unit. ExecStopPost also
calls the existing fixed close-only role from the owner's own cgroup,
including ordinary stop and watchdog failure. Neither path waits on
the owner or its evidence sink. Both use approved pinned peers, never
guessed targets, and claim no drain. Failure still requires console.
The external fallback may be scheduled only after ExecStopPost returns
or times out; do not claim immediate or bounded closure. Review the
actual systemd stop/failure transaction and concurrent close behavior.

The gated owner role verifies the local approved boot context,
systemd_owner_reviewed, an explicit positive lifecycle_generation
in the active approval and an exclusive boot-local owner.lock. No
automatic generation, restart, lock removal or recovery is provided.
It checks the fixture anchor's fixed command line/cgroup, retains
its pidfd, binds the fixed fixture group, creates the owned child
accounting and protected retention sink, and uses the existing
fixed down-phase supervisor/reader admission path. No witness or
up-phase worker admission. The independent reader may still race
baseline policy installation; failure is containment, not success.
No claim of completed runtime integration. The active approval
requires explicit owner review; the non-authorizing candidate
sets systemd_owner_reviewed False and does not choose a generation.

A startup or owner-loop failure never returns healthy status. Owned
cleanup is attempted where bound; the independent close-only service
is the fallback for process death/stall, including storage stalls.
The stop role does not certify drain or release pins. Actual systemd
watchdog and failure-hook behavior, the exclusive owner/admission
binding and serialization against the supervisor and independent
close must be proven before any future link-up.

## Loaded unit readback and watchdog progress

NeedDaemonReload=no is required for the fixture, guard, owner and
fallback readback contracts. The owner checks its own exact MainPID,
loaded failure hook and dependency sets, and checks the guard's
BindsTo/PartOf/OnFailure and required After dependency. The protected
unit fragments must match their reviewed digests. This is not a
complete parser of loaded ExecStop/ExecStopPost command metadata;
exact loaded commands and watchdog signal/stop semantics remain
preflight proof requirements. No daemon-reload is performed.

ServiceMonitor checks before admission and periodically during the
owned retention loop. Proposed guard recheck interval: one second,
including anchor pidfd liveness, exact fixture, owner, guard and
fallback properties, unit digests and absence of containment latch.
Readback error, guard removal or reloaded/mismatched contract latches
the monitor and dispatches the existing owner containment path.
A forced fresh guard/owner check is required before any future link-up;
no link-up adapter exists here, and periodic checks alone are not a
link-up lease. The final owner must serialize that action against close.

Watchdog progress is emitted from the same owner main thread only after
a real polling iteration and retention transfer, a guard check when
due, fresh supervisor heartbeat and independent reader status. Initial
waiting does not send READY. No detached watchdog thread can mask a
stalled owner. The loaded libsystemd sd_watchdog_enabled must report
the expected interval; sd_notify failure is a fault. READY here is
systemd startup readiness only, not lab/traffic approval. The
90-second startup timeout and 8-second watchdog are proposed safety
limits, not measured guarantees. A slow systemctl call, fsync or
containment action itself may exceed the watchdog; the independent
close-only path must remain effective. Pin and review the installed
libsystemd and systemctl dependency versions/digests before run.

## Digests and retention

The existing registry now includes owner_unit_sha256: sixteen runtime
module digests and four unit digests, twenty fields total. The offline
exact-commit digest utility produces the new key automatically; bootstrap,
candidate generation and installed unit verification use the same
registry. Refresh all digests against the final reviewed commit and
protected installed bytes; never promote approval automatically.

The one-shot post-containment final retention behavior is unchanged.
A failed sink is not retried, originals and uncertainty remain.
DrainInspector.verify() remains unconditionally False.

## Carry-forward and remaining gates

Measure actual cgroup.procs ownership/admission compatibility,
anchor and guard active-exited ControlGroup reporting, loaded
unit property format, owner watchdog startup/stall/death and
normal/failed stop ordering, failure-hook dispatch delay and
sync latency under load. Measure both peer attempts, including
when owner is killed during closure. No real failure evidence
exists yet. A missing or unverified peer identity means
**isolation unverified, use the console**; attempt the other
verified peer independently.

All earlier R01–R17 gates remain: scoped actuator and NSID
helper confinement; exact strace version/digest and separate
installation approval; IPv6 multicast/neighbour noise measurement;
kernel namespace cookie/packet statistics and readback timings;
down-interface routing, DAD, static neighbour setup and persistence;
full kernel-reference drain; previous-boot approval refusal/removal;
verified resource/control teardown and management/unrelated controls.
Parallel closure and measured timing remain required before 3C.
5C independent packet acquisition, full network readback and
controlled link-up still requires separate review and completion
of unresolved owner/close serialization and live proof prerequisites.
5D fault/reboot/teardown/root dry-run protocol remains pending.

Offline tests extend the existing systemd CI step. They parse unit
source and mock loaded property checks, guard interval/latch,
watchdog progress, owner loop fault dispatch and hard gates. No real
systemd command, notification, fork, storage write or VM operation
is performed in these tests.
