# Phase 3D.2B.17 — hotspot activation gate evidence (design only)

Status: PROPOSED; activation BLOCKED. Builds on the merged #76 design,
#82 mock staging, the execution-fencing design (3D.2B.5), watchdog
(3D.2B.6) and firewall quarantine design (3D.2B.7). None of those
documents or existing mock tests constitutes real fencing evidence.
No code, migration, privileges, rule changes, lab execution, real TLS,
RADIUS, WireGuard, MikroTik, payments or activation are authorized.

## Two independent gates, neither sufficient alone

FENCED means the sole resource owner has adopted a committed, strictly
increasing generation bound to the designated database primary,
original lock-owning session/incarnation, helper process/boot identity,
installation, tenant, resource, site/router/trust revision and challenge.
The independent verifier must authenticate these identities and
validate authority at the resource boundary, not trust the caller's
claim. A previous generation cannot execute a later effect, including
a queued or replayed request. The previous in-flight operation must
be confirmed terminated or the old owner independently isolated and
reaped before a successor can adopt. Unknown outcome is quarantine,
not retry permission. A database lease, advisory lock, healthy router
read, expired worker claim or a new process alone is not a fence.

VERIFIED FIREWALL means an independently owned enforcement boundary
starts closed, covers every relevant traffic path in both directions,
and has current evidence of its effective closed rule state and actual
traffic denial for the exact resource and incarnation. The enforcer
must not depend on the controller, helper, database or a stale watch
value to close. No controller route or payment event opens the gate.
Rule acknowledgement is not readback; readback is not traffic proof.
The dedicated resource topology and independent operator management
path in 3D.2B.7 are prerequisites, not optional assumptions.

The existing firewall proposal is for a dedicated gateway namespace.
It does NOT prove that customer access through a remote hotspot router
is fenced: remote local breakout, cached authorization, other links,
IPv6, bridging, offload and local sessions could bypass the gateway.
Before any active design, demonstrate all customer paths are within
the independently enforceable boundary, or independently enforce
the same guarantees at each remote resource. If this cannot be shown,
hotspot activation stays blocked. No script-based fallback.

## Evidence contract and separation

Define a future immutable evidence record with installation/resource,
tenant/site/router identity and current revisions, primary incarnation,
original session and lock identity, controller/helper/enforcer boot and
process incarnations, epoch, challenge, consecutive sequence, capture
and expiry, approved policy hash, result and verifier provenance.
No credential, raw MAC, private key, raw reply or user data in evidence.
Fencing evidence and firewall evidence must be issued by independent
trusted components and refer to the same resource and generation.
No synthetic evidence accepted by a real authority; use disjoint lab
identities and formats. Verification of actual independent identity,
freshness and provenance is a future separately reviewed implementation.

On every future admission/effect, independently verify both gates,
owner authorization, committed entitlement, device/session binding,
unexpired original redeem_by (for first activation), and approved native
expiry enforcement. Recheck before and after bounded execution. Install
no grant until the local deadline is proven. If a gate fails during an
effect, stop accepting new operations, close independently, reconcile
uncertain effects and require fresh recovery approval. Do not let the
application manufacture the evidence that authorizes itself.

Proposed maximum residual gate lifetime is five seconds from last
independently verified capture, as in the watchdog/firewall designs.
This is a target requiring proof, not an existing guarantee. Separate
the short authority gate from the purchased wall-clock expiry. A
kernel-local expiry mechanism is required even if all controllers stall.
If remote architecture cannot achieve the bound, do not substitute
cloud polling, expiry of a DB row or an unverified command.

## Proof ladder and review boundaries

1. Design review now: threat model, ownership, topology, identity,
   invariants, failure matrix and evidence semantics only.
2. Separately approved pure mock model: synthetic DB/session/epoch,
   resource, clock and firewall facts. Prove stale/replayed authority
   and mismatched identities cannot grant, old work cannot consume a
   successor, independent close survives helper loss, and a failed
   condition cannot be converted into an open state by retries.
   These tests prove the model, not a kernel or router.
3. Separately authorized disposable OS lab: pinned isolated resource
   with synthetic endpoints only, independent readback and traffic
   probes, process death/stall, reboot, expiry, partial/uncertain writes,
   and unaffected out-of-band management. No production router or
   customer traffic. No commands, privileges or topology changes here.
4. Separately authorized target-specific native expiry and path proof:
   demonstrate all access paths covered, exact session admission and
   wall-clock expiry, no cached bypass, no offline grants, no script,
   bounded revocation and reboot fail-closed. No real TLS/RADIUS or
   router lab is authorized by this document.
5. Independent reviewer validates reproducible evidence, residual risk,
   and explicit owner approval for each subsequent deployment gate.
   No automatic progression from green CI or an approved design.

## Fail-closed matrix

| Condition | Required outcome |
| --- | --- |
| Missing, stale, future, replayed or mismatched evidence | Reject; keep closed |
| Lock/session lost, primary changed, restored epoch or uncertain commit | Fence old generation; no successor without verified higher epoch |
| Controller/helper dies, stalls, disconnects or has unknown I/O outcome | Independent close; retain quarantine until verified drain |
| Enforcer/observer unavailable, expiry uncertain, kernel state not read back | Keep closed; no renew or automatic reopen |
| Unexpected namespace/interface, path bypass, boot identity or policy hash | Quarantine and require review |
| Wrong tenant/router/trust revision, invalid financial backing, expired pass | No grant; retain financial history |
| Owner approval absent/revoked, clock/expiry proof missing | No activation |
| Recovery requested after fault | Fresh evidence, higher durable epoch, drain, closed readback and explicit authorization |

## blocked_fencing requeue — proposed future transition only

The current mock job remains terminal blocked_fencing (or expired).
No requeue function, job state change or real transport is introduced
by this design. Future recovery must be a separately reviewed,
operator-authorized action, not a healthy tick or retry timer.
Use exact tenant/pass/job identity plus a compare-and-set generation,
fresh scoped gates and explicit authorization for that generation.
Revalidate the original immutable deadline, active tenant, committed
unreversed financial source, correct site/router/trust revision and
verified device binding. An expired pass stays expired; a requeue
never creates a second pass, extends redeem_by, changes duration,
rebinds a device, posts money or grants access.

Reserve a queue slot atomically with the transition, under the same
tenant and global capacity discipline as staging; on full/busy leave
blocked unchanged. Capture a new attempt generation and append a
redacted audit event in the same transaction. Replays return the
existing result; old workers cannot consume a newer generation.
If evidence is stale by dispatch, return blocked without any effect.
No bulk automatic unblock. A future mock-only requeue experiment
must continue to end blocked_fencing/expired and cannot count as
activation approval. Real activation needs a separate implementation
and all evidence gates above.

## Outstanding decisions

Independent helper/verifier/enforcer privilege boundaries, resource
topology and path proof, durable generation across database restores,
native expiry semantics, acceptable measured residual exposure and
operator recovery workflow require owner and security review.
Next migration is 0033 or later after coordination; this document
consumes none. All live operations remain prohibited.
