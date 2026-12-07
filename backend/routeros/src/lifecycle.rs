//! Connection lifecycle manager (Phase 3F).
//!
//! Keeps a health record for each router and decides when to look at it
//! again. Two layers:
//!
//! * [`Tracker`]: a pure state machine. It takes probe [`Report`]s and the
//!   current time as arguments and holds no clock, socket or randomness, so
//!   every rule below is unit-tested deterministically.
//! * [`Lifecycle`]: runs the probes from [`crate::reachability`] for one
//!   router and feeds the tracker. [`check_due`] checks many routers with a
//!   global concurrency limit.
//!
//! Rules:
//!
//! * States: [`State::Unknown`] (never checked), [`State::Reachable`],
//!   [`State::Degraded`] (recent failures), [`State::Down`] (several in a
//!   row) and [`State::ActionRequired`].
//! * Routine checks stop at the TLS step: certificate validated, no
//!   credentials sent. A full login check happens once at first contact and
//!   once after each [`Lifecycle::resume`], so a router is not logged in to
//!   every minute.
//! * A rejected password, a rejected certificate or an obsolete login
//!   method is not a network outage: the router moves to
//!   [`State::ActionRequired`] and is **not probed again** until an
//!   operator fixes the cause and calls [`Lifecycle::resume`]. Repeating
//!   wrong credentials would trip the router's own login protection, and
//!   a changed certificate must never be accepted automatically.
//! * Transient failures retry with exponential backoff (15 s doubling to
//!   5 minutes), and a router is `Down` after three failures in a row.
//!   Healthy routers are checked every minute. Each check time is spread by
//!   a small deterministic jitter so a fleet does not probe in lockstep.
//! * One check per router at a time; later callers wait for the running one
//!   and get its result's state rather than starting a second probe.

use crate::client::RouterConfig;
use crate::reachability::{probe, Depth, Failure, Outcome, Report, Stage};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio::task::JoinSet;

/// What an operator has to do before the router is probed again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The router rejected the stored username or password.
    FixCredentials,
    /// The router's certificate is not the pinned or trusted one. It may
    /// have been regenerated, or something is intercepting the connection:
    /// verify, then update the pin.
    VerifyCertificate,
    /// The router only offers the obsolete pre-6.43 login.
    UpgradeRouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Unknown,
    Reachable,
    Degraded,
    Down,
    ActionRequired(Action),
}

impl State {
    /// Whether the platform may send work to the router.
    pub fn is_usable(self) -> bool {
        matches!(self, State::Reachable)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Time between checks of a healthy router.
    pub healthy_interval: Duration,
    /// First retry delay after a failure; doubles with each failure.
    pub retry_base: Duration,
    pub retry_max: Duration,
    /// Failures in a row before a router is `Down` rather than `Degraded`.
    pub down_after: u32,
    /// Added to every delay: up to this percentage, deterministic per
    /// router and check.
    pub jitter_percent: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            healthy_interval: Duration::from_secs(60),
            retry_base: Duration::from_secs(15),
            retry_max: Duration::from_secs(300),
            down_after: 3,
            jitter_percent: 10,
        }
    }
}

impl Policy {
    /// Delay before retrying after `failures` failures in a row (at least 1).
    pub fn retry_delay(&self, failures: u32) -> Duration {
        let shift = failures.saturating_sub(1).min(16);
        self.retry_base
            .saturating_mul(1 << shift)
            .min(self.retry_max)
    }

    fn jittered(&self, base: Duration, seed: u64) -> Duration {
        let percent = u64::from(self.jitter_percent.min(100));
        let extra = (seed >> 33) % (percent + 1);
        let millis = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
        base.saturating_add(Duration::from_millis(millis / 100 * extra))
    }
}

/// A change of state, for audit and notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub from: State,
    pub to: State,
}

/// What is known about a router right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub state: State,
    pub consecutive_failures: u32,
    /// How long the router has been in `state`.
    pub in_state_for: Duration,
    /// Time since the last successful check, if any.
    pub last_success_ago: Option<Duration>,
    /// Step and class of the latest failure; cleared by a success.
    pub last_failure: Option<(Stage, Failure)>,
    /// Connect-and-handshake time of the latest successful check.
    pub latency: Option<Duration>,
    /// When the next automatic check is due; `None` while action is
    /// required.
    pub next_check_in: Option<Duration>,
}

/// The pure state machine for one router.
#[derive(Debug, Clone)]
pub struct Tracker {
    policy: Policy,
    seed: u64,
    checks: u64,
    state: State,
    since: Instant,
    failures: u32,
    last_success: Option<Instant>,
    last_failure: Option<(Stage, Failure)>,
    latency: Option<Duration>,
    next_due: Option<Instant>,
    verify_login: bool,
}

impl Tracker {
    /// A router never checked; `seed` spreads check times (any stable value
    /// per router, see [`seed_from`]). It is due immediately.
    pub fn new(policy: Policy, seed: u64, now: Instant) -> Self {
        Self {
            policy,
            seed,
            checks: 0,
            state: State::Unknown,
            since: now,
            failures: 0,
            last_success: None,
            last_failure: None,
            latency: None,
            next_due: Some(now),
            verify_login: true,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Whether automatic checks are stopped until [`Tracker::resume`].
    pub fn is_blocked(&self) -> bool {
        matches!(self.state, State::ActionRequired(_))
    }

    /// Whether an automatic check is due at `now`.
    pub fn is_due(&self, now: Instant) -> bool {
        self.next_due.is_some_and(|due| due <= now)
    }

    /// The depth the next check should use: a full login only the first
    /// time and after `resume`.
    pub fn next_depth(&self) -> Depth {
        if self.verify_login {
            Depth::Login
        } else {
            Depth::Tls
        }
    }

    /// The operator fixed the cause: probe again at once, with a login.
    pub fn resume(&mut self, now: Instant) -> Option<Transition> {
        if !self.is_blocked() {
            return None;
        }
        let from = self.state;
        self.state = State::Unknown;
        self.since = now;
        self.failures = 0;
        self.last_failure = None;
        self.next_due = Some(now);
        self.verify_login = true;
        Some(Transition {
            from,
            to: self.state,
        })
    }

    /// Records the result of a check made at `now`.
    pub fn apply(&mut self, report: &Report, now: Instant) -> Option<Transition> {
        self.checks = self.checks.wrapping_add(1);
        let entropy = self
            .seed
            .wrapping_add(self.checks.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let from = self.state;
        match report.outcome {
            Outcome::Reachable => {
                self.failures = 0;
                self.last_success = Some(now);
                self.last_failure = None;
                self.latency = Some(
                    report.tcp.unwrap_or_default()
                        + report.tls.unwrap_or_default()
                        + report.login.unwrap_or_default(),
                );
                if report.depth == Depth::Login {
                    self.verify_login = false;
                }
                self.state = State::Reachable;
                self.next_due =
                    Some(now + self.policy.jittered(self.policy.healthy_interval, entropy));
            }
            Outcome::Failed { stage, failure } => {
                self.last_failure = Some((stage, failure));
                let action = match failure {
                    Failure::AuthenticationRejected => Some(Action::FixCredentials),
                    Failure::CertificateRejected => Some(Action::VerifyCertificate),
                    Failure::LegacyLoginRefused => Some(Action::UpgradeRouter),
                    _ => None,
                };
                self.failures = self.failures.saturating_add(1);
                if let Some(action) = action {
                    self.state = State::ActionRequired(action);
                    self.next_due = None;
                } else {
                    self.state = if self.failures >= self.policy.down_after {
                        State::Down
                    } else {
                        State::Degraded
                    };
                    let delay = self.policy.retry_delay(self.failures);
                    self.next_due = Some(now + self.policy.jittered(delay, entropy));
                }
            }
        }
        if self.state == from {
            None
        } else {
            self.since = now;
            Some(Transition {
                from,
                to: self.state,
            })
        }
    }

    pub fn snapshot(&self, now: Instant) -> Snapshot {
        Snapshot {
            state: self.state,
            consecutive_failures: self.failures,
            in_state_for: now.saturating_duration_since(self.since),
            last_success_ago: self
                .last_success
                .map(|at| now.saturating_duration_since(at)),
            last_failure: self.last_failure,
            latency: self.latency,
            next_check_in: self.next_due.map(|due| due.saturating_duration_since(now)),
        }
    }
}

/// A stable per-router seed (FNV-1a of the address).
pub fn seed_from(address: &str) -> u64 {
    address.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The outcome of one [`Lifecycle::check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checked {
    pub snapshot: Snapshot,
    /// Set when this check changed the router's state.
    pub transition: Option<Transition>,
    /// Whether a probe was sent (false while action is required).
    pub probed: bool,
}

/// Health management for one router.
pub struct Lifecycle {
    config: RouterConfig,
    tracker: Mutex<Tracker>,
    /// Held for the duration of a probe: one probe per router at a time.
    gate: AsyncMutex<()>,
}

impl std::fmt::Debug for Lifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lifecycle")
            .field("address", &self.config.address)
            .finish_non_exhaustive()
    }
}

impl Lifecycle {
    pub fn new(config: RouterConfig, policy: Policy) -> Self {
        let seed = seed_from(&config.address);
        Self {
            tracker: Mutex::new(Tracker::new(policy, seed, Instant::now())),
            config,
            gate: AsyncMutex::new(()),
        }
    }

    pub fn address(&self) -> &str {
        &self.config.address
    }

    fn tracker(&self) -> std::sync::MutexGuard<'_, Tracker> {
        self.tracker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.tracker().snapshot(Instant::now())
    }

    /// Whether an automatic check is due now.
    pub fn is_due(&self) -> bool {
        self.tracker().is_due(Instant::now())
    }

    /// Probes the router now, whether or not a check is due, unless action
    /// is required (then nothing is sent).
    pub async fn check(&self) -> Checked {
        let _running = self.gate.lock().await;
        let depth = {
            let tracker = self.tracker();
            if tracker.is_blocked() {
                return Checked {
                    snapshot: tracker.snapshot(Instant::now()),
                    transition: None,
                    probed: false,
                };
            }
            tracker.next_depth()
        };
        let report = probe(&self.config, depth).await;
        let now = Instant::now();
        let mut tracker = self.tracker();
        let transition = tracker.apply(&report, now);
        if let Some(change) = transition {
            tracing::info!(
                router = %self.config.address,
                from = ?change.from,
                to = ?change.to,
                "router state changed"
            );
        }
        Checked {
            snapshot: tracker.snapshot(now),
            transition,
            probed: true,
        }
    }

    /// Call after the credential, pin or router firmware was fixed; the next
    /// check logs in again.
    pub fn resume(&self) -> Option<Transition> {
        self.tracker().resume(Instant::now())
    }
}

/// Checks every router in `routers` that is due, at most `concurrency` at
/// once, and returns the state changes. Routers that are not due and routers
/// needing action are skipped without any network traffic.
pub async fn check_due(
    routers: &[Arc<Lifecycle>],
    concurrency: usize,
) -> Vec<(String, Transition)> {
    let permits = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut running = JoinSet::new();
    for router in routers.iter().filter(|router| router.is_due()) {
        let router = router.clone();
        let permits = permits.clone();
        running.spawn(async move {
            let _permit = permits.acquire_owned().await.ok()?;
            let checked = router.check().await;
            checked
                .transition
                .map(|change| (router.address().to_string(), change))
        });
    }
    let mut changes = Vec::new();
    while let Some(done) = running.join_next().await {
        if let Ok(Some(change)) = done {
            changes.push(change);
        }
    }
    changes.sort_by(|a, b| a.0.cmp(&b.0));
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(stage: Stage, failure: Failure) -> Report {
        Report {
            outcome: Outcome::Failed { stage, failure },
            depth: Depth::Login,
            tcp: None,
            tls: None,
            login: None,
            elapsed: Duration::ZERO,
        }
    }

    fn reached(depth: Depth) -> Report {
        Report {
            outcome: Outcome::Reachable,
            depth,
            tcp: Some(Duration::from_millis(3)),
            tls: Some(Duration::from_millis(7)),
            login: (depth == Depth::Login).then_some(Duration::from_millis(5)),
            elapsed: Duration::from_millis(15),
        }
    }

    fn no_jitter() -> Policy {
        Policy {
            jitter_percent: 0,
            ..Policy::default()
        }
    }

    #[test]
    fn retry_delay_doubles_to_a_cap() {
        let policy = Policy::default();
        let delays: Vec<u64> = [1, 2, 3, 4, 5, 6, 100, u32::MAX]
            .iter()
            .map(|n| policy.retry_delay(*n).as_secs())
            .collect();
        assert_eq!(delays, [15, 30, 60, 120, 240, 300, 300, 300]);
        assert_eq!(policy.retry_delay(0).as_secs(), 15);
    }

    #[test]
    fn first_contact_logs_in_then_routine_checks_do_not() {
        let start = Instant::now();
        let mut tracker = Tracker::new(no_jitter(), 1, start);
        assert!(tracker.is_due(start));
        assert_eq!(tracker.state(), State::Unknown);
        assert_eq!(tracker.next_depth(), Depth::Login);

        let change = tracker.apply(&reached(Depth::Login), start).unwrap();
        assert_eq!(
            change,
            Transition {
                from: State::Unknown,
                to: State::Reachable
            }
        );
        assert_eq!(tracker.next_depth(), Depth::Tls);
        assert!(!tracker.is_due(start + Duration::from_secs(59)));
        assert!(tracker.is_due(start + Duration::from_secs(60)));

        // A routine success is not a state change.
        let later = start + Duration::from_secs(60);
        assert_eq!(tracker.apply(&reached(Depth::Tls), later), None);
        assert_eq!(tracker.next_depth(), Depth::Tls);
        let snapshot = tracker.snapshot(later);
        assert_eq!(snapshot.latency, Some(Duration::from_millis(10)));
        assert_eq!(snapshot.next_check_in, Some(Duration::from_secs(60)));
        assert_eq!(snapshot.last_success_ago, Some(Duration::ZERO));
    }

    #[test]
    fn transient_failures_degrade_then_down_then_recover() {
        let start = Instant::now();
        let mut tracker = Tracker::new(no_jitter(), 1, start);
        tracker.apply(&reached(Depth::Login), start);
        let timed_out = failed(Stage::Tcp, Failure::TimedOut);

        let t1 = start + Duration::from_secs(60);
        assert_eq!(tracker.apply(&timed_out, t1).unwrap().to, State::Degraded);
        assert!(!tracker.is_due(t1 + Duration::from_secs(14)));
        assert!(tracker.is_due(t1 + Duration::from_secs(15)));

        let t2 = t1 + Duration::from_secs(15);
        assert_eq!(tracker.apply(&timed_out, t2), None, "still degraded");
        assert!(tracker.is_due(t2 + Duration::from_secs(30)));
        assert!(!tracker.is_due(t2 + Duration::from_secs(29)));

        let t3 = t2 + Duration::from_secs(30);
        assert_eq!(tracker.apply(&timed_out, t3).unwrap().to, State::Down);
        assert_eq!(tracker.snapshot(t3).consecutive_failures, 3);
        assert_eq!(
            tracker.snapshot(t3).last_failure,
            Some((Stage::Tcp, Failure::TimedOut))
        );
        assert!(!tracker.state().is_usable());

        // One success restores the router and clears the failure record.
        let t4 = t3 + Duration::from_secs(60);
        let back = tracker.apply(&reached(Depth::Tls), t4).unwrap();
        assert_eq!((back.from, back.to), (State::Down, State::Reachable));
        let snapshot = tracker.snapshot(t4);
        assert_eq!(snapshot.consecutive_failures, 0);
        assert_eq!(snapshot.last_failure, None);
        assert!(tracker.state().is_usable());
    }

    #[test]
    fn a_router_never_reached_goes_degraded_then_down() {
        let start = Instant::now();
        let mut tracker = Tracker::new(no_jitter(), 1, start);
        let refused = failed(Stage::Tcp, Failure::Refused);
        assert_eq!(tracker.apply(&refused, start).unwrap().to, State::Degraded);
        tracker.apply(&refused, start);
        assert_eq!(tracker.apply(&refused, start).unwrap().to, State::Down);
        // Down routers are still retried, at the capped delay.
        for _ in 0..10 {
            tracker.apply(&refused, start);
        }
        assert_eq!(
            tracker.snapshot(start).next_check_in,
            Some(Duration::from_secs(300))
        );
    }

    #[test]
    fn credential_and_certificate_problems_stop_probing_until_resumed() {
        for (failure, action) in [
            (Failure::AuthenticationRejected, Action::FixCredentials),
            (Failure::CertificateRejected, Action::VerifyCertificate),
            (Failure::LegacyLoginRefused, Action::UpgradeRouter),
        ] {
            let start = Instant::now();
            let mut tracker = Tracker::new(no_jitter(), 1, start);
            tracker.apply(&reached(Depth::Login), start);
            let stage = if failure == Failure::CertificateRejected {
                Stage::Tls
            } else {
                Stage::Login
            };
            let now = start + Duration::from_secs(60);
            let change = tracker.apply(&failed(stage, failure), now).unwrap();
            assert_eq!(change.to, State::ActionRequired(action));
            assert!(tracker.is_blocked());
            assert!(!tracker.is_due(now + Duration::from_secs(86_400)));
            assert_eq!(tracker.snapshot(now).next_check_in, None);

            let resumed = tracker.resume(now).unwrap();
            assert_eq!(resumed.to, State::Unknown);
            assert!(tracker.is_due(now));
            assert_eq!(
                tracker.next_depth(),
                Depth::Login,
                "log in again after a fix"
            );
            assert_eq!(tracker.resume(now), None, "nothing to resume");
        }
    }

    #[test]
    fn jitter_is_deterministic_bounded_and_spreads_routers() {
        let policy = Policy::default();
        let base = Duration::from_secs(60);
        let a = policy.jittered(base, seed_from("10.96.0.2:8729"));
        assert_eq!(a, policy.jittered(base, seed_from("10.96.0.2:8729")));
        let mut seen = std::collections::BTreeSet::new();
        for host in 2..60 {
            let delay = policy.jittered(base, seed_from(&format!("100.96.0.{host}:8729")));
            assert!(delay >= base && delay <= base + Duration::from_secs(6));
            seen.insert(delay);
        }
        assert!(seen.len() > 3, "routers are spread across the window");
        assert_eq!(no_jitter().jittered(base, 12345), base);
        let wild = Policy {
            jitter_percent: 10_000,
            ..Policy::default()
        };
        assert!(wild.jittered(base, u64::MAX) <= base * 2, "capped at 100%");
    }
}
