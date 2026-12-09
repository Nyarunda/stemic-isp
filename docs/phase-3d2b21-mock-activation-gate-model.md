# Phase 3D.2B.21 — synthetic dual-gate verification model

Status: mock implementation of proof ladder rung 2 in #88, merged in
PR #99 at 2e6e3cef. Schema remains 34.
No live authorization. No MikroTik, WireGuard, firewall, TLS, RADIUS,
payments, activation, database role, migration or runtime wiring.
Main's schema is unchanged; any later migration must be 0035 or above
and coordinated with parallel work.

## Architecture and decision contract

The dependency-free isp-domain module mock_activation_gate has three
small implementation files: mod.rs (explicit state and transition),
fencing.rs (synthetic fencing format/verifier), firewall.rs (separate
synthetic firewall format/verifier). There are no references to the
API, SQL, network, system clock or existing real adapters. Do not wire
the module into runtime paths. It complements the earlier WG-agent
models rather than replacing their ownership or watchdog policies.

decide(State, Input) -> Transition is the only decision entry point.
Transition contains the next explicit, fixed-size state and one
Decision (StayClosed or Grant). Grant refers to a hypothetical exact
single effect, identified by generation and operation sequence, with
an exclusive model deadline. It is not a network grant or an actual
credential. The caller must retain the returned state and serialize
its use. A healthy recovery is eligible for later evaluation, not
an open gate; Tick, Recover and Complete never emit Grant. StayClosed
means no new effect admitted; quarantined() distinguishes a latched
failure from an eligible state. No reset of a latched generation.

State retains only the provisioned scope (including revision markers),
immutable redemption deadline, durable high-water surrogate, most
recent synthetic time, binding, two last evidence stamps, deadline,
last operation sequence and one optional in-flight work identity.
No collections or allocations in the transition. This is a pure
single-authoritative-state model, not actual persistent storage or a
distributed lock; arbitrary rollback/cloning of State by an untrusted
caller is outside the claim.

Two separately typed immutable evidence values have distinct lab
markers and differently shaped formats. Both must match the current
binding, including installation/resource/tenant/site/router, router,
trust and policy revision markers, generation, primary/session/lock,
controller/helper/boot/namespace/interface/enforcer/observer and
challenge. They check different claims; the fencing marker cannot
substitute for the firewall marker. Evidence constructors are fixture
interfaces, not authentication. Numeric policy revision stands in
for the real approved policy hash, not cryptographic verification.

Every admission/confirmed completion needs consecutive independent
sequences, strictly increasing capture times, no future capture and
age strictly less than 5000 injected milliseconds. Deadlines derive
from capture, not receipt; take the earlier of both proofs and the
immutable redeem_by. Tick never renews and can independently close
on loss of facts or expiry without a helper request. No actual
timer, cancellation, firewall, process or packet behavior is modeled.

A recovery needs a strictly higher generation than the high-water,
matching synthetic committed durable generation, fresh sequence-one
proofs, independently verified drain/closed readback, distinct helper
and challenge from the last admitted generation, healthy current
observations and owner authorization. A same-scope attempted higher
generation is conservatively burned even if recovery fails; retry
needs another higher generation. Wrong, unknown or missing work
completion quarantines without erasing in-flight identity. Only
confirmed exact completion or successful higher-generation drain
clears it. An old effect cannot consume a successor; an old request
can cause a conservative quarantine (availability is not promised).
A scope/revision change cannot be silently adopted in this model.
Recovery across actual scope changes needs a separate reviewed design.

## Review checklist mapping

| #88 matrix / invariant | Synthetic test |
| --- | --- |
| Both gates, exact work sequence | requires_both_gates_and_exact_one_effect |
| Missing/lost primary, lock, helper, owner, entitlement, native expiry | every_current_fact_is_required_including_independent_tick |
| Independent firewall readback, traffic, all paths, management, enforcer and native expiry | firewall_claims_and_provenance_fail_closed |
| Committed fencing/ownership, wrong verifier source, prior drain | fencing_claims_and_provenance_fail_closed |
| All binding identity and revision mismatches | rejects_every_binding_mismatch_in_either_proof |
| Replay, gap, future/old capture, clock rollback, expiry/overflow | replay_gap_future_and_capture_deadline |
| Unknown completion, stale generation and old work versus successor | unknown_completion_and_old_work_cannot_consume_successor |
| Recovery new incarnation, drain and burned epoch | recovery_requires_new_incarnation_and_independently_verified_drain |
| Earliest independent proof deadline and redemption cap | earliest_independent_deadline_and_entitlement_cap_win |
| Reproducible invariant samples; helper/enforcer loss, retry, higher generation | fixed_seed_invariants_and_bounded_state |

The property-style test uses fixed xorshift64 seed 0x5eed_2026_1209
for 10,000 synthetic sequences, not a probabilistic proof of every
possible state. Each failure must latch; all old in-flight identities
remain retained until exact completion or higher verified drain.
The fixed-size state assertion bounds model state, not operating-system
memory or future adapter history. Tests use no real clock or sleeps.

## External measurement and mutation sanity

The standard CI backend job runs scripts/mock_activation_gate_evidence.py.
It compiles a temporary copy of the dependency-free module with rustc
--test -O, runs ordinary tests serially, then measures three process
samples of one million model decisions each (half grants, half
missing-firewall denials). The external measurement runner alone
uses a real monotonic clock. Rust model/tests use only injected time.
Reported wall milliseconds and median ns/decision include process
startup, fixture construction, black_box and harness overhead;
they are not isolated instruction latency or production latency.
The ignored timing test deliberately repeats one fixture state for
independent samples, not a sequence of real permits.

Mutation sanity removes exactly the independent traffic-denial
guard in a separate temporary source copy, requires compilation
success, and requires the named firewall test to fail. No mutation
of checked-out source or weakening of normal CI is permitted.
### Verified CI evidence (2026-12-09)

Source: [PR #99 CI run 48242950207](https://github.com/Nyarunda/stemic-isp/actions/runs/48242950207),
[backend job 148094408325](https://github.com/Nyarunda/stemic-isp/actions/runs/48242950207/job/148094408325),
tested head 64767e8e2198df3300c9a848feffb1844def4d24, merged as
2e6e3cef87fdd7fb131a52906718255fe7357863. All seven standard CI jobs
passed. The optimized external model runner reported:

| Metric | Observed result |
| --- | ---: |
| Ordinary model tests | 10 passed, 0 failed, 1 ignored timing test |
| External test process wall time | 4.701 ms |
| Deterministic invariant sequences | 10,000 |
| Decisions per timing sample | 1,000,000 |
| Timing samples | 3 |
| Sample 1 | 57.657 ns/decision |
| Sample 2 | 57.146 ns/decision |
| Sample 3 | 58.659 ns/decision |
| Median | 57.657 ns/decision |
| Independent traffic-denial guard mutation | Detected |

The ignored test is executed separately by the timing harness; it
is not an omitted functional regression. These are process-amortized
synthetic measurements on that CI run, not an isolated instruction
latency or a guarantee of performance on another machine. The
five-second injected deadline is not proof of real isolation.

### Additional mutation checks (follow-up)

Extend the same temporary-copy negative control to four additional
guards: original-lock evidence, helper liveness, consecutive evidence
sequence and the exclusive deadline. Each mutant starts from pristine
source, must compile and must fail its designated existing test. A
compiler error or an unrelated failure is not accepted. No production
model source changes. Verified in [PR #100 CI run 48244509050](https://github.com/Nyarunda/stemic-isp/actions/runs/48244509050),
[backend job 148099527247](https://github.com/Nyarunda/stemic-isp/actions/runs/48244509050/job/148099527247),
tested head 818da1477c32b1d84fde3ac7e849722e914a0bd0. All seven
standard jobs passed. The five mutants compiled and their designated
tests failed as required; the unmodified baseline passed.

| Mutation | Observed result |
| --- | --- |
| Independent traffic denial | Detected |
| Original lock evidence | Detected |
| Helper liveness | Detected |
| Consecutive evidence sequence | Detected |
| Exclusive gate deadline | Detected |

The same run reported 10 ordinary model tests passed, zero failed,
one separately executed timing test, 6.595 ms external test-process
wall time, and samples of 91.938, 91.956 and 92.113 ns/decision
(median 91.956 ns, one million decisions each). The model source
was unchanged. The variation from the earlier CI run is observed
runner/process measurement variation, not evidence of a code
performance regression or improvement. Neither run measures actual
fencing or firewall latency. These five selected mutation checks
are negative controls, not exhaustive mutation coverage.

The figures above identify the tested commits; this documentation-only
update does not claim a subsequent CI run has already passed.

## Not proven; next authorization boundary

A real authenticated verifier, independently held resource, durable
generation persistence across restores, non-bypassable topology,
actual separate process liveness, kernel/local deadline enforcement,
closed readback and packet denial remain unproven. No network
adapter, firewall command, live TLS/RADIUS, remote router test,
real activation, requeue implementation or migration is included.

Rung 3 requires explicit owner approval of an isolated disposable
OS lab, exact resource and privilege boundaries, independent
observation/readback, failure and reboot proof and unaffected
out-of-band management. The target-specific hotspot/native expiry
proof requires further separate authorization. Green mock CI and
review do not authorize either rung.
