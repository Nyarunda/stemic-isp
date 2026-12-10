# Phase 3D.2B.45 — owned ingress-window admission preparation

Preparation only, based on merged #123 (51544c5). Schema 34; 0035
unused. All 22 execution switches remain False. No lab or VM
connection, dry run, installation, deployment, capture, trace,
interface change, reboot, teardown, 3B or 3C. No run approval.

## Scope

This is the first, ingress-window portion of 5C2b3b. It prepares
the owner-side admission/accounting and child pipe protocol. It
does not implement the confined tracer launcher or sender/receiver
window scheduling. Do not consider 5C2b3b complete or start 5C3
without the remaining implementation and review.

The fixed catalogue has 32 ingress witness roles, one per
synthetic case and phase, excluding denied OUTPUT (four cases).
No arbitrary target, command, adopted PID or supplied socket.
Each role and nonce may be reserved only once per lifecycle,
and only one window reservation may be outstanding. The original
owner's irreversible accounting seal and unknown-operation state
are preserved. A window-specific token remains outstanding through
admission, capture, pipe completion and exact successful child
reap. A failure does not free an admission slot or permit retry.

The proposed child launch uses the existing private fork barrier,
fixed cgroup membership check, exact PIDFD and private stdout
pipe. The child would call the existing scoped receive-only
acquisition adapter and emit a ready frame, followed by the
completion frame after the acquisition descriptors are closed.
Both frames bind the exact approved case, phase, nonce, boot,
generation, approval digest, namespace and interface identity.
There is no capture worker startup from the current service loop.

## Mandatory interlock

Both parent admission and child entry have an unconditional
phase-handoff refusal, in addition to all existing execution
gates. A true approval field or a changed execution switch alone
cannot remove this refusal. The currently reviewed down-only
collectors may not coexist with a witness: the future controller
must retire them, account for tool descendants, prove exit/reaping
and independently establish a non-interfering up-state inventory.
Absence from the Python child dictionary is not proof of that
handoff. No link action is implemented. The blocked admission
path is an implementation candidate, not deployable runtime code.

## Nonblocking result protocol

Owner polling uses zero-timeout polls, one bounded read per
reported pipe event and an exact WNOHANG wait only when the
private pipe reaches EOF and the exact PIDFD reports exit.
Ready precedes complete; a successful complete frame alone is
not a completed window. The complete frame must cover the
entire existing six-second capture window and match the strict
witness frame contract. Completion is returned only after
verified child exit/reap and accounting closure.

The proposed ready deadline is five seconds from child start;
completion and reaping use bounded windows (two-second exit
margin). These are unmeasured limits, not a watchdog guarantee.
Late, malformed, duplicate or mismatched frames, unexpected
EOF, descriptor changes or reaping uncertainty latch
containment. A ready event is not permission to launch a
sender. A future owner loop must consume the poller with fresh
guard/firewall/inventory checks and serialize all case actions
against containment. The separate sender and receiver ownership,
exact case ordering and correlation with hook-counter evidence
are still mandatory.

## Confined tracer remains blocked

The existing denied-OUTPUT direct-child trace contract remains
non-authorizing. No new ptrace syscall, attachment mode or
strace execution path is added in this PR. The existing
same-UID sender mapping by itself is insufficient: an owned
strace invocation does not prove that arbitrary other tracees
are unreachable. The next review must establish kernel-enforced
tracee confinement, not merely a fixed argv. In particular
consider a dedicated PID namespace with independently verified
procfs visibility, exact owned tracee lifecycle, no inherited
host descriptors, zero capabilities, fixed tool and dependency
provenance, and independently checked trace and sender pipes.
The actual mechanism requires separate review; no claim that
a PID namespace alone is sufficient. The tracer must not
relax ordinary worker/probe profiles or provide arbitrary
PID attachment, arbitrary execution or access to the host.
If confinement cannot be established, stop and leave OUTPUT
evidence unavailable rather than replace independent trace
proof with sender claims. No denied OUTPUT witness admission
through the ingress roles.

## Review and verification

New owned_witness_sha256 extends the digest registry to 22 runtime
modules plus four unit digests. The new owned_witness_reviewed
candidate flag is False. No migration or runtime unit change.
DrainInspector.verify remains False.

Tests exercise fixed roles and non-reuse, strict frame binding,
partial frames, deadline refusal, child exit status, exact
reaping and the unconditional phase-handoff block, all offline
with synthetic inputs and mocks. They do not prove kernel
behavior or actual privilege confinement.

Carry forward every earlier gate: collector-last startup timing,
down/up phase handoff, watchdog timing margins, cgroup ownership,
systemctl and retention latency, close serialization,
libsystemd/libseccomp/strace provenance and dependencies, separately
approved installations, reciprocal pin and route/neighbor/DAD
readback, strict IPv6 noise handling, kernel cookie and packet
statistics, complete drain proof, reboot approval invalidation,
resource and control teardown and management/unrelated controls.
If identity cannot be verified: isolation unverified, use the
console; attempt the other verified peer independently.
No failure of routing is evidence of denial.
