use super::*;

fn scope() -> Scope {
    Scope {
        installation: 1,
        resource: 2,
        tenant: 3,
        site: 4,
        router: 5,
        router_revision: 6,
        trust_revision: 7,
        policy_revision: 8,
    }
}

fn binding(generation: u64) -> Binding {
    Binding {
        scope: scope(),
        generation,
        primary: 11,
        session: 12,
        lock: 13,
        controller: 14,
        helper: 100 + generation,
        boot: 16,
        namespace: 17,
        interface: 18,
        enforcer: 19,
        observer: 20,
        challenge: 200 + generation,
    }
}

fn facts(b: Binding) -> Facts {
    Facts {
        binding: b,
        durable_generation: b.generation,
        primary_current: true,
        session_and_lock_live: true,
        controller_and_helper_live: true,
        progress_known: true,
        enforcer_live: true,
        observer_live: true,
        resource_unchanged: true,
        owner_authorized: true,
        entitlement_committed: true,
        device_verified: true,
        native_expiry_verified: true,
    }
}

fn fence_claims() -> FenceClaims {
    FenceClaims {
        committed: true,
        primary_verified: true,
        original_locks: true,
        sole_resource_owner: true,
        prior_work_drained: true,
    }
}

fn firewall_claims() -> FirewallClaims {
    FirewallClaims {
        closed_readback: true,
        traffic_denied: true,
        all_paths_covered: true,
        independent_enforcer: true,
        native_gate_expiry: true,
        management_preserved: true,
    }
}

fn stamp(sequence: u64, captured_ms: u64) -> Stamp {
    Stamp {
        sequence,
        captured_ms,
    }
}

fn input(generation: u64, sequence: u64, now: u64, action: Action) -> Input {
    let b = binding(generation);
    let s = stamp(sequence, now);
    Input {
        now_ms: now,
        facts: Some(facts(b)),
        fencing: Some(FencingEvidence::from_mock(
            b,
            s,
            FENCING_LAB,
            fence_claims(),
        )),
        firewall: Some(FirewallEvidence::from_mock(
            FIREWALL_LAB,
            firewall_claims(),
            s,
            b,
        )),
        action,
    }
}

fn work(generation: u64, sequence: u64) -> Work {
    Work {
        generation,
        sequence,
    }
}

fn initial() -> State {
    State::provision(scope(), 100_000, 0)
}

fn ready() -> State {
    let t = decide(initial(), input(1, 1, 100, Action::Recover));
    assert_eq!(t.decision, Decision::StayClosed);
    assert!(!t.state.quarantined());
    t.state
}

fn begin() -> Input {
    input(1, 2, 101, Action::Begin(work(1, 1)))
}

fn reject(state: State, i: Input) -> State {
    let t = decide(state, i);
    assert_eq!(t.decision, Decision::StayClosed);
    assert!(t.state.quarantined());
    t.state
}

fn reject_and_retry(state: State, i: Input) {
    let closed = reject(state, i);
    reject(closed, input(1, 3, 102, Action::Begin(work(1, 1))));
    reject(closed, input(1, 1, 102, Action::Recover));
}

#[test]
fn requires_both_gates_and_exact_one_effect() {
    let s = ready();
    let i = begin();
    reject_and_retry(s, Input { fencing: None, ..i });
    reject_and_retry(
        s,
        Input {
            firewall: None,
            ..i
        },
    );
    let t = decide(s, i);
    assert_eq!(
        t.decision,
        Decision::Grant {
            work: work(1, 1),
            until_ms: 5101,
        }
    );
    assert_eq!(t.state.in_flight(), Some(work(1, 1)));
    reject(t.state, input(1, 3, 102, Action::Begin(work(1, 2))));
    let completed = decide(
        t.state,
        input(
            1,
            3,
            102,
            Action::Complete {
                work: work(1, 1),
                confirmed: true,
            },
        ),
    );
    assert_eq!(completed.decision, Decision::StayClosed);
    assert_eq!(completed.state.in_flight(), None);
    reject(completed.state, input(1, 4, 103, Action::Begin(work(1, 1))));
    assert!(matches!(
        decide(completed.state, input(1, 4, 103, Action::Begin(work(1, 2)))).decision,
        Decision::Grant { .. }
    ));
}

#[test]
fn firewall_claims_and_provenance_fail_closed() {
    let b = binding(1);
    let s = stamp(2, 101);
    let good = firewall_claims();
    for claims in [
        FirewallClaims {
            closed_readback: false,
            ..good
        },
        FirewallClaims {
            traffic_denied: false,
            ..good
        },
        FirewallClaims {
            all_paths_covered: false,
            ..good
        },
        FirewallClaims {
            independent_enforcer: false,
            ..good
        },
        FirewallClaims {
            native_gate_expiry: false,
            ..good
        },
        FirewallClaims {
            management_preserved: false,
            ..good
        },
    ] {
        reject_and_retry(
            ready(),
            Input {
                firewall: Some(FirewallEvidence::from_mock(FIREWALL_LAB, claims, s, b)),
                ..begin()
            },
        );
    }
    reject_and_retry(
        ready(),
        Input {
            firewall: Some(FirewallEvidence::from_mock(FENCING_LAB, good, s, b)),
            ..begin()
        },
    );
}

#[test]
fn fencing_claims_and_provenance_fail_closed() {
    let b = binding(1);
    let s = stamp(2, 101);
    let good = fence_claims();
    for claims in [
        FenceClaims {
            committed: false,
            ..good
        },
        FenceClaims {
            primary_verified: false,
            ..good
        },
        FenceClaims {
            original_locks: false,
            ..good
        },
        FenceClaims {
            sole_resource_owner: false,
            ..good
        },
    ] {
        reject_and_retry(
            ready(),
            Input {
                fencing: Some(FencingEvidence::from_mock(b, s, FENCING_LAB, claims)),
                ..begin()
            },
        );
    }
    reject_and_retry(
        ready(),
        Input {
            fencing: Some(FencingEvidence::from_mock(b, s, FIREWALL_LAB, good)),
            ..begin()
        },
    );
    let recovery = input(1, 1, 100, Action::Recover);
    let closed = reject(
        initial(),
        Input {
            fencing: Some(FencingEvidence::from_mock(
                b,
                stamp(1, 100),
                FENCING_LAB,
                FenceClaims {
                    prior_work_drained: false,
                    ..good
                },
            )),
            ..recovery
        },
    );
    assert_eq!(closed.high_water(), 1);
    reject(closed, recovery);
}

#[test]
fn every_current_fact_is_required_including_independent_tick() {
    let good = facts(binding(1));
    for bad in [
        Facts {
            primary_current: false,
            ..good
        },
        Facts {
            session_and_lock_live: false,
            ..good
        },
        Facts {
            controller_and_helper_live: false,
            ..good
        },
        Facts {
            progress_known: false,
            ..good
        },
        Facts {
            enforcer_live: false,
            ..good
        },
        Facts {
            observer_live: false,
            ..good
        },
        Facts {
            resource_unchanged: false,
            ..good
        },
        Facts {
            owner_authorized: false,
            ..good
        },
        Facts {
            entitlement_committed: false,
            ..good
        },
        Facts {
            device_verified: false,
            ..good
        },
        Facts {
            native_expiry_verified: false,
            ..good
        },
        Facts {
            durable_generation: 0,
            ..good
        },
    ] {
        reject_and_retry(
            ready(),
            Input {
                facts: Some(bad),
                ..begin()
            },
        );
        reject(
            ready(),
            Input {
                facts: Some(bad),
                action: Action::Tick,
                fencing: None,
                firewall: None,
                ..begin()
            },
        );
    }
    reject_and_retry(
        ready(),
        Input {
            facts: None,
            ..begin()
        },
    );
}

#[test]
fn rejects_every_binding_mismatch_in_either_proof() {
    let b = binding(1);
    let sc = b.scope;
    for wrong in [
        Binding { generation: 2, ..b },
        Binding { primary: 99, ..b },
        Binding { session: 99, ..b },
        Binding { lock: 99, ..b },
        Binding {
            controller: 99,
            ..b
        },
        Binding { helper: 99, ..b },
        Binding { boot: 99, ..b },
        Binding { namespace: 99, ..b },
        Binding { interface: 99, ..b },
        Binding { enforcer: 99, ..b },
        Binding { observer: 99, ..b },
        Binding { challenge: 99, ..b },
        Binding {
            scope: Scope {
                installation: 99,
                ..sc
            },
            ..b
        },
        Binding {
            scope: Scope { resource: 99, ..sc },
            ..b
        },
        Binding {
            scope: Scope { tenant: 99, ..sc },
            ..b
        },
        Binding {
            scope: Scope { site: 99, ..sc },
            ..b
        },
        Binding {
            scope: Scope { router: 99, ..sc },
            ..b
        },
        Binding {
            scope: Scope {
                router_revision: 99,
                ..sc
            },
            ..b
        },
        Binding {
            scope: Scope {
                trust_revision: 99,
                ..sc
            },
            ..b
        },
        Binding {
            scope: Scope {
                policy_revision: 99,
                ..sc
            },
            ..b
        },
    ] {
        let s = stamp(2, 101);
        reject(
            ready(),
            Input {
                fencing: Some(FencingEvidence::from_mock(
                    wrong,
                    s,
                    FENCING_LAB,
                    fence_claims(),
                )),
                ..begin()
            },
        );
        reject(
            ready(),
            Input {
                firewall: Some(FirewallEvidence::from_mock(
                    FIREWALL_LAB,
                    firewall_claims(),
                    s,
                    wrong,
                )),
                ..begin()
            },
        );
        reject(
            ready(),
            Input {
                facts: Some(facts(wrong)),
                ..begin()
            },
        );
    }
}

#[test]
fn replay_gap_future_and_capture_deadline() {
    let b = binding(1);
    for s in [stamp(1, 101), stamp(3, 101), stamp(2, 100), stamp(2, 102)] {
        reject_and_retry(
            ready(),
            Input {
                fencing: Some(FencingEvidence::from_mock(
                    b,
                    s,
                    FENCING_LAB,
                    fence_claims(),
                )),
                ..begin()
            },
        );
        reject_and_retry(
            ready(),
            Input {
                firewall: Some(FirewallEvidence::from_mock(
                    FIREWALL_LAB,
                    firewall_claims(),
                    s,
                    b,
                )),
                ..begin()
            },
        );
    }
    let delayed = Input {
        now_ms: 5099,
        ..begin()
    };
    let t = decide(ready(), delayed);
    assert!(matches!(t.decision, Decision::Grant { until_ms: 5101, .. }));
    let tick = Input {
        action: Action::Tick,
        fencing: None,
        firewall: None,
        now_ms: 5100,
        ..begin()
    };
    assert!(!decide(t.state, tick).state.quarantined());
    let closed = reject(
        t.state,
        Input {
            now_ms: 5101,
            ..tick
        },
    );
    assert_eq!(closed.in_flight(), Some(work(1, 1)));
    reject(closed, input(1, 3, 5102, Action::Begin(work(1, 2))));
    reject(
        ready(),
        Input {
            now_ms: 5100,
            ..begin()
        },
    );
    reject(
        ready(),
        Input {
            now_ms: 99,
            ..begin()
        },
    );
    reject(initial(), input(1, 1, 100_000, Action::Recover));
    let overflow = State::provision(scope(), u64::MAX, 0);
    reject(overflow, input(1, 1, u64::MAX - 1, Action::Recover));
}

#[test]
fn unknown_completion_and_old_work_cannot_consume_successor() {
    let active = decide(ready(), begin()).state;
    let closed = reject(
        active,
        input(
            1,
            3,
            102,
            Action::Complete {
                work: work(1, 1),
                confirmed: false,
            },
        ),
    );
    assert_eq!(closed.in_flight(), Some(work(1, 1)));
    reject(closed, input(1, 1, 103, Action::Recover));
    let recovered = decide(closed, input(2, 1, 103, Action::Recover)).state;
    assert_eq!(recovered.high_water(), 2);
    assert_eq!(recovered.in_flight(), None);
    let successor = decide(recovered, input(2, 2, 104, Action::Begin(work(2, 1)))).state;
    let quarantined = reject(
        successor,
        input(
            2,
            3,
            105,
            Action::Complete {
                work: work(1, 1),
                confirmed: true,
            },
        ),
    );
    assert_eq!(quarantined.in_flight(), Some(work(2, 1)));
    reject(quarantined, input(2, 1, 106, Action::Recover));
    reject(successor, input(1, 3, 105, Action::Begin(work(1, 2))));
}

#[test]
fn recovery_requires_new_incarnation_and_independently_verified_drain() {
    let active = decide(ready(), begin()).state;
    let closed = reject(active, input(1, 3, 102, Action::Quarantine));
    for b in [
        Binding {
            helper: binding(1).helper,
            ..binding(2)
        },
        Binding {
            challenge: binding(1).challenge,
            ..binding(2)
        },
        Binding {
            enforcer: binding(2).helper,
            ..binding(2)
        },
        Binding {
            observer: binding(2).controller,
            ..binding(2)
        },
        Binding {
            lock: 0,
            ..binding(2)
        },
    ] {
        let t = reject(
            closed,
            Input {
                facts: Some(facts(b)),
                fencing: Some(FencingEvidence::from_mock(
                    b,
                    stamp(1, 103),
                    FENCING_LAB,
                    fence_claims(),
                )),
                firewall: Some(FirewallEvidence::from_mock(
                    FIREWALL_LAB,
                    firewall_claims(),
                    stamp(1, 103),
                    b,
                )),
                ..input(2, 1, 103, Action::Recover)
            },
        );
        assert_eq!(t.in_flight(), Some(work(1, 1)));
        assert_eq!(t.high_water(), 2);
        reject(t, input(2, 1, 104, Action::Recover));
    }
    let undrained = reject(
        closed,
        Input {
            fencing: Some(FencingEvidence::from_mock(
                binding(2),
                stamp(1, 103),
                FENCING_LAB,
                FenceClaims {
                    prior_work_drained: false,
                    ..fence_claims()
                },
            )),
            ..input(2, 1, 103, Action::Recover)
        },
    );
    assert_eq!(undrained.in_flight(), Some(work(1, 1)));
    reject(undrained, input(2, 1, 104, Action::Recover));
    let next = decide(undrained, input(3, 1, 104, Action::Recover));
    assert!(!next.state.quarantined());
    assert_eq!(next.state.in_flight(), None);
}

#[test]
fn earliest_independent_deadline_and_entitlement_cap_win() {
    let state = State::provision(scope(), 200, 0);
    let eligible = decide(state, input(1, 1, 100, Action::Recover)).state;
    let capped = decide(eligible, begin());
    assert!(matches!(
        capped.decision,
        Decision::Grant { until_ms: 200, .. }
    ));
    reject(
        capped.state,
        Input {
            now_ms: 200,
            fencing: None,
            firewall: None,
            action: Action::Tick,
            ..begin()
        },
    );
    let delayed = decide(
        ready(),
        Input {
            now_ms: 110,
            firewall: Some(FirewallEvidence::from_mock(
                FIREWALL_LAB,
                firewall_claims(),
                stamp(2, 105),
                binding(1),
            )),
            fencing: Some(FencingEvidence::from_mock(
                binding(1),
                stamp(2, 107),
                FENCING_LAB,
                fence_claims(),
            )),
            ..begin()
        },
    );
    assert!(matches!(
        delayed.decision,
        Decision::Grant { until_ms: 5105, .. }
    ));
    let tick = Input {
        action: Action::Tick,
        now_ms: 5104,
        fencing: None,
        firewall: None,
        ..begin()
    };
    assert!(!decide(delayed.state, tick).state.quarantined());
    reject(
        delayed.state,
        Input {
            now_ms: 5105,
            ..tick
        },
    );
    reject(
        ready(),
        Input {
            action: Action::Tick,
            ..begin()
        },
    );
}

#[test]
fn failed_recovery_burns_generation_before_success() {
    let closed = reject(
        initial(),
        Input {
            firewall: None,
            ..input(1, 1, 100, Action::Recover)
        },
    );
    // Fresh valid proofs cannot redeem the failed generation. Assert
    // behavior before checking the record so the mutation detects reuse.
    let retried = reject(closed, input(1, 1, 101, Action::Recover));
    assert_eq!(retried.high_water(), 1);
    let next = decide(retried, input(2, 1, 102, Action::Recover)).state;
    assert!(!next.quarantined());
    assert_eq!(next.high_water(), 2);
}

#[test]
fn persisted_high_water_rejects_old_generation_even_with_fresh_identity() {
    // No previous in-memory binding: fresh helper/challenge checks cannot
    // substitute for comparing against the retained durable high-water.
    let state = State::provision(scope(), 100_000, 5);
    let equal = reject(state, input(5, 1, 100, Action::Recover));
    let older = reject(equal, input(4, 1, 101, Action::Recover));
    assert_eq!(older.high_water(), 5);
    let next = decide(older, input(6, 1, 102, Action::Recover)).state;
    assert!(!next.quarantined());
    assert_eq!(next.high_water(), 6);
}

#[test]
fn completion_must_match_successor_generation_not_just_sequence() {
    let prior = decide(ready(), begin()).state;
    let closed = reject(prior, input(1, 3, 102, Action::Quarantine));
    let recovered = decide(closed, input(2, 1, 103, Action::Recover)).state;
    let started = decide(recovered, input(2, 2, 104, Action::Begin(work(2, 1))));
    assert!(matches!(started.decision, Decision::Grant { .. }));
    assert_eq!(started.state.in_flight(), Some(work(2, 1)));
    // Current binding and current proofs, confirmed outcome, same sequence
    // number as the successor: only exact completion identity may reject.
    let old = input(
        2,
        3,
        105,
        Action::Complete {
            work: work(1, 1),
            confirmed: true,
        },
    );
    let result = decide(started.state, old);
    assert_eq!(result.state.in_flight(), Some(work(2, 1)));
    assert!(result.state.quarantined());
    assert_eq!(result.decision, Decision::StayClosed);
    let current = decide(
        started.state,
        input(
            2,
            3,
            105,
            Action::Complete {
                work: work(2, 1),
                confirmed: true,
            },
        ),
    );
    assert_eq!(current.state.in_flight(), None);
    assert!(!current.state.quarantined());
}

#[test]
fn fixed_seed_invariants_and_bounded_state() {
    // Reproducible xorshift64; no random source, no allocation or real time.
    let mut seed = 0x5eed_2026_1209_u64;
    for _ in 0..10_000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let generation = 2 + seed % 100_000;
        let initial = State::provision(scope(), 100_000, generation - 1);
        let ready = decide(initial, input(generation, 1, 100, Action::Recover)).state;
        let active = decide(
            ready,
            input(generation, 2, 101, Action::Begin(work(generation, 1))),
        )
        .state;
        let fault = match seed % 6 {
            0 => Action::Complete {
                work: work(generation, 1),
                confirmed: false,
            },
            1 => Action::Complete {
                work: work(generation - 1, 1),
                confirmed: true,
            },
            2 => Action::Begin(work(generation - 1, 2)),
            3 => Action::Quarantine,
            _ => Action::Tick,
        };
        let mut i = input(generation, 3, 102, fault);
        if fault == Action::Tick {
            let mut lost = facts(binding(generation));
            if seed % 6 == 4 {
                lost.controller_and_helper_live = false;
            } else {
                lost.enforcer_live = false;
            }
            i.facts = Some(lost);
            i.fencing = None;
            i.firewall = None;
        }
        let closed = reject(active, i);
        assert_eq!(closed.in_flight(), Some(work(generation, 1)));
        assert_eq!(closed.high_water(), generation);
        reject(closed, input(generation, 1, 103, Action::Recover));
        let next = decide(closed, input(generation + 1, 1, 103, Action::Recover)).state;
        assert!(!next.quarantined());
        assert_eq!(next.high_water(), generation + 1);
        assert_eq!(next.in_flight(), None);
    }
    assert!(std::mem::size_of::<State>() <= 512);
}

#[test]
#[ignore = "external optimized timing harness only"]
fn decision_cost_sample() {
    // External harness measures the process. No clock or timing in this test.
    const N: u64 = 1_000_000;
    let state = ready();
    let mut grants = 0;
    for n in 0..N {
        let i = if n % 2 == 0 {
            begin()
        } else {
            Input {
                firewall: None,
                ..begin()
            }
        };
        let t = std::hint::black_box(decide(std::hint::black_box(state), std::hint::black_box(i)));
        if matches!(t.decision, Decision::Grant { .. }) {
            grants += 1;
        }
    }
    assert_eq!(grants, N / 2);
    println!("MOCK_DECISION_SAMPLE decisions={N} grants={grants}");
}
