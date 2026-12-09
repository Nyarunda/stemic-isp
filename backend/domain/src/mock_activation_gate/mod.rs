//! Pure synthetic activation-gate model, proof ladder rung 2 only.
//! No I/O, actual authority, credential, real time, or runtime integration.
//! All state is explicit and bounded; a caller must retain the returned state.
//! A mock Grant is a hypothetical one-effect permit, never network access.

mod fencing;
mod firewall;

pub use fencing::{FenceClaims, FencingEvidence, FENCING_LAB};
pub use firewall::{FirewallClaims, FirewallEvidence, FIREWALL_LAB};

const LEASE_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub installation: u64,
    pub resource: u64,
    pub tenant: u64,
    pub site: u64,
    pub router: u64,
    pub router_revision: u64,
    pub trust_revision: u64,
    pub policy_revision: u64,
}

impl Scope {
    fn valid(self) -> bool {
        [
            self.installation,
            self.resource,
            self.tenant,
            self.site,
            self.router,
            self.router_revision,
            self.trust_revision,
            self.policy_revision,
        ]
        .into_iter()
        .all(|id| id != 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub scope: Scope,
    pub generation: u64,
    pub primary: u64,
    pub session: u64,
    pub lock: u64,
    pub controller: u64,
    pub helper: u64,
    pub boot: u64,
    pub namespace: u64,
    pub interface: u64,
    pub enforcer: u64,
    pub observer: u64,
    pub challenge: u64,
}

impl Binding {
    fn valid(self) -> bool {
        self.scope.valid()
            && [
                self.generation,
                self.primary,
                self.session,
                self.lock,
                self.controller,
                self.helper,
                self.boot,
                self.namespace,
                self.interface,
                self.enforcer,
                self.observer,
                self.challenge,
            ]
            .into_iter()
            .all(|id| id != 0)
            && self.controller != self.enforcer
            && self.controller != self.observer
            && self.helper != self.enforcer
            && self.helper != self.observer
            && self.enforcer != self.observer
    }
}

/// Synthetic current observations, not caller-provided production assertions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub binding: Binding,
    pub durable_generation: u64,
    pub primary_current: bool,
    pub session_and_lock_live: bool,
    pub controller_and_helper_live: bool,
    pub progress_known: bool,
    pub enforcer_live: bool,
    pub observer_live: bool,
    pub resource_unchanged: bool,
    pub owner_authorized: bool,
    pub entitlement_committed: bool,
    pub device_verified: bool,
    pub native_expiry_verified: bool,
}

impl Facts {
    fn valid(self, scope: Scope, now: u64, redeem_by: u64) -> bool {
        self.binding.valid()
            && self.binding.scope == scope
            && self.binding.generation == self.durable_generation
            && self.primary_current
            && self.session_and_lock_live
            && self.controller_and_helper_live
            && self.progress_known
            && self.enforcer_live
            && self.observer_live
            && self.resource_unchanged
            && self.owner_authorized
            && self.entitlement_committed
            && self.device_verified
            && self.native_expiry_verified
            && now < redeem_by
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub sequence: u64,
    pub captured_ms: u64,
}

impl Stamp {
    fn deadline(self, previous: Option<Self>, earliest: u64, now: u64) -> Option<u64> {
        let deadline = self.captured_ms.checked_add(LEASE_MS)?;
        let ordered = match previous {
            None => self.sequence == 1 && self.captured_ms >= earliest,
            Some(old) => {
                old.sequence.checked_add(1) == Some(self.sequence)
                    && self.captured_ms > old.captured_ms
            }
        };
        (ordered && self.captured_ms <= now && now < deadline).then_some(deadline)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    pub generation: u64,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Recover,
    Begin(Work),
    Complete { work: Work, confirmed: bool },
    Tick,
    Quarantine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub now_ms: u64,
    pub facts: Option<Facts>,
    pub fencing: Option<FencingEvidence>,
    pub firewall: Option<FirewallEvidence>,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    StayClosed,
    Grant { work: Work, until_ms: u64 },
}

/// Explicit simulated durable high-water and bounded transient state.
/// Closing retains outstanding work until a higher generation proves drain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    scope: Scope,
    redeem_by_ms: u64,
    high_water: u64,
    last_now: u64,
    binding: Option<Binding>,
    closed: bool,
    fence_stamp: Option<Stamp>,
    firewall_stamp: Option<Stamp>,
    deadline: u64,
    last_work: u64,
    in_flight: Option<Work>,
}

impl State {
    pub fn provision(scope: Scope, redeem_by_ms: u64, durable_high_water: u64) -> Self {
        Self {
            scope,
            redeem_by_ms,
            high_water: durable_high_water,
            last_now: 0,
            binding: None,
            closed: true,
            fence_stamp: None,
            firewall_stamp: None,
            deadline: 0,
            last_work: 0,
            in_flight: None,
        }
    }

    pub fn quarantined(self) -> bool {
        self.closed
    }

    pub fn high_water(self) -> u64 {
        self.high_water
    }

    pub fn in_flight(self) -> Option<Work> {
        self.in_flight
    }

    fn close(mut self) -> Transition {
        self.closed = true;
        self.deadline = 0;
        Transition {
            state: self,
            decision: Decision::StayClosed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    pub state: State,
    pub decision: Decision,
}

/// The single pure transition. Tick/complete/recover never grant an effect.
/// The model assumes a serialized, non-rollback state owner; copying an old
/// State and feeding it back is NOT a proof of fencing or durable persistence.
pub fn decide(mut state: State, input: Input) -> Transition {
    let now = input.now_ms;
    let earliest = state.last_now;
    if now < earliest {
        return state.close();
    }
    state.last_now = now;
    let Some(facts) = input.facts else {
        return state.close();
    };
    let binding = facts.binding;
    let recovering = input.action == Action::Recover;
    // Burn a same-scope candidate generation on a recovery attempt even
    // when evidence is missing/uncertain. Retrying it cannot reopen.
    let newer = binding.generation > state.high_water;
    if recovering && binding.scope == state.scope && newer {
        state.high_water = binding.generation;
    }
    if !facts.valid(state.scope, now, state.redeem_by_ms) {
        return state.close();
    }
    if recovering {
        if !state.closed
            || !newer
            || state.binding.is_some_and(|old| {
                old.helper == binding.helper || old.challenge == binding.challenge
            })
        {
            return state.close();
        }
    } else if state.closed || state.binding != Some(binding) || now >= state.deadline {
        return state.close();
    }
    if input.action == Action::Quarantine {
        return state.close();
    }
    if input.action == Action::Tick {
        if input.fencing.is_some() || input.firewall.is_some() {
            return state.close();
        }
        return Transition {
            state,
            decision: Decision::StayClosed,
        };
    }
    let Some(fence) = input.fencing.and_then(|p| p.verify(binding, recovering)) else {
        return state.close();
    };
    let Some(firewall) = input.firewall.and_then(|p| p.verify(binding)) else {
        return state.close();
    };
    let prior_fence = if recovering { None } else { state.fence_stamp };
    let prior_firewall = if recovering {
        None
    } else {
        state.firewall_stamp
    };
    let Some(fence_deadline) = fence.deadline(prior_fence, earliest, now) else {
        return state.close();
    };
    let Some(firewall_deadline) = firewall.deadline(prior_firewall, earliest, now) else {
        return state.close();
    };
    state.fence_stamp = Some(fence);
    state.firewall_stamp = Some(firewall);
    state.deadline = fence_deadline
        .min(firewall_deadline)
        .min(state.redeem_by_ms);
    let decision = match input.action {
        Action::Recover => {
            state.binding = Some(binding);
            state.closed = false;
            state.last_work = 0;
            state.in_flight = None;
            Decision::StayClosed
        }
        Action::Begin(work) => {
            if state.in_flight.is_some()
                || work.generation != binding.generation
                || state.last_work.checked_add(1) != Some(work.sequence)
            {
                return state.close();
            }
            state.last_work = work.sequence;
            state.in_flight = Some(work);
            Decision::Grant {
                work,
                until_ms: state.deadline,
            }
        }
        Action::Complete { work, confirmed } => {
            if !confirmed || state.in_flight != Some(work) || work.generation != binding.generation
            {
                return state.close();
            }
            state.in_flight = None;
            Decision::StayClosed
        }
        Action::Tick | Action::Quarantine => return state.close(),
    };
    Transition { state, decision }
}

#[cfg(test)]
mod tests;
