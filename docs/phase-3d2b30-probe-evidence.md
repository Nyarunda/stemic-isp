# Phase 3D.2B.30 — packet probes and independent evidence preparation

**Preparation only. No execution or merge authorization.** Base main
61d4a9c, schema 34. Seven preparation switches remain False (worker,
IPv6 fixture, launcher, provisioner, supervisor, evidence and UDP
endpoint). No VM access, namespace or firewall changes, packet
transmission, real device or production activity. Owner-reported
management preconditions remain unchanged. Owner self-review is
recorded explicitly; AI collaborators are not independent reviewers.

## 1. Fixed probe matrix and positive controls

The UDP endpoint candidate uses only locally approved synthetic
addresses on the fixed fixture namespaces, fixed source/destination
ports and a 32-byte case/phase/nonce/sequence payload. No address,
credential or real approval record is added. Three datagrams per
window, no raw socket, DNS, arbitrary payload or destination. Endpoint
roles must have separate non-root identities, zero capability masks,
no supplementary groups and a reviewed probe-specific sandbox.
Existing launcher seccomp permits netlink only; do not broaden the
worker filter. The separate probe role launcher, mappings and
namespace setup remain integration prerequisites.

| Hook | Direction cases (each IPv4 and IPv6) |
| --- | --- |
| INPUT | left to resource, right to resource |
| OUTPUT | resource to left, resource to right |
| FORWARD | left to right, right to left |

Twelve cases. UDP is the first bounded 3A packet fixture, not proof
of every protocol or every bypass path. Before and after each denied
window run the same sender/receiver binary and payload shape on the
separate unrelated synthetic control path, same family/direction,
with distinct nonces. Both controls require all three sends,
independently witnessed attempts and all three matching deliveries.
The control namespaces must be distinct from resource, peers and
host. Local synthetic address ranges may be reused only in these
disconnected control namespaces. No ACCEPT rule in the resource,
even for calibration. Independently confirm management connectivity
before/after each case, and during fault cases in the later harness.

The receiver binds before sender start; a completed bounded receive
window must be independently observed. Bind case, phase, nonce,
endpoint, sequence and source address/port; reject unexpected,
duplicate or truncated datagrams. No receiver ready/completion,
missing observer, failed route, ambiguous send, or incomplete
positive control may count as denial. For OUTPUT only, the actual
kernel may return a local permission-denied send error; do not
assume that error proves firewall denial. Require an independent
syscall observation and matching OUTPUT counter evidence. INPUT and
FORWARD require independent ingress observation on the specific
resource link. A successful send alone is not arrival evidence.

## 2. Independent firewall and carrier readback

The readback candidate runs as the existing separate readback
identity, not as the enforcer or observer. It periodically collects
complete fixed-policy nft JSON inventories and pinned topology
before/after, verifies counter monotonicity, and checks both
resource-side interface identities and administrative and carrier
states (UP/LOWER_UP and operstate). It uses the existing strict
down topology and the separate, still-unmeasured IPv6 up fixture
rather than silently allowing link-local metadata in the worker.
The candidate readback loop emits a sequence, monotonic sample
start/finish, per-hook packet/byte counters and redacted carrier
state. No raw rules or IPs in exported frames.

Proposed collection interval one second after each completed sample;
maximum sample duration 15 seconds and maximum completed-sample
gap 20 seconds. These are review limits, not measured detection or
closure guarantees. A separate bounded continuity ledger rejects
stale/replayed/skipped samples, time rollback, counter rollback,
unknown carrier or missing frames; on fault it latches and cannot
resume. The external supervisor must drive the ledger even when
the reader stalls or dies. An observer heartbeat is not a firewall
readback. No cached sample grants permission.

Carrier is recorded on both resource links. For a usable denied
probe case both links must have administrative UP and carrier UP;
a disconnected link is not a firewall-denial result. After a
containment fault, the future harness records peer administrative
down and resource carrier loss as separate observations, not as
an implication that every packet was denied. The current readback
candidate does not replace the close-only peer actuator.

## 3. Evidence acceptance, not authority

Collect independent full readbacks bracketing each denied window
and retain every intermediate readback. Require a continuous
sequence, monotonic time, exact closed policy, and complete matching
counter delta for the intended hook. In a quiet serialized window
expect exactly three packets and their IP+UDP+payload bytes in
the intended counter, zero delta in other hooks. These are
explicit hypotheses about actual kernel counter accounting; if
the approved kernel accounts differently, or background packets
(DAD, multicast, etc.) cause extra counts, mark inconclusive and
review rather than adjust a result to pass. Counters alone cannot
attribute packets by nonce. They must be combined with distinct
attempt witness, receive results and working controls.

The evidence contract assembles separate sender, receiver-ready,
receiver-complete and independent witness events, validating their
case/nonce/endpoint/time order and complete sequences. A future
trusted local orchestrator must bind each frame to its distinct
pinned process/pipe and exit status and bound frame acquisition.
An arbitrary dictionary or caller assertion is not independent
evidence. The current code only returns candidate_denial_evidence,
not a completed lab pass or activation permission. Missing traffic,
incomplete or uncertain evidence, unexpected delivery, unexpected
counter deltas, stale readback or broken controls fail the gate.
Keep local per-case raw redacted records for owner review; export
only bounded counts/results and no public IP, local identifiers,
credentials or raw packets.

## 4. Explicit outstanding integration

This draft includes actual fixed UDP send/receive and periodic
readback candidates and a strict evidence assembler, but **not
a runnable end-to-end probe collector**. The following must be
implemented and reviewed before execution:
- Separate pinned, zero-capability endpoint launcher/UID maps and
  unrelated control namespace/link provisioner; static synthetic
  address/neighbor/routes and forwarding confined to the fixture.
- Independent witness acquisition of ingress datagrams (matching
  nonce/sequence, family, interface and source/destination) and
  independent OUTPUT syscall observations. This draft defines the
  witness contract, not its acquisition. No raw capture privilege
  or ptrace permission is granted here. Choose and separately
  review a narrowly scoped observation mechanism; do not give
  application workers broader capabilities.
- Fixed readback-role launch path, readback process pipe binding,
  continuous external supervision and local evidence retention.
  Down/up phase changes must not bypass strict worker topology or
  the unverified link-local prerequisite; no automatic recovery.
- Management witness, actual route/neighbor/path verification,
  full fault/boot/teardown orchestration, root dry-run and actual
  target-kernel compatibility. No current probe is executed.

## 5. Prior supervisor review follow-ups

Record resource carrier state and periodic independent firewall
readback in this draft. The next fault/reboot/teardown review
must cover both-peer attempts on all unexpected errors, supervisor
death/stall and whole process-tree cleanup, external independent
containment, and actual carrier evidence after peer closure.
Sequential peer closure remains a 3A preparation limitation;
parallelize and measure before any separately approved 3C work.
Trusted-root actuator confinement remains a run blocker. No
five-second proof or actual isolation claim.

## 6. Offline verification and review boundary

Offline CI exercises all twelve case combinations, before/after
control failures, missing observations, unexpected delivery,
counter mismatch, wrong path and carrier, stale/replayed readback,
distinct frame binding, exact payload and hard interlocks.
No real socket, probe, nftables command or lab operation in CI.
No change to existing execution switches, Rust runtime or schema.
Root dry-run and actual 3A run approval remain separate and absent.
Stop at this draft for review; the remaining fault/reboot/teardown
and integration work is not authorized to execute.
