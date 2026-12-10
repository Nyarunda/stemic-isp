# Phase 3D.2B.42 — 5C2b1 scoped witness descriptor and trace contract

Preparation only. Base 3074a50, schema 34, 0035 unused.
All eighteen prior execution switches and the new acquisition
switch remain False. No VM access, service or package installation,
interface change, packet capture, trace invocation, root dry run,
reboot, teardown, 3B or 3C. No standalone execution entrypoint.

## Acquisition boundary

The fixed child-side ingress acquisition candidate derives the target
only from the reviewed synthetic case, phase, nonce and endpoint
manifest. It requires the actual boot-bound local approval, all
existing execution interlocks, an explicit acquisition review and
linkup_authorized, validates the complete installation, enters the
exact pinned child user/net namespace, and checks the interface index.
No host capture, caller-provided descriptor, arbitrary target, or
promiscuous/all-interface mode. A separately opened ordinary UDP
reference socket supplies the namespace cookie and fixed interface
query; the capture socket's cookie is never its own reference.

Acquire the packet descriptor with protocol zero in the already
entered fixture namespace; bind it to the fixed interface and
approved family protocol, and set nonblocking before sealing.
Initial child-root authority is needed for acquisition, not retained
by the witness. Drop to the dedicated packet_witness mapped identity,
zero all capability sets and supplementary groups, set NoNewPrivs
and install the separate default-deny capture profile. The profile
permits recvmsg only on the capture descriptor, exact readback socket
options, fixed interface ioctl on the reference descriptor and writes
only to checked stdio. No new socket, socket option mutation, send
syscall, exec, process creation, namespace switch, ptrace, descriptor
duplication or descriptor transfer. The packet socket is not
intrinsically receive-only: this restriction depends on the installed
profile. No packet mmap ring is configured. Test actual syscall and
descriptor restrictions on the reviewed kernel. The independent
reference and packet descriptor are closed on exit. The existing
strict window still rejects unexpected traffic, loss, duplicates,
wrong direction, incomplete sequence and IPv6 noise. No MLD filtering.

This is the child-side candidate, not complete owned-child admission.
The exact owner-created child, private ready/result pipes, bounded
polling, reaping, failure dispatch, descriptor provenance and
serialization against close are still required. A trusted local
ready callback is not independent proof of admission. No ordinary
endpoint gets the capture descriptor. No invocation from the
current service loop or standalone main. Do not change switches to
test on the VM. No claim of actual scoped CAP_NET_RAW lifetime or
kernel compatibility before separately approved evidence.

## Separate identities

The optional acquisition_identities extension requires both inventory
and packet_witness roles with distinct nonzero child and host UID/GID
fields, disjoint from existing worker and endpoint roles. Provisioner
map and approval candidate, launcher role validation and probe exact
map checks account for the extension. The inventory collector now
requires its dedicated mapped role instead of sharing observer.
Review actual namespace maps and all role isolation before running.
The new acquisition review flag in the candidate is False.

## OUTPUT trace

The new contract binds the exact synthetic denied OUTPUT case to the
existing fixed direct-child strace argv, reviewed binary digest and
version, namespace/interface and sender identity. No attach option,
arbitrary program, command execution or new ptrace allowance.
The strict result review derives the socket FD from the actual bind
record, checks exact bind/sendto arguments and return values, and
compares the separate sender results. It explicitly returns
unbound_trace_review_not_evidence; caller-supplied bytes cannot prove
an independently acquired trace.

Actual direct-child tracer/tracee launch and private trace pipe,
unique identity/process confinement, tracee sandbox and exit/reap
provenance remain OPEN. In particular do not permit broad ptrace
or remove the existing probe filter to accommodate strace. A
same-UID or root tracer without reviewed target confinement is not
acceptable. Finish these in a separate 5C2b follow-up before 5C3.
No actual tracer invocation in this PR.

## Four #119 design findings: resolution placement

All four must be resolved and reviewed BEFORE 5C3 begins.

| Finding | Decision and review slice |
| --- | --- |
| Single-use collector admission | 5C2b2: bounded repeatable collection rounds under one sealed lifecycle; exact round/role identity, no overlap/reuse of unreaped children, unknown outcomes remain outstanding. A normally expired batch is not ready and cannot authorize action; unexpected timeout, provenance failure, or stale evidence during an active transition requires containment. |
| Watchdog starvation | 5C2b2: parallel or persistent scoped collectors, nonblocking bounded steps in the same owner poll loop; retain guard/heartbeat/readback polling and progress-only watchdog. No detached heartbeat, no sequential 25-second blocking wait. Measure actual scheduling and timing; no automatic deadline relaxation. |
| Offloads | 5C2b3: retain strict veth offload requirements. Prefer a separately reviewed fixed down-only disable step with pinned ethtool, independent exact readback, no link-up or unrelated-device changes. Actual kernel fixed-feature behavior must be evaluated; if required features cannot be disabled, stop rather than weaken the requirement. No write step or installation authorized now. |
| Approval fields | 5C2b3: separately reviewed protected local preflight producer for exact tool paths/versions/digests and independently obtained complete interface feature maps. Bind the reviewed values into the non-authorizing candidate and active validation, including size limits and dependency provenance. Never adopt the tested collector's own output as its expected baseline or promote review flags automatically. |

The remaining owned packet-window and direct-child tracing adapters
belong to 5C2b2/b3 reviews as needed. No 5C3 until those and the
four findings are closed by reviewed code. 5C3 still needs reciprocal
FD-bound pin verification, complete down/up network readback, fresh
guard/owner/reader evidence and serialized controlled link transitions.
5D remains fault/reboot/teardown/root dry-run protocol.

## Safety and carried findings

Nineteen runtime modules and four systemd unit digests. Existing
exact-commit digest generation covers witness_acquisition_sha256.
Refresh reviewed commit/bytes; no digest refresh grants permission.
DrainInspector.verify remains unconditionally False.

All earlier notes remain open: actual watchdog timing, cgroup
ownership and fsync latency; owner/fallback close serialization;
libsystemd, libseccomp, strace, tc, ethtool and dependency provenance;
separate approval for installation; scoped actuator and NSID helper
confinement; namespace cookie and packet stats; IPv6 noise; down-route,
neighbour, DAD and up-state persistence; complete kernel-reference
drain and previous-boot approval rejection; verified resource and
control cleanup and management/unrelated controls. No failed route
lookup is evidence of denial. If identity cannot be verified:
**isolation unverified, use the console**; attempt the other verified
peer independently. Parallel closure and measured timing before 3C.

Offline CI checks dedicated role mapping, exact target and gates,
capture profile restrictions, fixed trace contract and strict
candidate trace parsing. No actual socket, trace, service or lab
operation in CI. Green CI is not kernel or runtime proof.
