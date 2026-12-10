# Phase 3D.2B.41 — 5C2a scoped kernel inventory

Preparation only, base 2a28943, schema 34, 0035 unused. All seventeen
existing execution switches and the new collector switch remain False.
No VM access, installation, service activation, capture, tracing,
interface mutation, root dry run, reboot, teardown, 3B or 3C.

## Scope and independence

Split 5C2 into inventory and tool provenance first, then separately
reviewed packet descriptor acquisition and direct-child tracing.
This slice contains no packet socket creation, tracer attachment
or link-up executor.

The new collector runs in a separate direct child of the trusted
external owner, not in the owner process. The existing private
admission barrier verifies fixed fixture cgroup membership before
release, tracks pidfd and stdout pipe, and refuses repeated roles
or sealed admission. Exactly five inventory roles can be admitted,
one per fixed namespace. None is started by the current owner service.
The candidate parent receives a bounded single frame from the exact
owned child's pipe and verifies successful exit/reap, namespace,
boot, generation, monotonic collection start/end and canonical
approval digest. An uncertain outcome remains tracked and seals
admission; the batch candidate dispatches containment on failure.
No external arbitrary command/namespace/PID is accepted.

The collector verifies the approved installed runtime, initial host
context and the fixed user/net pin mapping before entering the
fixture child namespaces. It drops all capability sets, groups and
unrelated descriptors and sets NoNewPrivs, then installs a distinct
default-deny inventory profile. It verifies scope/identity/caps/
seccomp/boot before and after each fixed read-only command. The
profile permits ordinary subprocess creation and exec plus limited
route/generic netlink and datagram ioctl for trusted tool queries.
No packet socket, namespace switch, ptrace, mount or signal syscall
is permitted. A tool timeout is uncertainty requiring fixed-group
containment, not permission to add a signal syscall.

This is a trusted-code sandbox, not a hostile-code-proof one:
seccomp cannot check exec paths or netlink/ioctl payloads. It
currently uses the existing mapped zero-cap observer UID, not a
new dedicated inventory UID. Separate mapped identity, complete
tool-child lifecycle/descendant provenance, actual syscall and
kernel permission boundaries, and installed dependency integrity
remain mandatory review requirements. No automatic fallback to
CAP_NET_ADMIN, initial root or broader sandbox if a query fails.
A missing/denied query is inconclusive. The collector emits actual
read-only tool results in a local private pipe only; never export
raw namespace identities, addresses or other inventory data.

Collection currently has a proposed five-second per-child bound
and an unchanged one-second total prelink freshness limit measured
from the oldest sample start. Sequential collection may fail this
limit and can overlap watchdog deadlines. The batch is not yet
integrated into the service polling loop; final orchestration must
provide bounded scheduling and authenticated ownership without
masking watchdog stalls. No freshness relaxation or reusable lease.
No full independent reciprocal FD-bound peer verification, up-phase
inventory or link transition is supplied here.

## Traffic control and offload

All fixed interfaces including down loopback are inspected.
Require exactly one root noqueue qdisc per interface with the
expected handle and no unexpected options; reject all other qdisc
forms, including ingress/clsact. Root/ingress/egress filter results
must be empty on every interface. No filter exception or silent
discard. Existing network validator still requires the exact down
inventory and explicit routes. Unknown JSON metadata fails closed.

ethtool -k is parsed into the entire named on/off/fixed feature map.
Require exact per-namespace and per-interface reviewed maps and
explicitly disabled veth checksum, aggregation and segmentation
features plus related named feature families. The already-down
loopback's map must match exactly, but its immutable flags need
not all be off. No offload or tc mutation is added. This strict
candidate may refuse current veth defaults or kernel fixed features.
The operator must review actual kernel output and any separately
proposed fixture configuration; no lowering the requirement merely
to produce a pass. No claim that feature names alone prove all
hardware/software forwarding paths absent. BPF and reciprocal
peer confinement, full up-state readback and route persistence
remain required.

## Tool provenance

Fixed paths for ip, sysctl, tc, ethtool and strace are mandatory in
the separately reviewed active approval inventory_tools map, with
exact SHA-256 and exact first-line version output. No arbitrary
path, shell command or user-supplied arguments. Protected root-owned
non-symlink regular executable files, one link, no setuid/setgid,
bounded bytes, stable stat and digest are verified before entering
scope and after acquisition. Each exact version query is executed
only in the scoped candidate; no strace attach or trace invocation.
Missing binary, version or digest mismatch fails closed. The
approved complete feature maps are a separate inventory_offloads
binding. These values need local preflight evidence and explicit
review; no automatic producer of machine-specific digests or
offload authority, no package installation. Pin executable
dependencies including libsystemd and systemctl before run;
hashing the executable does not pin shared libraries or guarantee
a stable installation against privileged concurrent changes.

inventory_collector_sha256 extends the existing module registry:
eighteen runtime modules and four unit digests. The non-authorizing
candidate sets inventory_collector_reviewed False. The existing
exact-commit utility covers the module automatically. Refresh all
reviewed source/installed digests; local tool digest values remain
separately reviewed inputs.

## MLD diagnostic correction

Recognize a single bounded IPv6 Hop-by-Hop header with ICMPv6 as
its next header and a plausible MLD type at the resulting offset.
Reject malformed/truncated/oversize or chained extension headers
for this diagnostic. This is a label only, not ICMP validation,
not a permission, filter or accepted packet. Unexpected traffic
remains inconclusive; no change to strict probe or counter
attribution. Actual IPv6 noise measurement remains a dry-run task.

## Next and open gates

5C2b: dedicated scoped packet acquisition and receive-only
descriptor provenance, fixed direct-child tracer and independently
owned acquisition lifecycle. strace version/digest preflight is
prepared here; actual tracer adapter and receive-only sandbox
remain open. 5C3: complete down/up readback and controlled link-up
only after actual scoped acquisition, owner/close serialization,
fresh guard/owner/reader evidence and complete routing/peer proof.
5D: fault/reboot/teardown/root dry-run protocol. No link-up authority
in this PR. DrainInspector.verify remains unconditionally False.

Carry all prior notes: watchdog timing margin (systemctl, fsync,
collection), owner/fallback containment serialization, libsystemd
provenance, systemd cgroup ownership, scoped actuator/NSID helper,
IPv6 noise, actual namespace cookies/packet statistics, down
route/neighbor behavior and DAD, full kernel-reference drain,
previous-boot approval rejection, resource/control cleanup and
management/unrelated controls. Never treat failed routing as
packet denial. **Isolation unverified, use the console** if
identity cannot be verified; attempt the other verified peer.
Parallel closure and measured timing before 3C.

Offline tests cover tool manifest and byte mismatch, qdisc/filter/
feature refusal, child binding, stale batch containment, admission
sealing, sandbox catalogue, MLD diagnostic and hard gates. No actual
tool or service execution in CI. Green CI is not kernel proof.
