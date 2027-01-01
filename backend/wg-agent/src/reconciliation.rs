//! Bounded, dry-run reconciliation controller. Only injected snapshots.
//! `apply_cycle` can change the interface only through a `HostApply` implementation and only with an
//! `Activation` token; otherwise (and by default) it is the same dry run as `cycle`.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use isp_domain::wireguard::{
    reconcile, DesiredPeer, ObservedPeer, Plan, PublicKey, MAX_ALLOWED_IPS, MAX_BATCH, MAX_PEERS,
};
use tokio::time::timeout;

use crate::{
    AgentError, DryRun, DryRunSummary, LockBackend, Operation, OperationKind, CALL_DEADLINE,
};

const MAX_SNAPSHOT_AGE: Duration = Duration::from_secs(5);

/// Complete desired state from a future trusted provider. No Debug:
/// peer identities must not appear in structured summaries.
pub struct DesiredSnapshot {
    revision: u64,
    peers: Vec<DesiredPeer>,
    captured: Instant,
}

/// Complete observed state from the dedicated owned interface.
pub struct ObservedSnapshot {
    sequence: u64,
    peers: Vec<ObservedPeer>,
    captured: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconcileError {
    Incomplete,
    InvalidSnapshot,
    StaleSnapshot,
    RevisionChanged,
    ObservationReused,
    SourceUnavailable,
    Timeout,
    Lock(AgentError),
    Stopped,
    /// The host refused or failed an operation. Nothing is retried.
    Host,
    /// After applying, the interface did not show the expected result.
    Verification,
}

impl DesiredSnapshot {
    pub fn new(
        revision: u64,
        peers: Vec<DesiredPeer>,
        complete: bool,
        captured: Instant,
    ) -> Result<Self, ReconcileError> {
        if !complete {
            return Err(ReconcileError::Incomplete);
        }
        if revision == 0 || peers.len() > MAX_PEERS {
            return Err(ReconcileError::InvalidSnapshot);
        }
        Ok(Self {
            revision,
            peers,
            captured,
        })
    }
}

impl ObservedSnapshot {
    pub fn new(
        sequence: u64,
        peers: Vec<ObservedPeer>,
        complete: bool,
        captured: Instant,
    ) -> Result<Self, ReconcileError> {
        if !complete {
            return Err(ReconcileError::Incomplete);
        }
        if sequence == 0
            || peers.len() > MAX_PEERS
            || peers
                .iter()
                .any(|peer| peer.allowed_ips.len() > MAX_ALLOWED_IPS)
        {
            return Err(ReconcileError::InvalidSnapshot);
        }
        Ok(Self {
            sequence,
            peers,
            captured,
        })
    }
}

/// Implementations must return complete consistent snapshots and a fresh
/// monotonic observed sequence, not synthesize empty sets on failure.
/// Capture time must reflect actual acquisition during the current read,
/// not the time a cached response was returned. The controller checks
/// the read window but cannot prove a provider is honest.
/// No real source is implemented here. Cancellation must not leave work
/// detached; these calls are read-only and bounded by the caller.
#[allow(async_fn_in_trait)]
pub trait SnapshotSource {
    async fn desired(&mut self) -> Result<DesiredSnapshot, ReconcileError>;
    async fn observed(&mut self) -> Result<ObservedSnapshot, ReconcileError>;
    async fn current_revision(&mut self) -> Result<u64, ReconcileError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchKind {
    Converged,
    Remove,
    Add,
}

/// No keys, IPs, names or commands in output. A preview is not proof of
/// application; it never updates applied state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchPreview {
    pub revision: u64,
    pub observation_sequence: u64,
    pub kind: BatchKind,
    pub operations: usize,
}

/// The host side of live mode: three typed operations and a public-only observation.
pub struct HostFault;

pub trait HostApply {
    fn add(&mut self, peer: &DesiredPeer) -> Result<(), HostFault>;
    fn remove(&mut self, key: &PublicKey) -> Result<(), HostFault>;
    fn observe(&mut self) -> Result<Vec<ObservedPeer>, HostFault>;
}

/// Live changes need this token. It can only be made from the exact confirmation text, which the
/// executable may pass only after the independent review and the owner's written activation.
pub struct Activation(());

impl Activation {
    pub const PHRASE: &'static str = "LIVE-AFTER-REVIEW-AND-OWNER-AUTHORISATION";

    pub fn confirm(text: &str) -> Option<Self> {
        (text == Self::PHRASE).then_some(Self(()))
    }
}

pub enum ApplyMode {
    /// Plan and check locks, but change nothing. This is the default.
    DryRun,
    Live(Activation),
}

/// Counts only: no keys, addresses or commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub preview: BatchPreview,
    pub applied: usize,
    pub verified: bool,
}

struct Planned {
    preview: BatchPreview,
    operations: Vec<Operation>,
    desired: DesiredSnapshot,
    observed: ObservedSnapshot,
}

pub struct Reconciliation<B: LockBackend, S: SnapshotSource> {
    run: DryRun<B>,
    source: S,
    last_sequence: u64,
    last_revision: u64,
    stopped: bool,
}

fn fresh(captured: Instant) -> Result<(), ReconcileError> {
    match Instant::now().checked_duration_since(captured) {
        Some(age) if age <= MAX_SNAPSHOT_AGE => Ok(()),
        _ => Err(ReconcileError::StaleSnapshot),
    }
}

/// A snapshot must have been captured during this specific read, not
/// merely within the general age limit. Future timestamps are rejected.
fn fresh_read(captured: Instant, started: Instant) -> Result<(), ReconcileError> {
    if captured < started {
        return Err(ReconcileError::StaleSnapshot);
    }
    fresh(captured)
}

impl<B: LockBackend, S: SnapshotSource> Reconciliation<B, S> {
    pub fn new(run: DryRun<B>, source: S) -> Self {
        Self {
            run,
            source,
            last_sequence: 0,
            last_revision: 0,
            stopped: false,
        }
    }

    /// One cycle, one bounded batch. No internal retry or cached plan.
    /// Any error/cancellation stops the controller; explicit shutdown is
    /// required. Every new cycle reads both snapshots again.
    pub async fn cycle(&mut self) -> Result<BatchPreview, ReconcileError> {
        if self.stopped {
            return Err(ReconcileError::Stopped);
        }
        self.stopped = true;
        let result = self.cycle_inner().await?.preview;
        self.last_sequence = result.observation_sequence;
        self.last_revision = result.revision;
        self.stopped = false;
        Ok(result)
    }

    async fn cycle_inner(&mut self) -> Result<Planned, ReconcileError> {
        self.run
            .preview(&Operation::show())
            .await
            .map_err(ReconcileError::Lock)?;
        let desired_started = Instant::now();
        let desired = timeout(CALL_DEADLINE, self.source.desired())
            .await
            .map_err(|_| ReconcileError::Timeout)??;
        fresh_read(desired.captured, desired_started)?;
        let observed_started = Instant::now();
        let observed = timeout(CALL_DEADLINE, self.source.observed())
            .await
            .map_err(|_| ReconcileError::Timeout)??;
        fresh_read(observed.captured, observed_started)?;
        if observed.sequence <= self.last_sequence {
            return Err(ReconcileError::ObservationReused);
        }
        if desired.revision < self.last_revision {
            return Err(ReconcileError::RevisionChanged);
        }
        fresh(desired.captured)?;
        fresh(observed.captured)?;
        let plan = reconcile(&desired.peers, &observed.peers)
            .map_err(|_| ReconcileError::InvalidSnapshot)?;
        let (kind, operations) = match plan {
            Plan::Converged => (BatchKind::Converged, Vec::new()),
            Plan::Remove(keys) => (
                BatchKind::Remove,
                keys.into_iter()
                    .map(Operation::remove)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(ReconcileError::Lock)?,
            ),
            Plan::Add(peers) => (
                BatchKind::Add,
                peers
                    .into_iter()
                    .map(Operation::add)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(ReconcileError::Lock)?,
            ),
        };
        if operations.len() > MAX_BATCH {
            return Err(ReconcileError::InvalidSnapshot);
        }
        // Preview each typed operation, with lock and interface checks.
        // No application or simulated mutation is performed. The whole
        // snapshot expires after five seconds; a large/slow batch must
        // fail closed instead of relaxing the freshness window.
        for operation in &operations {
            self.check_revision(&desired, &observed).await?;
            let summary = self
                .run
                .preview(operation)
                .await
                .map_err(ReconcileError::Lock)?;
            if !matches!(
                (kind, summary),
                (BatchKind::Remove, DryRunSummary::RemoveOne)
                    | (BatchKind::Add, DryRunSummary::AddOne)
            ) {
                return Err(ReconcileError::InvalidSnapshot);
            }
        }
        // Final validation also applies to an empty/converged batch.
        self.run
            .preview(&Operation::show())
            .await
            .map_err(ReconcileError::Lock)?;
        self.check_revision(&desired, &observed).await?;
        let preview = BatchPreview {
            revision: desired.revision,
            observation_sequence: observed.sequence,
            kind,
            operations: operations.len(),
        };
        Ok(Planned {
            preview,
            operations,
            desired,
            observed,
        })
    }

    /// One cycle that may change the interface. Dry-run mode does exactly what `cycle` does. In live
    /// mode each operation is preceded by a revision, freshness, lock and interface check, removals are
    /// a separate cycle from additions, the result is observed again, and any failure or surprise stops
    /// the controller. Nothing is retried.
    pub async fn apply_cycle<H: HostApply>(
        &mut self,
        host: &mut H,
        mode: &ApplyMode,
    ) -> Result<ApplyOutcome, ReconcileError> {
        if self.stopped {
            return Err(ReconcileError::Stopped);
        }
        self.stopped = true;
        let planned = self.cycle_inner().await?;
        let mut applied = 0usize;
        let mut verified = false;
        if matches!(mode, ApplyMode::Live(_)) {
            for operation in &planned.operations {
                self.check_revision(&planned.desired, &planned.observed)
                    .await?;
                self.run
                    .preview(operation)
                    .await
                    .map_err(ReconcileError::Lock)?;
                match &operation.0 {
                    OperationKind::Add(peer) => host.add(peer),
                    OperationKind::Remove(key) => host.remove(key),
                    OperationKind::Show => Ok(()),
                }
                .map_err(|_| ReconcileError::Host)?;
                applied += 1;
            }
            if applied > 0 {
                self.run
                    .preview(&Operation::show())
                    .await
                    .map_err(ReconcileError::Lock)?;
                let after = host.observe().map_err(|_| ReconcileError::Host)?;
                for operation in &planned.operations {
                    let ok = match &operation.0 {
                        OperationKind::Remove(key) => !after.iter().any(|p| p.public_key == *key),
                        OperationKind::Add(peer) => after.iter().any(|p| {
                            p.public_key == peer.public_key
                                && p.allowed_ips == [(IpAddr::V4(peer.tunnel_ip), 32)]
                        }),
                        OperationKind::Show => true,
                    };
                    if !ok {
                        return Err(ReconcileError::Verification);
                    }
                }
                verified = true;
            }
        }
        self.last_sequence = planned.preview.observation_sequence;
        self.last_revision = planned.preview.revision;
        self.stopped = false;
        Ok(ApplyOutcome {
            preview: planned.preview,
            applied,
            verified,
        })
    }

    async fn check_revision(
        &mut self,
        desired: &DesiredSnapshot,
        observed: &ObservedSnapshot,
    ) -> Result<(), ReconcileError> {
        fresh(desired.captured)?;
        fresh(observed.captured)?;
        let current = timeout(CALL_DEADLINE, self.source.current_revision())
            .await
            .map_err(|_| ReconcileError::Timeout)??;
        if current != desired.revision {
            return Err(ReconcileError::RevisionChanged);
        }
        fresh(desired.captured)?;
        fresh(observed.captured)
    }

    pub async fn shutdown(self) -> Result<(), AgentError> {
        self.run.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DatabaseLease, InterfaceIdentity, InterfaceKind, Lease, NamespaceIdentity, OwnershipRecord,
    };
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::net::{IpAddr, Ipv4Addr};
    use std::rc::Rc;

    const NS: NamespaceIdentity = NamespaceIdentity {
        device: 1,
        inode: 2,
    };

    struct Guard(Rc<Cell<bool>>);

    impl Lease for Guard {
        async fn verify(&mut self, _: Duration) -> Result<(), AgentError> {
            if self.0.get() {
                Ok(())
            } else {
                Err(AgentError::LockLost)
            }
        }
    }

    impl DatabaseLease for Guard {
        async fn release(self, _: Duration) -> Result<(), AgentError> {
            Ok(())
        }
    }

    struct Backend(Rc<Cell<bool>>);

    impl LockBackend for Backend {
        type HostLease = Guard;
        type DatabaseLease = Guard;

        async fn try_host_lock(
            &mut self,
            _: &'static str,
            _: Duration,
        ) -> Result<Guard, AgentError> {
            Ok(Guard(self.0.clone()))
        }

        async fn try_database_lock(
            &mut self,
            _: (i32, i32),
            _: Duration,
        ) -> Result<Guard, AgentError> {
            Ok(Guard(self.0.clone()))
        }

        async fn observe_interface(
            &mut self,
            _: &str,
            _: Duration,
        ) -> Result<InterfaceIdentity, AgentError> {
            Ok(InterfaceIdentity {
                name: "wg-stemic".into(),
                namespace: NS,
                index: 3,
                kind: InterfaceKind::WireGuard,
                public_key: [9; 32],
            })
        }
    }

    #[derive(Default)]
    struct Source {
        desired: Vec<DesiredPeer>,
        observations: VecDeque<(u64, Vec<ObservedPeer>)>,
        revision: u64,
        revision_checks: usize,
        change_at: Option<usize>,
        incomplete: bool,
        stale: bool,
        cached_desired: bool,
        cached_observed: bool,
        future_observed: bool,
        stall: bool,
    }

    impl SnapshotSource for Source {
        async fn desired(&mut self) -> Result<DesiredSnapshot, ReconcileError> {
            if self.stall {
                std::future::pending::<()>().await;
            }
            let captured = if self.stale {
                Instant::now() - Duration::from_secs(10)
            } else if self.cached_desired {
                Instant::now() - Duration::from_secs(1)
            } else {
                Instant::now()
            };
            DesiredSnapshot::new(
                self.revision,
                self.desired.clone(),
                !self.incomplete,
                captured,
            )
        }

        async fn observed(&mut self) -> Result<ObservedSnapshot, ReconcileError> {
            let (seq, peers) = self
                .observations
                .pop_front()
                .ok_or(ReconcileError::SourceUnavailable)?;
            let captured = if self.cached_observed {
                Instant::now() - Duration::from_secs(1)
            } else if self.future_observed {
                Instant::now() + Duration::from_secs(1)
            } else {
                Instant::now()
            };
            ObservedSnapshot::new(seq, peers, true, captured)
        }

        async fn current_revision(&mut self) -> Result<u64, ReconcileError> {
            self.revision_checks += 1;
            Ok(if self.change_at == Some(self.revision_checks) {
                self.revision + 1
            } else {
                self.revision
            })
        }
    }

    fn desired(key: u8, host: u8) -> DesiredPeer {
        DesiredPeer {
            public_key: [key; 32],
            tunnel_ip: Ipv4Addr::new(100, 96, 0, host),
        }
    }

    fn observed(peer: &DesiredPeer) -> ObservedPeer {
        ObservedPeer {
            public_key: peer.public_key,
            allowed_ips: vec![(IpAddr::V4(peer.tunnel_ip), 32)],
        }
    }

    async fn controller(source: Source) -> (Reconciliation<Backend, Source>, Rc<Cell<bool>>) {
        let active = Rc::new(Cell::new(true));
        let Ok(record) = OwnershipRecord::new("wg-stemic".into(), NS, 3, [9; 32]) else {
            panic!("invalid ownership fixture");
        };
        let Ok(run) = DryRun::start(Backend(active.clone()), record).await else {
            panic!("mock start failed");
        };
        (Reconciliation::new(run, source), active)
    }

    #[tokio::test]
    async fn removal_repeats_until_fresh_observation_proves_absence() {
        let old = desired(1, 2);
        let new = desired(2, 3);
        let (mut loop_, _) = controller(Source {
            desired: vec![new.clone()],
            revision: 1,
            observations: VecDeque::from([
                (1, vec![observed(&old)]),
                (2, vec![observed(&old)]),
                (3, vec![]),
                (4, vec![observed(&new)]),
            ]),
            ..Source::default()
        })
        .await;
        for (sequence, kind, operations) in [
            (1, BatchKind::Remove, 1),
            (2, BatchKind::Remove, 1),
            (3, BatchKind::Add, 1),
            (4, BatchKind::Converged, 0),
        ] {
            assert_eq!(
                loop_.cycle().await,
                Ok(BatchPreview {
                    revision: 1,
                    observation_sequence: sequence,
                    kind,
                    operations,
                })
            );
        }
        assert_eq!(loop_.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn batch_is_bounded_and_reused_observation_stops() {
        let peers = (1..=200).map(|i| desired(i, i + 1)).collect();
        let (mut loop_, _) = controller(Source {
            desired: peers,
            revision: 1,
            observations: VecDeque::from([(1, vec![]), (1, vec![])]),
            ..Source::default()
        })
        .await;
        assert_eq!(
            loop_.cycle().await,
            Ok(BatchPreview {
                revision: 1,
                observation_sequence: 1,
                kind: BatchKind::Add,
                operations: MAX_BATCH,
            })
        );
        assert_eq!(loop_.cycle().await, Err(ReconcileError::ObservationReused));
        assert_eq!(loop_.cycle().await, Err(ReconcileError::Stopped));
        assert_eq!(loop_.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn revision_change_during_batch_stops_without_summary() {
        let (mut loop_, _) = controller(Source {
            desired: vec![desired(1, 2), desired(2, 3)],
            revision: 1,
            observations: VecDeque::from([(1, vec![])]),
            change_at: Some(2),
            ..Source::default()
        })
        .await;
        assert_eq!(loop_.cycle().await, Err(ReconcileError::RevisionChanged));
        assert_eq!(loop_.cycle().await, Err(ReconcileError::Stopped));
        assert_eq!(loop_.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn incomplete_stale_and_invalid_inputs_never_become_empty_state() {
        for (incomplete, stale, duplicate, error) in [
            (true, false, false, ReconcileError::Incomplete),
            (false, true, false, ReconcileError::StaleSnapshot),
            (false, false, true, ReconcileError::InvalidSnapshot),
        ] {
            let peer = desired(1, 2);
            let (mut loop_, _) = controller(Source {
                revision: 1,
                desired: if duplicate {
                    vec![peer.clone(), peer]
                } else {
                    vec![peer]
                },
                observations: VecDeque::from([(1, vec![])]),
                incomplete,
                stale,
                ..Source::default()
            })
            .await;
            assert_eq!(loop_.cycle().await, Err(error));
            assert_eq!(loop_.cycle().await, Err(ReconcileError::Stopped));
            assert_eq!(loop_.shutdown().await, Ok(()));
        }
    }

    #[test]
    fn read_window_rejects_cached_and_future_capture_times() {
        let started = Instant::now();
        assert_eq!(fresh_read(started, started), Ok(()));
        assert_eq!(
            fresh_read(started - Duration::from_secs(1), started),
            Err(ReconcileError::StaleSnapshot)
        );
        assert_eq!(
            fresh_read(started + Duration::from_secs(60), started),
            Err(ReconcileError::StaleSnapshot)
        );
    }

    #[test]
    fn observed_snapshot_uses_domain_allowed_ip_bound() {
        let peer = ObservedPeer {
            public_key: [1; 32],
            allowed_ips: vec![(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 32); MAX_ALLOWED_IPS + 1],
        };
        assert!(matches!(
            ObservedSnapshot::new(1, vec![peer], true, Instant::now()),
            Err(ReconcileError::InvalidSnapshot)
        ));
    }

    #[tokio::test]
    async fn cached_or_future_snapshot_stops_even_with_fresh_sequence() {
        for (cached_desired, cached_observed, future_observed) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let (mut loop_, _) = controller(Source {
                revision: 1,
                observations: VecDeque::from([(1, vec![])]),
                cached_desired,
                cached_observed,
                future_observed,
                ..Source::default()
            })
            .await;
            assert_eq!(loop_.cycle().await, Err(ReconcileError::StaleSnapshot));
            assert_eq!(loop_.cycle().await, Err(ReconcileError::Stopped));
            assert_eq!(loop_.shutdown().await, Ok(()));
        }
    }

    #[tokio::test]
    async fn lost_lock_and_cancelled_read_stop_cycle() {
        let (mut loop_, active) = controller(Source {
            revision: 1,
            ..Source::default()
        })
        .await;
        active.set(false);
        assert_eq!(
            loop_.cycle().await,
            Err(ReconcileError::Lock(AgentError::LockLost))
        );
        assert_eq!(loop_.cycle().await, Err(ReconcileError::Stopped));
        assert_eq!(loop_.shutdown().await, Ok(()));

        let (mut loop_, _) = controller(Source {
            revision: 1,
            stall: true,
            ..Source::default()
        })
        .await;
        assert!(timeout(Duration::from_millis(20), loop_.cycle())
            .await
            .is_err());
        assert_eq!(loop_.cycle().await, Err(ReconcileError::Stopped));
        assert_eq!(loop_.shutdown().await, Ok(()));
    }

    struct MockHost {
        state: Vec<ObservedPeer>,
        calls: Vec<&'static str>,
        fail_at: Option<usize>,
        ignore_removes: bool,
        lose_lock: Option<Rc<Cell<bool>>>,
    }

    impl MockHost {
        fn new(state: Vec<ObservedPeer>) -> Self {
            Self {
                state,
                calls: Vec::new(),
                fail_at: None,
                ignore_removes: false,
                lose_lock: None,
            }
        }
        fn step(&mut self, name: &'static str) -> Result<(), HostFault> {
            if self.fail_at == Some(self.calls.len()) {
                return Err(HostFault);
            }
            self.calls.push(name);
            if let Some(lock) = &self.lose_lock {
                lock.set(false);
            }
            Ok(())
        }
    }

    impl HostApply for MockHost {
        fn add(&mut self, peer: &DesiredPeer) -> Result<(), HostFault> {
            self.step("add")?;
            self.state.push(observed(peer));
            Ok(())
        }
        fn remove(&mut self, key: &PublicKey) -> Result<(), HostFault> {
            self.step("remove")?;
            if !self.ignore_removes {
                self.state.retain(|p| p.public_key != *key);
            }
            Ok(())
        }
        fn observe(&mut self) -> Result<Vec<ObservedPeer>, HostFault> {
            Ok(self.state.clone())
        }
    }

    fn live() -> ApplyMode {
        let Some(token) = Activation::confirm(Activation::PHRASE) else {
            panic!("phrase");
        };
        ApplyMode::Live(token)
    }

    fn removal_source() -> Source {
        Source {
            desired: vec![desired(2, 3)],
            revision: 1,
            observations: VecDeque::from([
                (1, vec![observed(&desired(1, 2)), observed(&desired(3, 4))]),
                (2, vec![]),
            ]),
            ..Source::default()
        }
    }

    #[tokio::test]
    async fn dry_run_changes_nothing_and_activation_needs_the_exact_phrase() {
        assert!(Activation::confirm("yes").is_none());
        assert!(Activation::confirm("").is_none());
        let (mut loop_, _) = controller(removal_source()).await;
        let mut host = MockHost::new(vec![]);
        let out = loop_.apply_cycle(&mut host, &ApplyMode::DryRun).await;
        assert_eq!(
            out.map(|o| (o.preview.kind, o.applied, o.verified)),
            Ok((BatchKind::Remove, 0, false))
        );
        assert!(host.calls.is_empty());
    }

    #[tokio::test]
    async fn live_removals_are_applied_then_verified() {
        let (mut loop_, _) = controller(removal_source()).await;
        let mut host = MockHost::new(vec![observed(&desired(1, 2)), observed(&desired(3, 4))]);
        let out = loop_.apply_cycle(&mut host, &live()).await;
        assert_eq!(out.map(|o| (o.applied, o.verified)), Ok((2, true)));
        assert_eq!(host.calls, ["remove", "remove"]);
        assert!(host.state.is_empty());
        // additions are a separate, later cycle
        let out = loop_.apply_cycle(&mut host, &live()).await;
        assert_eq!(
            out.map(|o| (o.preview.kind, o.applied, o.verified)),
            Ok((BatchKind::Add, 1, true))
        );
        assert_eq!(host.calls, ["remove", "remove", "add"]);
    }

    #[tokio::test]
    async fn a_lost_lock_stops_before_the_next_change() {
        let (mut loop_, active) = controller(removal_source()).await;
        let mut host = MockHost::new(vec![observed(&desired(1, 2)), observed(&desired(3, 4))]);
        host.lose_lock = Some(active);
        let out = loop_.apply_cycle(&mut host, &live()).await;
        assert_eq!(out, Err(ReconcileError::Lock(AgentError::LockLost)));
        assert_eq!(host.calls.len(), 1);
        assert_eq!(
            loop_.apply_cycle(&mut host, &live()).await,
            Err(ReconcileError::Stopped)
        );
    }

    #[tokio::test]
    async fn a_host_failure_or_unexpected_result_stops_without_retry() {
        let (mut loop_, _) = controller(removal_source()).await;
        let mut host = MockHost::new(vec![observed(&desired(1, 2)), observed(&desired(3, 4))]);
        host.fail_at = Some(1);
        assert_eq!(
            loop_.apply_cycle(&mut host, &live()).await,
            Err(ReconcileError::Host)
        );
        assert_eq!(host.calls.len(), 1);
        assert_eq!(
            loop_.apply_cycle(&mut host, &live()).await,
            Err(ReconcileError::Stopped)
        );

        let (mut loop_, _) = controller(removal_source()).await;
        let mut host = MockHost::new(vec![observed(&desired(1, 2)), observed(&desired(3, 4))]);
        host.ignore_removes = true;
        assert_eq!(
            loop_.apply_cycle(&mut host, &live()).await,
            Err(ReconcileError::Verification)
        );
        assert_eq!(
            loop_.apply_cycle(&mut host, &live()).await,
            Err(ReconcileError::Stopped)
        );
    }
}
