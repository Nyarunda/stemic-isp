# Phase 3D.2B.37 — PR 5B: owned processes and evidence retention

**PREPARATION ONLY.** Base 21975e1, schema 34. All thirteen
existing execution switches and two new switches remain False.
No live entrypoint, VM connection, service installation, package
installation, process launch, root dry run, traffic, reboot,
teardown, 3B or 3C is authorized. Owner self-review remains the
explicit independence exception. CI uses synthetic or mocked
operations only.

## Owner accounting and admission

The owner-side candidate creates only the fixed supervisor and
down-phase independent reader as its own direct children.
It retains the actual unreaped child PID, pidfd and private
stdout pipe, starts with a private startup barrier, checks the
fixed pinned cgroup and actual child membership before releasing
that barrier, and closes unrelated inherited descriptors before
exec. No caller-supplied commands or adoption of arbitrary PIDs.
A failed startup remains uncertain; closing the barrier prevents
a child that was not admitted from executing. A possibly admitted
child remains tracked for containment and reaping. The supervisor
and its descendants are subject to the fixture group; the owner
stays outside it.

Accounting is single-owner, single-threaded and per-lifecycle.
Role admission is once-only; sealing is absorbing, with no reset
or reopen API. Exact operation tokens account for startup, close,
termination, reaping and retention. An unknown completion stays
outstanding and cannot later be completed as known. Safety cleanup
still attempts its fixed operation if token allocation fails, but
reports uncertainty. No admission based on a successful operation
or a fresh observation. The candidate binds the real owner
accounting state to the existing drain inspector, seals before
close, terminates the fixed group, then performs bounded
waitpid(WNOHANG) reaping of its own exact direct children. An
unreaped child or uncertain outcome remains tracked. The inspector
still requires sealed admissions, zero outstanding operations and
zero unreaped children.

**DrainInspector.verify() remains unconditionally False.**
A direct-child wait and empty cgroup do not prove all descendants,
kernel-held namespace references, mounts, sockets or outstanding
operations have disappeared. Supervisor internal helpers and
future acquisition/actuator operations still require complete
tracking; the current owner ledger is not proof of their absence.
Procfs races remain inconclusive. Define a bounded logged
rescan policy only in a separately reviewed change, never clear
actual remaining-task or retained-handle findings by retrying.

The final owner lifecycle must bind exact pins, boot/generation,
exclusive owner and service lifetime before any admission,
establish a trusted sole-writer pipe, handle owner death,
and serialize the supervisor's own close path with external
close and final stop. A barrier release is not exec success or
readiness. The reader still needs correct sequencing after closed
policy installation. This PR only covers down-phase supervisor
and reader startup; no link-up or witness admission.

## Complete reviewed digest coverage

One fixed registry in launcher_3a.py contains all fifteen
installed runtime modules and their digest fields:

| Module | Approval key |
| --- | --- |
| provision_3a.py | provisioner_sha256 |
| launcher_3a.py | launcher_sha256 |
| closed_only_3a.py | worker_sha256 |
| ipv6_linklocal_3a.py | ipv6_fixture_sha256 |
| probe_udp_3a.py | probe_sha256 |
| probe_evidence_3a.py | evidence_sha256 |
| fixture_network_3a.py | fixture_network_sha256 |
| contain_3a.py | supervisor_sha256 |
| fault_lifecycle_3a.py | fault_lifecycle_sha256 |
| witness_3a.py | witness_sha256 |
| readback_stream_3a.py | readback_stream_sha256 |
| external_containment_3a.py | external_containment_sha256 |
| runtime_owner_3a.py | runtime_owner_sha256 |
| owned_process_3a.py | owned_process_sha256 |
| evidence_retention_3a.py | evidence_retention_sha256 |

Bootstrap validation, candidate production and installed-byte
verification share this registry. Missing/malformed keys are
refused. All new review flags in the generated candidate are
False. The active launcher verifies the entire installed set
against the reviewed digests. Trusted initial import/installation
integrity remains a prerequisite, not guaranteed by checks after
import.

Offline reviewer utility (not an installed runtime module):
`python3 -B scripts/lab/review_digests_3a.py <exact-reviewed-40-character-commit>`
reads only the fixed Git source blobs and emits the exact commit
and fifteen SHA-256 fields. Run in the trusted reviewed checkout
whose registry matches the reviewed commit. It never reads or
writes approval files, generates an active approval or connects
to the VM. Owner independently verifies actual installed bytes,
protected paths, exact commit and all reviewed files before any
separately authorized dry run. No automatic refresh or approval
promotion. Unit fragment and dependency digests are separate
preflight requirements. Refresh again whenever any reviewed file
changes.

## Durable local retention candidate

The sink uses a protected root-only parent under
/var/lib/stemic-lab/3a, an exclusively created boot/generation
directory and exclusive batch filenames. Only exact validated
redacted readback samples, consecutive sequence and phase are
accepted. No raw packets or addresses, credentials or PIDs.
Local boot identity stays local. No overwrite, resume, silent
eviction or repair. File write, flush and file fsync, then
directory fsync must all succeed before acknowledgment. Failure
latches, preserves any partial file and leaves the reader's
original samples intact; no later retry of the failed sink.
The owned polling candidate calls retention as a tracked
operation, and a failed transfer demands containment.

The storage parent, mount/filesystem and ownership protection,
crash behavior and actual fsync latency need independent review
and dry-run evidence. Synchronous writes can stall the owner;
the independent stop mechanism must remain effective even then.
Only the down-phase stream is bound here; phase-transition,
fault and witness evidence retention require later integration.

## Systemd contract and separate stop

Read-only verify_unit checks the root-owned fixture fragment and
its separately approved fixture_unit_sha256, no drop-ins, exact
unit name and ControlGroup, static/no auto-restart configuration,
root user/group, Type=exec, Restart=no, Delegate=no and
KillMode=control-group. No installation or start/stop/restart
command is issued. The required path is
/system.slice/stemic-3a-fixture.service. An active fixed group
must be independently established before the owner admits children.

The separate close-only stop mechanism from #113 remains required:
a root-owned external owner and independent stop service outside
that fixture subtree, exact boot-bound approved pins, close before
whole-tree drain on ordinary stop; supervisor/owner death or
uncertainty invokes independent closure and requires console on
unverified identity. Do not use an ExecStopPost in the killed
subtree as the sole fallback. A static unit alone does not prove
no boot activation. Exact service/anchor lifetime, dependency
ordering, independent watchdog/stop dispatch, authenticated
process/pipe creation and no auto-start must be reviewed before
deployment. The read-only unit contract is implemented; deployable
unit files and external stop wiring are NOT complete in this
slice, and no fake runnable service is shipped. Keep the existing
stop_hook gated. A distinct review of final systemd wiring may
be needed before controlled link-up.

## Remaining blockers and carry-forward

- Full kernel-reference, mount and independent process drain proof;
  no teardown based on visible absence.
- Complete owner lifecycle/stop wiring, supervisor internal helper
  accounting, authenticated phase transition and witness binding.
- Exact protected strace path/version/digest; absent package means
  stop, installation needs separate approval.
- IPv6 multicast/neighbour noise measurement; no silent filtering.
- Namespace cookie, packet statistics and actual reader/heartbeat/
  closure timing on the approved kernel.
- Down-interface route/neighbour acceptance, static neighbours/DAD
  and persistence through controlled link-up.
- Child-root actuator and scoped CAP_NET_ADMIN confinement,
  NSID helper and descriptor/privilege checks; netlink payload
  cannot be constrained by the candidate seccomp profile.
- Actual fault dispatch and bounded independent stop on owner stall.
- Previous-boot /etc approval refusal/removal, verified resource
  and control teardown, management and unrelated controls.
- **Isolation unverified, use the console** if peer identity
  cannot be verified; attempt the other verified peer.
- All R01–R17 gates remain mandatory, with parallel closure and
  measured timing separately required before 3C.

Proposed next: finish service/stop and ownership integration if
needed, then 5C scoped independent packet acquisition/full network
readback/controlled link-up, then 5D fault/reboot/teardown and
root dry-run protocol. Each is a separate review. Do not begin
the next slice until the owner reviews and merges this draft.
No execution approval inferred.

## Offline CI

Tests cover actual owner accounting, one-time admission and
barrier ordering via mocks, permanent unknown operation tokens,
exact direct-child reaping/timeouts, cleanup despite accounting
failure, all digest fields and exact-commit producer, fixed
systemd properties, exclusive retention ACK ordering, failed
stream retention and blocked final drain. No real fork, systemd
command, filesystem write or VM action is performed by tests.
Green CI is not runtime proof.
