# Phase 3D.2B.34 — R06/R13 independent witness and readback

**Preparation only. No run approval.** Base main 1a9cf6d, schema
34. All nine existing execution switches and the two new witness
and stream switches remain False. No VM connection, packet capture,
trace invocation, root dry run, lab operation, 3B or 3C. Owner
self-review remains the explicit independence exception.

## R06 — separate attempt witness

Witness selection is keyed by the approved network namespace
identity and interface name/index, not IP address. The isolated
control pair deliberately reuses synthetic documentation addresses.
An equal address or reused namespace-local ifindex cannot establish
identity. For INPUT and FORWARD, observe the specific resource
ingress interface; for positive controls, observe the receiving
control interface. OUTPUT uses an independent local send syscall
witness, not a nonexistent egress packet.

The new witness module prepares:
- fixed case/phase/nonce-to-witness selection from the complete
  endpoint and reciprocal control manifest;
- strict L3 IPv4/IPv6 UDP parsing of the exact synthetic payload,
  ports, source/destination and sequence; reject fragmentation,
  extension headers, truncation, wrong direction, wrong interface,
  wrong namespace, duplicates and incomplete sequence;
- a bounded actual receive candidate on an already-bound
  AF_PACKET SOCK_DGRAM descriptor. It checks the expected protocol
  and interface, verifies the current pinned namespace and interface
  via a trusted local context adapter, and checks the descriptor's
  SO_NETNS_COOKIE against an independently acquired reference socket
  cookie in that verified namespace. Never derive both cookies from
  the same socket. It verifies a fresh packet statistics window,
  no dropped/unread frames and three exact matching packets over
  the completed capture interval. Unexpected traffic is
  inconclusive, not filtered away. Capture records remain local;
  exported witness frames contain only case, phase, nonce, timing
  and sequence/ingress evidence, no raw packet or host identity;
- a fixed direct-child OUTPUT trace plan and strict bounded parser
  for the candidate strace bind/sendto output. Require the same
  source-bound socket FD, exact destination and payload per sequence,
  successful send or explicit local permission error, and exact
  agreement with the separate sender event. No arbitrary process
  attach, no generic tracer command or invocation in this PR.
  The actual tracer must establish independently observed process,
  namespace, interface and socket provenance and termination.
  Unsupported trace format or permission is inconclusive.

These are candidates, not completed acquisition wiring. The
receive function has a hard gate before any descriptor access.
No standalone runtime entrypoint can launch a capture or tracer.
A dedicated scoped witness launcher must independently verify
pins, establish a receive-only descriptor in the intended child
namespace, drop all capabilities and install a reviewed
receive-only filter that prevents transmission, descriptor
escape or arbitrary exec. Do not widen the application worker
or UDP probe filter. The packet descriptor is itself a sensitive
capability; do not hand it to ordinary endpoints. Cookie and
AF_PACKET ABI, packet stats, capture direction and quiet-window
behaviour need actual separately approved dry-run evidence.
The direct-child tracer requires its own reviewed restricted
launch arrangement with no arbitrary attach and no host ptrace
authority. The actual child tracing adapter is still OPEN; a
trace plan and parser cannot prove an independent trace occurred.
The existing positive control and exact hook-counter acceptance
remain mandatory. A missing packet alone never passes.

## R13 — independent periodic readback integration

The new stream module defines fixed evidence-down/evidence-up
launch plans and a candidate nonblocking pipe/pidfd poll adapter
for the exact child created by the future external owner. No
subprocess starts here. The owner must authenticate the pidfd,
pipe writers, boot and lifecycle generation, and independently
verify the readback role and installed digests. Never reuse an
unbound stream or caller-asserted frame. The existing independent
reader performs full policy/topology and carrier verification;
an enforcer or observer heartbeat cannot substitute.

Bounded frame parsing uses the existing strict ledger. The stream
requires exact sequence, capture time, current phase and
consistent carrier state. A missing startup sample is waiting,
not healthy; startup, readback freshness, process death/pipe
loss, wrong boot/generation, malformed or replayed frame,
counter rollback and uncertain retention latch containment.
Poll even when no frame arrives. No automatic restart, phase
reset or permission from a fresh sample. Proposed startup
deadline is 20 seconds; existing sample maximum and completed
sample gap remain 15 and 20 seconds, respectively. No measured
timing claim. The bounded retention queue clears only after a
trusted local sink acknowledges retention; the actual protected
durable local sink and owner-driven poll loop remain OPEN.
Do not treat an arbitrary callback acknowledgment as durable
storage evidence. The phase transition requires fresh binding
under external lifecycle ownership; no old down sample is a
link-up lease. After fault, independent carrier-loss and peer
down evidence still need the dedicated containment reader.

The user-space readback role retains scoped CAP_NET_ADMIN and
is not kernel-enforced read-only. Whole-process-tree tracking
and independent external ownership belong to the next review.
Independent full network inventory/readback (addresses, static
neighbours, policy rules, all routing tables, offload and
reciprocal pins) is still required; the policy/stream candidate
does not replace it.

## Mandatory carry-forward

Down-interface address/neighbor/route acceptance and persistence
across link-up remain unresolved for the root dry run. Verify
actual isolated routes, DAD and static neighbors, independent
positive control delivery and all hook counters on the exact
reviewed kernel. Do not work around a failure by opening the
resource firewall, relaxing the probe sandbox or assuming a
failed neighbor lookup is denial.

Refresh all approval digests when any reviewed file changes,
including new witness_sha256 and readback_stream_sha256 bindings
for the eventual active local approval and protected installation.
The actual external owner must validate these before launch.
No digest refresh or marker is run approval. If a peer identity
cannot be verified: **isolation unverified, use the console**.
Attempt the other verified peer independently.

R06 is prepared in part: fixed receive candidate and OUTPUT
trace parser; actual descriptor acquisition, direct-child
trace launch and complete provenance wiring remain OPEN.
R13 is prepared in part: independent reader, fixed launch
plan, stream ledger and poll candidate; actual external
owner, protected retention and full network readback remain OPEN.

Follow-up 4 must review minimal scoped containment actuator,
independent lifecycle owner, root-owned systemd unit/cgroup,
no automatic restart and separate close-only stop hook,
whole-tree cleanup and both-peer failures. Integrate the
witness/reader lifecycle boundaries there or split an additional
small review if necessary. Follow-up 5 cannot start until
follow-ups 1–4 are reviewed and merged; complete all remaining
actual acquisition, link-up, fault, reboot, teardown and
root dry-run adapters before seeking execution authorization.
Explicitly refuse/remove previous-boot approval files in /etc
and verify both resource and control cleanup. No 3C; parallel
closure and measured timing remain a later gate.

## Offline verification

Synthetic tests cover namespace/interface mismatch despite
reused addresses, every case/phase target, exact dual-stack
payload, wrong direction, incomplete sequence, fragmented
packets, mock capture truncation/loss/namespace cookie/early
timeout, independent OUTPUT trace binding, partial/invalid/
stale readback frames, boot/generation changes, process
death, retention bounds and hard execution gates. No socket,
trace, process or VM operation is performed by CI. Green CI
does not constitute actual VM proof.
