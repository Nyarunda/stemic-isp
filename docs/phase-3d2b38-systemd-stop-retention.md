# Phase 3D.2B.38 — PR 5B follow-up: systemd stop contract

Preparation only. Base bd6ae6e, schema 34. All sixteen execution switches
remain False. No VM access, software or unit installation, service
activation, root dry run, packet capture, tracing, reboot, teardown,
3B or 3C. No automatic approval or restart. Owner self-review remains
the explicit independence exception.

## Unit source and lifecycle candidate

Three fixed unit files live under deploy/lab/3a/systemd. They are review
candidates, not installed units. Every unit specifies root user/group,
system.slice, Restart=no, Delegate=no and KillMode=control-group, with
no Install section. Verify root ownership, protected ancestor directories,
single-link regular fragments and exact digest before any separately
approved local operation.

| Unit | Role |
| --- | --- |
| stemic-3a-fixture.service | Type=exec inert Python anchor; fixed fixture cgroup, never starts workers itself |
| stemic-3a-stop-guard.service | Type=oneshot RemainAfterExit=yes, separate cgroup, gated arm and ExecStop close-only |
| stemic-3a-close-only.service | Type=oneshot independent failure fallback, no dependency that starts fixture |

The anchor validates the approved local context then waits for termination.
It has no admission or link-up authority. Fixture Wants/Before guard;
guard BindsTo/PartOf/After fixture. This proposes reverse stop ordering
for ordinary coordinated stop: guard close-only before fixture termination.
OnFailure on both fixture and guard requests the independent fallback,
which never starts the fixture. The owner must see the exact armed guard
contract and no existing containment latch before admitting either
direct child. The arm path checks the fixture unit MainPID, expected
command line and membership. These are observations, not a pidfd-held
anchor identity or proof that the guard remains armed.

All service roles gate before approval read. The close-only role requires
the approved boot-bound context and exact external guard/fallback cgroup.
It calls only the existing fixed-peer close path; no cgroup termination,
link-up, restart, teardown or evidence flush in that role. An uncertain
result requires console intervention. No worker-group admission lock or
retention acknowledgment is needed by the stop path.

**Not a complete independent owner service or watchdog.** Actual systemd
transaction ordering, active-exited guard ControlGroup reporting, group
lifetime, direct cgroup.procs ownership, failure handling and close
serialization with external owner/supervisor must be verified. A static
unit can still be dependency-started. BindsTo/OnFailure do not guarantee
close-before-death on unexpected anchor/host loss. Guard failure,
concurrent close, prior latch, or stale approval may require the console.
The final owner still must bind and hold the anchor identity, serialize
admission against the persistent latch and independent close, establish
whole-lifecycle ownership and detect owner stall. No claim that these
unit files make link-up safe. Do not start or install them now.

## Digest registry

The shared registry now has sixteen runtime modules, including
systemd_lifecycle_sha256, plus three exact unit digests:
fixture_unit_sha256, stop_guard_unit_sha256 and close_only_unit_sha256.
Bootstrap requires their syntax and the candidate copies them without
promoting any review flag. systemd_fixture_reviewed and
systemd_stop_reviewed remain False in the generated candidate.
The existing exact-commit offline review_digests_3a.py utility reads
the module and unit blobs from Git, emits all nineteen digest fields
and never reads or writes approval files. Installed fragment verification
is separate from module verification. Refresh against the exact reviewed
commit whenever any reviewed file changes. Hashing does not authorize
installation or execution.

## Best-effort final evidence retention

Containment first: close attempts, group termination, direct reaping
and drain inspection return before any final flush is attempted.
The owner records that the containment attempt returned, not that
isolation or drain succeeded. A one-shot post-containment flush may
copy the remaining already-validated readback samples to the existing
protected sink if the sink has not failed. It neither acknowledges
the stream nor clears original samples, failure latches, accounting
uncertainty or the containment outcome, even on successful storage.
A failed sink is never retried; any partial evidence remains local.
No flush in the stop service, and no flush if containment was interrupted
before returning. Storage latency can still delay final reporting after
containment; no bounded fsync guarantee is claimed.

DrainInspector.verify() remains unconditionally False. Visible process
absence, direct-child wait and a vacant cgroup are not kernel-reference
drain proof. No release of pins or verified teardown is authorized.

## R14 findings and outstanding review gates

Measure actual systemd-managed cgroup admission and ownership semantics,
anchor/guard lifecycle and stop ordering, no automatic restart/boot
admission, close failure and independent fallback. Measure sync latency
under load against the heartbeat/readback deadlines, including final
flush latency. A slow disk must not suppress independent close; the
independent owner/stop path must remain effective when retention stalls.
No weakening of safety deadlines to hide a failed dry-run case.

Carry forward IPv6 multicast/neighbour noise, pinned strace version and
digest (installation separately authorized), namespace cookies and packet
statistics, measured readback/closure timing, down-interface route and
neighbour acceptance, DAD and persistence, scoped child-root actuator and
NSID helper confinement, previous-boot approval refusal/removal, complete
kernel-reference drain, resource/control cleanup, and management/unrelated
controls. If a peer identity is unverifiable: **isolation unverified, use
the console**; attempt the other verified peer. R01–R17 remain binding,
including parallel closure and measured timing before 3C.

Next review slices: remaining authenticated owner/service lifetime and
independent stop integration as needed; then 5C witness acquisition,
full independent networking readback and controlled link-up; then 5D
fault/reboot/teardown and root dry-run protocol. Review one at a time.
No execution authorization follows from a merge.

Offline regressions parse unit source, verify dependency contract,
digest coverage, guard readback, fixed close dispatch and hard gates,
post-containment flush ordering, irreversible uncertainty and refused
complete drain. Mocks only for runtime operations; no real service or
lab operation in CI. Green CI is not VM proof.
