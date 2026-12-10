# Phase 3D.2B.43 — 5C2b2: persistent inventory scheduling

Preparation only. Base main 7cd3309 (merged #120 and docs-only #121).
Schema 34; migration 0035 unused. All 20 execution switches remain
False. DrainInspector.verify remains False. No VM connection, command
execution on the lab, package or unit installation, capture, trace,
interface mutation, root dry run, reboot, teardown, 3B or 3C.

## Repeatable owned inventory acquisition

Choose persistent collectors rather than repeatable fork admission.
Each of the five fixed namespace roles is admitted exactly once through
the existing owned child barrier, private pipe, pidfd, cgroup and
accounting mechanism. The owner retains the original direct children
until containment and exact reaping. No role recycling, reset or
automatic restart. The children remain separately scoped and run
with the dedicated inventory identity introduced by #120. The bootstrap
must include the acquisition identity mapping before provisioning.

Each child repeatedly collects its full down-state inventory, emits a
single bounded frame with a monotonically increasing sequence, exact
boot, generation, approval digest, namespace and collection start/end,
and pauses 250 ms. A collection is limited to the existing five-second
window, including command results and binary recheck. No input command
channel. Every observation is independently validated for the exact
pin, including routes, neighbours, addresses, sysctls, tc and offload
even when too old for readiness. No raw output is exported. The new
ledger retains only bounded partial-frame state and the latest
validated summary; complete raw inventory evidence retention remains
a separate integration requirement.

The original sequential blocking receive_owned/collect_owned_batch
path is removed, not left as a competing runtime path. Persistent
children are admitted during the supervised service's initial startup
before READY, and only with a separately reviewed inventory_stream
flag and hard gate. Existing direct-child ownership and reaping remain
in force. Binding to the owner loop checks the exact set of children
and their retained nonblocking pipes and pidfds. Missing or changed
records, EOF/HUP, child exit, malformed frames and timeouts are
containment faults; accounting seals and remains uncertain. No reset
of any existing failure or unknown outcome. No PID adoption.

## Nonblocking owner-loop integration

After the normal supervisor/independent firewall reader step, the
owner polls each inventory child's descriptors with timeout zero,
reads at most 65536 bytes per child per iteration, and parses at most
four completed frames per child. Partial frames are bounded. No
select wait for an inventory completion, synchronous child waitpid,
tool invocation or repeated admission in the running owner loop.
Each pin has its own sequence and clock ledger; a coherent candidate
requires all five latest observations younger than the existing
one-second bound measured from each sample start.

A healthy but ordinarily expired observation is not_ready. It never
authorizes a transition. A missing first frame at the proposed
10-second binding deadline or a six-second gap from the last
completed observation is a containment fault. A late frame cannot
recover a liveness deadline. Invalid stale data is still a fault.
The existing watchdog progress check remains on the same owner main
thread after health polling and retention; no detached heartbeat.
A waiting inventory is not a readiness grant. No controlled link-up
exists in this slice.

An active transition means the interval from the first possible
link mutation until independently verified completion of the entire
transition or verified closure after a fault. The future serialized
transition must treat stale evidence during that interval as a
containment demand. A gated require_transition_freshness checkpoint
implements the refusal distinction only; it is not a lease, action
executor or proof that a transition is serialized. Down-only streams
cannot be reused as up-state evidence; phase-change handoff remains
a mandatory separate review before link-up.

## Limits and next review

This resolves the repeated-collection design and removes the
sequential up-to-25-second collection wait from the running owner
loop. It does NOT establish a measured watchdog bound. Startup still
uses the existing synchronous guarded admission, and the systemctl
checks and fsync in the main loop remain blocking. Startup backpressure,
frame sizes, collection CPU cost, pipe polling, actual tool duration,
guard-check duration and watchdog margin must be measured on the
approved kernel. A fault during startup or subsequent collection
must fail closed. No silent freshness extension.

The proposed persistent startup occurs before supervisor/reader
admission, so early buffered inventory may be stale or fail its
liveness deadline when the owner finally binds. This is a safe
refusal, not evidence of usable startup timing. Full reviewed
startup ordering and offload preparation before collection remain
open. A stalled parent or child still requires the independent
systemd close-only fallback and verified cleanup.

The owned packet-window admission/ready/result pipe and actual
confined direct-child tracer remain separate required work after
this inventory scheduling review; no capture child is started by
the new loop. Do not begin 5C3 until that work and the other
#119 findings are reviewed and merged:
- Reviewed fixed down-only offload decision/configuration and
  independent exact readback before any collector starts.
- Independent protected producer of inventory_tools and
  inventory_offloads, validated in non-authorizing candidate and
  active approval tooling; never self-certify collector output.
- Complete owner/close serialization, reciprocal FD-bound pin
  proof, complete up-state inventory and fresh guard/owner/reader
  bindings. No relaxation of the existing strict IPv6 noise rule.

All previous dry-run findings remain: systemctl and sync latency,
libsystemd/libseccomp/strace and tool dependency provenance,
separate installation approval, cgroup ownership, scoped actuator
and NSID helper, namespace cookies and packet statistics,
down-interface route/neighbor/DAD and actual persistence,
kernel-held-reference drain, previous-boot approval rejection,
resource and control teardown and management/unrelated controls.
If identity cannot be verified: **isolation unverified, use the
console**; attempt the other verified peer. Parallel closure and
measured timing before 3C.

The digest registry now includes inventory_stream_sha256, twenty
runtime module and four unit digest fields. The candidate sets
inventory_stream_reviewed False. Refresh against exact reviewed
commit and installed bytes; no authority follows from a digest.

Offline regressions use synthetic observations and mocked owned
pipes: repeated samples, partial frames, replay and overlap,
ordinary expiry versus timeout, late deadline refusal, invalid
stale inventory, exact child death dispatch and bounded zero-time
polling, plus owner-loop ordering before retention/watchdog.
No actual tool, capture, service, fork or VM execution by these
tests. Green CI is not actual runtime proof.
