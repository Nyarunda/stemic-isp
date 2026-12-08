//! Lab-only watchdog policy and timer. No real process, database, firewall
//! or resource observation adapter. No permission to open a resource.
//! A quarantine decision is a demand, never proof of actual isolation.

use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::{self, Instant};

const LEASE: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WatchIdentity {
    pub installation: u128,
    pub resource: u128,
    pub supervisor: u128,
    pub process_incarnation: u128,
    pub epoch: i64,
}

impl WatchIdentity {
    fn valid(self) -> bool {
        self.epoch > 0
            && [
                self.installation,
                self.resource,
                self.supervisor,
                self.process_incarnation,
            ]
            .iter()
            .all(|id| *id != 0)
    }
}

/// Independent simulated observation, not a controller heartbeat or
/// wire-provided proof. A real source must authenticate every field.
pub struct LabObservation {
    pub identity: WatchIdentity,
    pub sequence: u64,
    pub captured: Instant,
    pub process_alive: bool,
    pub database_authority: bool,
    pub resource_owned: bool,
    pub progress_healthy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    InvalidIdentity,
    LeaseExpired,
    InvalidObservation,
    ProcessLost,
    DatabaseLost,
    ResourceLost,
    ProgressStalled,
    ObserverClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Demand {
    Quarantine,
    ObserveOnly,
    Latched(Fault),
}

/// One incarnation. Healthy observations never authorize opening the
/// firewall or applying work; any fault latches until a new supervisor
/// is independently provisioned. There is deliberately no reset method.
pub struct Watchdog {
    identity: WatchIdentity,
    started: Instant,
    deadline: Instant,
    last_sequence: u64,
    last_capture: Option<Instant>,
    demand: Demand,
}

impl Watchdog {
    pub fn new(identity: WatchIdentity, now: Instant) -> Result<Self, Fault> {
        if !identity.valid() {
            return Err(Fault::InvalidIdentity);
        }
        Ok(Self {
            identity,
            started: now,
            deadline: now + LEASE,
            last_sequence: 0,
            last_capture: None,
            demand: Demand::Quarantine,
        })
    }

    pub fn demand(&self) -> Demand {
        self.demand
    }

    pub fn latch(&mut self, fault: Fault) -> Demand {
        if !matches!(self.demand, Demand::Latched(_)) {
            self.demand = Demand::Latched(fault);
        }
        self.demand
    }

    pub fn tick(&mut self, now: Instant) -> Demand {
        if now >= self.deadline {
            self.latch(Fault::LeaseExpired);
        }
        self.demand
    }

    pub fn observe(&mut self, observation: LabObservation, now: Instant) -> Demand {
        if matches!(self.tick(now), Demand::Latched(_)) {
            return self.demand;
        }
        if observation.identity != self.identity
            || observation.captured < self.started
            || self.last_sequence.checked_add(1) != Some(observation.sequence)
            || self
                .last_capture
                .is_some_and(|previous| observation.captured <= previous)
            || !now
                .checked_duration_since(observation.captured)
                .is_some_and(|age| age < LEASE)
        {
            return self.latch(Fault::InvalidObservation);
        }
        for (healthy, fault) in [
            (observation.process_alive, Fault::ProcessLost),
            (observation.database_authority, Fault::DatabaseLost),
            (observation.resource_owned, Fault::ResourceLost),
            (observation.progress_healthy, Fault::ProgressStalled),
        ] {
            if !healthy {
                return self.latch(fault);
            }
        }
        self.last_sequence = observation.sequence;
        self.last_capture = Some(observation.captured);
        // Renew from capture time, not receipt. A delayed observation
        // cannot extend its lease by queueing.
        self.deadline = observation.captured + LEASE;
        self.demand = Demand::ObserveOnly;
        self.demand
    }
}

/// A bounded input channel is provisioned by the harness (capacity one
/// recommended). The output starts quarantined and holds the last demand.
/// Run on a separate task from helper IPC. This is NOT an independent
/// OS process; runtime starvation or cancellation is not fenced here.
/// A real external supervisor must treat task/transport loss as closed
/// and enforce isolation independently of this advisory output.
pub async fn run_lab(
    mut watchdog: Watchdog,
    mut observations: mpsc::Receiver<LabObservation>,
    output: watch::Sender<Demand>,
) -> Demand {
    output.send_replace(watchdog.demand());
    let mut timer = time::interval(TICK);
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        let demand = tokio::select! {
            biased;
            _ = timer.tick() => watchdog.tick(Instant::now()),
            observation = observations.recv() => match observation {
                Some(observation) => watchdog.observe(observation, Instant::now()),
                None => watchdog.latch(Fault::ObserverClosed),
            },
        };
        output.send_replace(demand);
        if matches!(demand, Demand::Latched(_)) {
            return demand;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> WatchIdentity {
        WatchIdentity {
            installation: 1,
            resource: 2,
            supervisor: 3,
            process_incarnation: 4,
            epoch: 1,
        }
    }

    fn healthy(sequence: u64, captured: Instant) -> LabObservation {
        LabObservation {
            identity: identity(),
            sequence,
            captured,
            process_alive: true,
            database_authority: true,
            resource_owned: true,
            progress_healthy: true,
        }
    }

    #[test]
    fn starts_closed_and_late_heartbeat_cannot_revive() {
        let now = Instant::now();
        let mut watchdog = Watchdog::new(identity(), now).expect("identity");
        assert_eq!(watchdog.demand(), Demand::Quarantine);
        assert_eq!(watchdog.observe(healthy(1, now), now), Demand::ObserveOnly);
        assert_eq!(
            watchdog.tick(now + LEASE),
            Demand::Latched(Fault::LeaseExpired)
        );
        assert_eq!(
            watchdog.observe(healthy(2, now + LEASE), now + LEASE),
            Demand::Latched(Fault::LeaseExpired)
        );
    }

    #[test]
    fn capture_time_not_receipt_controls_expiry() {
        let now = Instant::now();
        let mut watchdog = Watchdog::new(identity(), now).expect("identity");
        let receipt = now + Duration::from_secs(4);
        assert_eq!(
            watchdog.observe(healthy(1, now), receipt),
            Demand::ObserveOnly
        );
        assert_eq!(
            watchdog.tick(now + LEASE),
            Demand::Latched(Fault::LeaseExpired)
        );
    }

    #[test]
    fn rejects_identity_replay_gaps_and_future_capture() {
        let now = Instant::now();
        for observation in [
            LabObservation {
                identity: WatchIdentity {
                    process_incarnation: 5,
                    ..identity()
                },
                ..healthy(1, now)
            },
            healthy(0, now),
            healthy(2, now),
            healthy(1, now + LEASE),
            healthy(1, now - Duration::from_secs(1)),
        ] {
            let mut watchdog = Watchdog::new(identity(), now).expect("identity");
            assert_eq!(
                watchdog.observe(observation, now),
                Demand::Latched(Fault::InvalidObservation)
            );
        }
        let mut watchdog = Watchdog::new(identity(), now).expect("identity");
        watchdog.observe(healthy(1, now), now);
        assert_eq!(
            watchdog.observe(healthy(1, now), now),
            Demand::Latched(Fault::InvalidObservation)
        );
    }

    #[test]
    fn any_independent_fault_latches() {
        let now = Instant::now();
        for (observation, fault) in [
            (
                LabObservation {
                    process_alive: false,
                    ..healthy(1, now)
                },
                Fault::ProcessLost,
            ),
            (
                LabObservation {
                    database_authority: false,
                    ..healthy(1, now)
                },
                Fault::DatabaseLost,
            ),
            (
                LabObservation {
                    resource_owned: false,
                    ..healthy(1, now)
                },
                Fault::ResourceLost,
            ),
            (
                LabObservation {
                    progress_healthy: false,
                    ..healthy(1, now)
                },
                Fault::ProgressStalled,
            ),
        ] {
            let mut watchdog = Watchdog::new(identity(), now).expect("identity");
            assert_eq!(watchdog.observe(observation, now), Demand::Latched(fault));
            assert_eq!(
                watchdog.observe(healthy(2, now), now),
                Demand::Latched(fault)
            );
        }
    }

    #[tokio::test]
    async fn idle_observer_expires_without_helper_requests() {
        let (_tx, rx) = mpsc::channel(1);
        let (output, state) = watch::channel(Demand::Quarantine);
        let watchdog = Watchdog::new(identity(), Instant::now()).expect("identity");
        let result = time::timeout(
            LEASE + Duration::from_secs(2),
            run_lab(watchdog, rx, output),
        )
        .await
        .expect("timer expired");
        assert_eq!(result, Demand::Latched(Fault::LeaseExpired));
        assert_eq!(*state.borrow(), Demand::Latched(Fault::LeaseExpired));
    }

    #[tokio::test]
    async fn observer_disconnect_latches_without_helper_activity() {
        let (tx, rx) = mpsc::channel(1);
        let (output, state) = watch::channel(Demand::Quarantine);
        let watchdog = Watchdog::new(identity(), Instant::now()).expect("identity");
        drop(tx);
        assert_eq!(
            run_lab(watchdog, rx, output).await,
            Demand::Latched(Fault::ObserverClosed)
        );
        assert_eq!(*state.borrow(), Demand::Latched(Fault::ObserverClosed));
    }
}
