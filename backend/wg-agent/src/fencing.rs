//! Pure mock model of the resource owner's fencing state machine.
//!
//! All evidence and persistence here are simulated inputs, not credentials,
//! real lock proofs or durable storage. No IPC, database, filesystem, kernel
//! or network operations. A permit is only a model token, not an executor API.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use isp_domain::wireguard::{reconcile, DesiredPeer, ObservedPeer, Plan, PublicKey};

const MAX_PROOF_AGE: Duration = Duration::from_secs(5);
const SUPERVISOR_LEASE_AGE: Duration = Duration::from_secs(5);

/// Opaque model identifiers stand in for authenticated installation, resource,
/// primary, session, controller, connection and challenge identities.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MockBinding {
    pub installation: u128,
    pub resource: u128,
    pub primary: u128,
    pub session: u128,
    pub controller: u128,
    pub connection: u128,
    pub challenge: u128,
    pub supervisor: u128,
}

impl MockBinding {
    fn valid(self) -> bool {
        [
            self.installation,
            self.resource,
            self.primary,
            self.session,
            self.controller,
            self.connection,
            self.challenge,
            self.supervisor,
        ]
        .into_iter()
        .all(|id| id != 0)
    }
}

/// Simulated persistent record. Never synthesized from a missing real file.
/// The only zero high-water record is an explicitly provisioned fixture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MockRecord {
    installation: u128,
    resource: u128,
    high_water: i64,
    recovery_required: bool,
}

impl MockRecord {
    pub fn provision(installation: u128, resource: u128) -> Result<Self, FenceError> {
        if installation == 0 || resource == 0 {
            return Err(FenceError::InvalidIdentity);
        }
        Ok(Self {
            installation,
            resource,
            high_water: 0,
            recovery_required: false,
        })
    }

    pub fn high_water(self) -> i64 {
        self.high_water
    }

    pub fn recovery_required(self) -> bool {
        self.recovery_required
    }
}

/// Explicit modeled persistence outcomes, including a write whose
/// acknowledgement is lost. Not a real storage abstraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MockPersist {
    Confirmed,
    FailedBeforeWrite,
    UncertainAfterWrite,
}

pub struct MockJournal {
    record: MockRecord,
}

impl MockJournal {
    pub fn new(record: MockRecord) -> Self {
        Self { record }
    }

    pub fn record(&self) -> MockRecord {
        self.record
    }
}

/// Evidence supplied by a simulated independent verifier. No caller
/// assertions from a future IPC request may be converted directly into
/// these fields. Real verifier and persistence adapters require review.
pub struct MockEvidence {
    pub binding: MockBinding,
    pub epoch: i64,
    pub revision: i64,
    pub verification_sequence: i64,
    pub captured_at: Instant,
    pub reporting_enabled: bool,
    pub epoch_issued: bool,
    pub committed: bool,
    pub primary_verified: bool,
    pub original_locks: bool,
    pub owned_interface: bool,
    pub supervisor_lease: MockSupervisorLease,
    /// Required for admission, not for an already active operation.
    pub independently_quarantined: bool,
    pub prior_work_drained: bool,
}

/// Independent supervisor's simulated heartbeat. The supervisor identity
/// is part of the admitted binding, so a reboot/new incarnation cannot
/// silently renew the old lease. Not data from the request envelope.
pub struct MockSupervisorLease {
    pub binding: MockBinding,
    pub epoch: i64,
    pub renewed_at: Instant,
    pub valid: bool,
}

/// Complete, independently acquired snapshots, not a caller's chosen plan.
pub struct MockSnapshot<'a> {
    pub binding: MockBinding,
    pub epoch: i64,
    pub revision: i64,
    pub observation_sequence: i64,
    pub read_started: Instant,
    pub captured_at: Instant,
    pub complete: bool,
    pub desired: &'a [DesiredPeer],
    pub observed: &'a [ObservedPeer],
}

#[derive(Clone, PartialEq, Eq)]
pub enum MockCommand {
    Add(DesiredPeer),
    Remove(PublicKey),
}

/// Untrusted request envelope. It confers no authority.
pub struct MockRequest {
    pub binding: MockBinding,
    pub epoch: i64,
    pub sequence: i64,
    pub revision: i64,
    pub observation_sequence: i64,
    pub command: MockCommand,
}

/// Private fields, non-cloneable and no Debug; exact model dispatch identity.
pub struct MockPermit {
    binding: MockBinding,
    epoch: i64,
    sequence: i64,
    revision: i64,
}

struct InFlight {
    sequence: i64,
    revision: i64,
    started: Instant,
    command: MockCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FencePhase {
    Quarantined,
    Admitting,
    Active,
    Stopping,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FenceError {
    InvalidIdentity,
    InvalidPhase,
    StaleEpoch,
    InvalidEvidence,
    StaleProof,
    SupervisorLeaseLost,
    PersistenceUncertain,
    Busy,
    InvalidSequence,
    RevisionChanged,
    InvalidSnapshot,
    UnauthorizedOperation,
    CompletionUncertain,
    Stopped,
}

/// Supervisor proof is independent of database availability; this too is
/// only a simulated input. A lost DB session must not prevent quarantine.
pub struct MockDrain {
    pub binding: MockBinding,
    pub epoch: i64,
    pub independently_quarantined: bool,
    pub all_work_terminated: bool,
}

/// One incarnation, never reactivated after stop. A new incarnation must
/// load the same durable record and independently prove prior termination.
pub struct MockFencer {
    binding: MockBinding,
    record: MockRecord,
    phase: FencePhase,
    epoch: i64,
    last_verification: i64,
    last_observation: i64,
    last_sequence: i64,
    last_revision: i64,
    in_flight: Option<InFlight>,
    cleanup_confirmed: bool,
    supervisor_renewed_at: Option<Instant>,
}

fn fresh(captured: Instant, now: Instant) -> bool {
    now.checked_duration_since(captured)
        .is_some_and(|age| age <= MAX_PROOF_AGE)
}

impl MockFencer {
    pub fn new(binding: MockBinding, record: MockRecord) -> Result<Self, FenceError> {
        if !binding.valid()
            || binding.installation != record.installation
            || binding.resource != record.resource
        {
            return Err(FenceError::InvalidIdentity);
        }
        Ok(Self {
            binding,
            record,
            phase: FencePhase::Quarantined,
            epoch: 0,
            last_verification: 0,
            last_observation: 0,
            last_sequence: 0,
            last_revision: 0,
            in_flight: None,
            cleanup_confirmed: false,
            supervisor_renewed_at: None,
        })
    }

    pub fn phase(&self) -> FencePhase {
        self.phase
    }

    pub fn has_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn can_release_guards(&self) -> bool {
        self.phase == FencePhase::Stopped && self.cleanup_confirmed && !self.has_in_flight()
    }

    /// No operation is allowed once stopped, even after confirmed cleanup.
    pub fn stop(&mut self) {
        self.phase = FencePhase::Stopped;
    }

    fn fail<T>(&mut self, error: FenceError) -> Result<T, FenceError> {
        self.stop();
        Err(error)
    }

    /// Independent watchdog tick; an expired lease is never revived by
    /// a later heartbeat. The caller must schedule ticks in a real adapter.
    pub fn check_supervisor_deadline(&mut self, now: Instant) -> Result<(), FenceError> {
        if self.phase == FencePhase::Stopped {
            return Err(FenceError::Stopped);
        }
        if !matches!(self.phase, FencePhase::Admitting | FencePhase::Active) {
            return Err(FenceError::InvalidPhase);
        }
        if !self.supervisor_renewed_at.is_some_and(|renewed| {
            now.checked_duration_since(renewed)
                .is_some_and(|age| age < SUPERVISOR_LEASE_AGE)
        }) {
            return self.fail(FenceError::SupervisorLeaseLost);
        }
        Ok(())
    }

    fn verify_supervisor(
        &mut self,
        lease: &MockSupervisorLease,
        epoch: i64,
        now: Instant,
    ) -> Result<(), FenceError> {
        if self.supervisor_renewed_at.is_some() {
            self.check_supervisor_deadline(now)?;
        }
        if !lease.valid
            || lease.binding != self.binding
            || lease.epoch != epoch
            || !now
                .checked_duration_since(lease.renewed_at)
                .is_some_and(|age| age < SUPERVISOR_LEASE_AGE)
            || self
                .supervisor_renewed_at
                .is_some_and(|previous| lease.renewed_at < previous)
        {
            return self.fail(FenceError::SupervisorLeaseLost);
        }
        self.supervisor_renewed_at = Some(lease.renewed_at);
        Ok(())
    }

    /// Simulate a heartbeat during idle or in-flight work. The model does
    /// not open or close paths, or schedule an actual watchdog.
    pub fn renew_supervisor(
        &mut self,
        lease: &MockSupervisorLease,
        now: Instant,
    ) -> Result<(), FenceError> {
        if self.phase == FencePhase::Stopped {
            return Err(FenceError::Stopped);
        }
        if self.phase != FencePhase::Active {
            return Err(FenceError::InvalidPhase);
        }
        self.verify_supervisor(lease, self.epoch, now)
    }

    fn verify(
        &mut self,
        evidence: &MockEvidence,
        now: Instant,
        epoch: i64,
    ) -> Result<(), FenceError> {
        if evidence.binding != self.binding
            || epoch <= 0
            || evidence.epoch != epoch
            || !evidence.reporting_enabled
            || !evidence.epoch_issued
            || !evidence.committed
            || !evidence.primary_verified
            || !evidence.original_locks
            || !evidence.owned_interface
        {
            return self.fail(FenceError::InvalidEvidence);
        }
        if evidence.verification_sequence <= self.last_verification
            || !fresh(evidence.captured_at, now)
        {
            return self.fail(FenceError::StaleProof);
        }
        if evidence.revision <= 0 || evidence.revision < self.last_revision {
            return self.fail(FenceError::RevisionChanged);
        }
        self.verify_supervisor(&evidence.supervisor_lease, epoch, now)?;
        self.last_verification = evidence.verification_sequence;
        self.last_revision = evidence.revision;
        Ok(())
    }

    /// Admission does not grant even a mock permit before persistence.
    pub fn prepare_admission(
        &mut self,
        evidence: &MockEvidence,
        now: Instant,
    ) -> Result<(), FenceError> {
        if self.phase == FencePhase::Stopped {
            return Err(FenceError::Stopped);
        }
        if self.phase != FencePhase::Quarantined {
            return self.fail(FenceError::InvalidPhase);
        }
        if evidence.epoch <= self.record.high_water {
            return self.fail(FenceError::StaleEpoch);
        }
        self.verify(evidence, now, evidence.epoch)?;
        if !evidence.independently_quarantined || !evidence.prior_work_drained {
            return self.fail(FenceError::CompletionUncertain);
        }
        self.epoch = evidence.epoch;
        self.phase = FencePhase::Admitting;
        Ok(())
    }

    /// Model the resource-side persistence and re-verification boundary.
    /// An uncertain acknowledgement burns the epoch if the write happened;
    /// it never produces an active incarnation or a retry.
    pub fn persist_admission(
        &mut self,
        journal: &mut MockJournal,
        evidence: &MockEvidence,
        now: Instant,
        outcome: MockPersist,
    ) -> Result<(), FenceError> {
        if self.phase == FencePhase::Stopped {
            return Err(FenceError::Stopped);
        }
        if self.phase != FencePhase::Admitting {
            return self.fail(FenceError::InvalidPhase);
        }
        if journal.record != self.record || self.epoch <= journal.record.high_water {
            return self.fail(FenceError::StaleEpoch);
        }
        self.verify(evidence, now, self.epoch)?;
        if !evidence.independently_quarantined || !evidence.prior_work_drained {
            return self.fail(FenceError::CompletionUncertain);
        }
        if outcome == MockPersist::FailedBeforeWrite {
            return self.fail(FenceError::PersistenceUncertain);
        }
        journal.record.high_water = self.epoch;
        journal.record.recovery_required = true;
        if outcome == MockPersist::UncertainAfterWrite {
            return self.fail(FenceError::PersistenceUncertain);
        }
        self.record = journal.record;
        self.phase = FencePhase::Active;
        Ok(())
    }

    fn check_journal(&mut self, journal: &MockJournal) -> Result<(), FenceError> {
        if journal.record != self.record
            || journal.record.high_water != self.epoch
            || !journal.record.recovery_required
        {
            return self.fail(FenceError::PersistenceUncertain);
        }
        Ok(())
    }

    fn check_snapshot(
        &mut self,
        snapshot: &MockSnapshot<'_>,
        revision: i64,
        now: Instant,
    ) -> Result<Plan, FenceError> {
        if !snapshot.complete
            || snapshot.binding != self.binding
            || snapshot.epoch != self.epoch
            || snapshot.observation_sequence <= self.last_observation
            || snapshot.captured_at < snapshot.read_started
            || !fresh(snapshot.read_started, now)
            || !fresh(snapshot.captured_at, now)
        {
            return self.fail(FenceError::InvalidSnapshot);
        }
        if snapshot.revision != revision {
            return self.fail(FenceError::RevisionChanged);
        }
        match reconcile(snapshot.desired, snapshot.observed) {
            Ok(plan) => {
                self.last_observation = snapshot.observation_sequence;
                Ok(plan)
            }
            Err(_) => self.fail(FenceError::InvalidSnapshot),
        }
    }

    /// Simulate dispatch of one operation only. Recompute the independently
    /// supplied plan for each operation; no stale batch or cached proof.
    /// Consume sequence before handing out the private model token.
    pub fn begin_operation(
        &mut self,
        journal: &MockJournal,
        request: &MockRequest,
        evidence: &MockEvidence,
        snapshot: &MockSnapshot<'_>,
        now: Instant,
    ) -> Result<MockPermit, FenceError> {
        if self.phase == FencePhase::Stopped {
            return Err(FenceError::Stopped);
        }
        if self.phase != FencePhase::Active {
            return Err(FenceError::InvalidPhase);
        }
        self.check_supervisor_deadline(now)?;
        // Reject untrusted envelope errors before acquiring/consuming proof.
        // Independent watchdog and completion paths own authority loss.
        if self.in_flight.is_some() {
            return Err(FenceError::Busy);
        }
        if request.binding != self.binding || request.epoch != self.epoch {
            return Err(FenceError::InvalidIdentity);
        }
        if self.last_sequence.checked_add(1) != Some(request.sequence) {
            return Err(FenceError::InvalidSequence);
        }
        self.check_journal(journal)?;
        self.verify(evidence, now, self.epoch)?;
        let plan = self.check_snapshot(snapshot, evidence.revision, now)?;
        // Trusted evidence and snapshot mismatches are fatal; a stale
        // request's revision or observation binding is only a rejection.
        if request.revision != evidence.revision {
            return Err(FenceError::RevisionChanged);
        }
        if request.observation_sequence != snapshot.observation_sequence {
            return Err(FenceError::InvalidSnapshot);
        }
        let allowed = match (&request.command, plan) {
            (MockCommand::Add(peer), Plan::Add(peers)) => peers.contains(peer),
            (MockCommand::Remove(key), Plan::Remove(keys)) => keys.contains(key),
            _ => false,
        };
        if !allowed {
            return Err(FenceError::UnauthorizedOperation);
        }
        self.last_sequence = request.sequence;
        self.in_flight = Some(InFlight {
            sequence: request.sequence,
            revision: request.revision,
            started: now,
            command: request.command.clone(),
        });
        Ok(MockPermit {
            binding: self.binding,
            epoch: self.epoch,
            sequence: request.sequence,
            revision: request.revision,
        })
    }

    /// Model verified completion. A success reply alone cannot finish work:
    /// require new proof, actual termination and a fresh complete
    /// post-dispatch observation showing the requested effect.
    pub fn finish_operation(
        &mut self,
        journal: &MockJournal,
        permit: MockPermit,
        evidence: &MockEvidence,
        snapshot: &MockSnapshot<'_>,
        now: Instant,
    ) -> Result<(), FenceError> {
        if self.phase == FencePhase::Stopped {
            return Err(FenceError::Stopped);
        }
        if self.phase != FencePhase::Active {
            return self.fail(FenceError::InvalidPhase);
        }
        let Some(flight) = self.in_flight.as_ref() else {
            return self.fail(FenceError::CompletionUncertain);
        };
        if permit.binding != self.binding
            || permit.epoch != self.epoch
            || permit.sequence != flight.sequence
            || permit.revision != flight.revision
            || snapshot.read_started < flight.started
            || !fresh(flight.started, now)
            || !evidence.prior_work_drained
        {
            return self.fail(FenceError::CompletionUncertain);
        }
        let command = flight.command.clone();
        let revision = flight.revision;
        self.check_journal(journal)?;
        self.verify(evidence, now, self.epoch)?;
        if evidence.revision != revision {
            return self.fail(FenceError::RevisionChanged);
        }
        self.check_snapshot(snapshot, revision, now)?;
        let effect_verified = match command {
            MockCommand::Remove(key) => snapshot.observed.iter().all(|p| p.public_key != key),
            MockCommand::Add(peer) => snapshot.observed.iter().any(|p| {
                p.public_key == peer.public_key
                    && p.allowed_ips.as_slice() == [(IpAddr::V4(peer.tunnel_ip), 32)]
            }),
        };
        if !effect_verified {
            return self.fail(FenceError::CompletionUncertain);
        }
        self.in_flight = None;
        Ok(())
    }

    /// No new admission while stopping; dropping a permit is not cleanup.
    pub fn begin_shutdown(&mut self) {
        if self.phase != FencePhase::Stopped {
            self.phase = FencePhase::Stopping;
        }
    }

    /// Explicit independent quarantine/drain proof can release modeled
    /// guards, but cannot reactivate this incarnation. The recovery marker
    /// deliberately remains set until a later reviewed persistence adapter
    /// implements verified clean shutdown.
    pub fn confirm_drained(&mut self, proof: &MockDrain) -> Result<(), FenceError> {
        if !matches!(self.phase, FencePhase::Stopping | FencePhase::Stopped)
            || proof.binding != self.binding
            || proof.epoch != self.epoch
            || !proof.independently_quarantined
            || !proof.all_work_terminated
        {
            return self.fail(FenceError::CompletionUncertain);
        }
        self.in_flight = None;
        self.cleanup_confirmed = true;
        self.stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn binding() -> MockBinding {
        MockBinding {
            installation: 1,
            resource: 2,
            primary: 3,
            session: 4,
            controller: 5,
            connection: 6,
            challenge: 7,
            supervisor: 8,
        }
    }

    fn evidence(now: Instant, epoch: i64, seq: i64) -> MockEvidence {
        MockEvidence {
            binding: binding(),
            epoch,
            revision: 1,
            verification_sequence: seq,
            captured_at: now,
            reporting_enabled: true,
            epoch_issued: true,
            committed: true,
            primary_verified: true,
            original_locks: true,
            owned_interface: true,
            supervisor_lease: MockSupervisorLease {
                binding: binding(),
                epoch,
                renewed_at: now,
                valid: true,
            },
            independently_quarantined: true,
            prior_work_drained: true,
        }
    }

    fn fixture() -> (MockFencer, MockJournal) {
        let record = MockRecord::provision(1, 2).expect("valid fixture");
        (
            MockFencer::new(binding(), record).expect("valid model"),
            MockJournal::new(record),
        )
    }

    fn active(now: Instant) -> (MockFencer, MockJournal) {
        let (mut f, mut j) = fixture();
        assert_eq!(f.prepare_admission(&evidence(now, 1, 1), now), Ok(()));
        assert_eq!(
            f.persist_admission(&mut j, &evidence(now, 1, 2), now, MockPersist::Confirmed),
            Ok(())
        );
        (f, j)
    }

    fn peer(key: u8, host: u8) -> DesiredPeer {
        DesiredPeer {
            public_key: [key; 32],
            tunnel_ip: Ipv4Addr::new(100, 96, 0, host),
        }
    }

    fn observed(p: &DesiredPeer) -> ObservedPeer {
        ObservedPeer {
            public_key: p.public_key,
            allowed_ips: vec![(IpAddr::V4(p.tunnel_ip), 32)],
        }
    }

    fn snapshot<'a>(
        now: Instant,
        sequence: i64,
        desired: &'a [DesiredPeer],
        observed: &'a [ObservedPeer],
    ) -> MockSnapshot<'a> {
        MockSnapshot {
            binding: binding(),
            epoch: 1,
            revision: 1,
            observation_sequence: sequence,
            read_started: now,
            captured_at: now,
            complete: true,
            desired,
            observed,
        }
    }

    fn request(sequence: i64, observation_sequence: i64, command: MockCommand) -> MockRequest {
        MockRequest {
            binding: binding(),
            epoch: 1,
            sequence,
            revision: 1,
            observation_sequence,
            command,
        }
    }

    #[test]
    fn admission_requires_issued_committed_epoch_and_independent_proof() {
        let now = Instant::now();
        for invalid in 0..8 {
            let (mut f, j) = fixture();
            let mut e = evidence(now, 1, 1);
            match invalid {
                0 => e.epoch_issued = false,
                1 => e.reporting_enabled = false,
                2 => e.committed = false,
                3 => e.primary_verified = false,
                4 => e.original_locks = false,
                5 => e.owned_interface = false,
                6 => e.independently_quarantined = false,
                _ => e.binding.session += 1,
            }
            assert_eq!(
                f.prepare_admission(&e, now),
                Err(if invalid == 6 {
                    FenceError::CompletionUncertain
                } else {
                    FenceError::InvalidEvidence
                })
            );
            assert_eq!(f.phase(), FencePhase::Stopped);
            assert_eq!(j.record().high_water(), 0);
        }
    }

    #[test]
    fn no_dispatch_before_persistence_and_uncertain_write_burns_epoch() {
        let now = Instant::now();
        let (mut f, j) = fixture();
        f.prepare_admission(&evidence(now, 1, 1), now)
            .expect("prepare");
        let p = peer(1, 2);
        assert!(matches!(
            f.begin_operation(
                &j,
                &request(1, 1, MockCommand::Add(p.clone())),
                &evidence(now, 1, 2),
                &snapshot(now, 1, &[p], &[]),
                now,
            ),
            Err(FenceError::InvalidPhase)
        ));
        for outcome in [
            MockPersist::FailedBeforeWrite,
            MockPersist::UncertainAfterWrite,
        ] {
            let (mut f, mut j) = fixture();
            f.prepare_admission(&evidence(now, 1, 1), now)
                .expect("prepare");
            assert_eq!(
                f.persist_admission(&mut j, &evidence(now, 1, 2), now, outcome),
                Err(FenceError::PersistenceUncertain)
            );
            assert_eq!(f.phase(), FencePhase::Stopped);
            assert_eq!(
                j.record().high_water(),
                if outcome == MockPersist::UncertainAfterWrite {
                    1
                } else {
                    0
                }
            );
        }
    }

    #[test]
    fn restart_rejects_old_epoch_and_requires_prior_drain() {
        let now = Instant::now();
        let (_, mut j) = active(now);
        assert!(j.record().recovery_required());
        let mut new_binding = binding();
        new_binding.controller += 1;
        new_binding.connection += 1;
        new_binding.challenge += 1;
        for epoch in [0, 1, 2] {
            let mut f = MockFencer::new(new_binding, j.record()).expect("restart");
            let mut e = evidence(now, epoch, 1);
            e.binding = new_binding;
            e.supervisor_lease.binding = new_binding;
            e.prior_work_drained = false;
            assert_eq!(
                f.prepare_admission(&e, now),
                Err(if epoch <= 1 {
                    FenceError::StaleEpoch
                } else {
                    FenceError::CompletionUncertain
                })
            );
        }
        let mut f = MockFencer::new(new_binding, j.record()).expect("restart");
        let mut e = evidence(now, 2, 1);
        e.binding = new_binding;
        e.supervisor_lease.binding = new_binding;
        f.prepare_admission(&e, now).expect("new epoch");
        e.verification_sequence = 2;
        f.persist_admission(&mut j, &e, now, MockPersist::Confirmed)
            .expect("persist higher epoch");
        assert_eq!(j.record().high_water(), 2);
    }

    #[test]
    fn remove_before_add_and_verify_post_operation_effect() {
        let now = Instant::now();
        let (mut f, j) = active(now);
        let old = peer(1, 2);
        let wanted = [peer(2, 3)];
        let before = [observed(&old)];
        let remove = request(1, 1, MockCommand::Remove(old.public_key));
        let token = f
            .begin_operation(
                &j,
                &remove,
                &evidence(now, 1, 3),
                &snapshot(now, 1, &wanted, &before),
                now,
            )
            .expect("remove");
        f.finish_operation(
            &j,
            token,
            &evidence(now, 1, 4),
            &snapshot(now, 2, &wanted, &[]),
            now,
        )
        .expect("verified absent");
        let add = request(2, 3, MockCommand::Add(wanted[0].clone()));
        let token = f
            .begin_operation(
                &j,
                &add,
                &evidence(now, 1, 5),
                &snapshot(now, 3, &wanted, &[]),
                now,
            )
            .expect("add");
        f.finish_operation(
            &j,
            token,
            &evidence(now, 1, 6),
            &snapshot(now, 4, &wanted, &[observed(&wanted[0])]),
            now,
        )
        .expect("verified exact peer");
        assert!(!f.has_in_flight());
        assert_eq!(f.phase(), FencePhase::Active);
    }

    #[test]
    fn unauthorized_add_while_revocation_remains_is_refused() {
        let now = Instant::now();
        let (mut f, j) = active(now);
        let wanted = [peer(2, 3)];
        assert!(matches!(
            f.begin_operation(
                &j,
                &request(1, 1, MockCommand::Add(wanted[0].clone())),
                &evidence(now, 1, 3),
                &snapshot(now, 1, &wanted, &[observed(&peer(1, 2))]),
                now,
            ),
            Err(FenceError::UnauthorizedOperation)
        ));
        assert_eq!(f.phase(), FencePhase::Active);
        assert!(!f.has_in_flight());
    }

    #[test]
    fn stale_epoch_reordered_sequence_cached_proof_and_revision_are_refused() {
        let now = Instant::now();
        let wanted = [peer(1, 2)];
        for case in 0..7 {
            let (mut f, j) = active(now);
            let mut r = request(1, 1, MockCommand::Add(wanted[0].clone()));
            let mut e = evidence(now, 1, 3);
            let mut s = snapshot(now, 1, &wanted, &[]);
            let expected = match case {
                0 => {
                    r.epoch = 0;
                    FenceError::InvalidIdentity
                }
                1 => {
                    r.sequence = 2;
                    FenceError::InvalidSequence
                }
                2 => {
                    e.verification_sequence = 2;
                    FenceError::StaleProof
                }
                3 => {
                    e.captured_at = now - Duration::from_secs(6);
                    FenceError::StaleProof
                }
                4 => {
                    e.revision = 2;
                    FenceError::RevisionChanged
                }
                5 => {
                    s.captured_at = now - Duration::from_secs(1);
                    FenceError::InvalidSnapshot
                }
                _ => {
                    e.binding.primary += 1;
                    FenceError::InvalidEvidence
                }
            };
            assert!(matches!(f.begin_operation(&j, &r, &e, &s, now), Err(x) if x == expected));
            assert_eq!(
                f.phase(),
                if case < 2 {
                    FencePhase::Active
                } else {
                    FencePhase::Stopped
                }
            );
        }
    }

    #[test]
    fn overlapping_request_is_nonfatal_but_stop_retains_in_flight_until_drain() {
        let now = Instant::now();
        let (mut f, j) = active(now);
        let wanted = [peer(1, 2)];
        let r = request(1, 1, MockCommand::Add(wanted[0].clone()));
        let token = f
            .begin_operation(
                &j,
                &r,
                &evidence(now, 1, 3),
                &snapshot(now, 1, &wanted, &[]),
                now,
            )
            .expect("dispatch");
        assert!(matches!(
            f.begin_operation(
                &j,
                &r,
                &evidence(now, 1, 4),
                &snapshot(now, 2, &wanted, &[]),
                now
            ),
            Err(FenceError::Busy)
        ));
        assert_eq!(f.phase(), FencePhase::Active);
        assert!(f.has_in_flight());
        assert!(!f.can_release_guards());
        f.stop();
        assert_eq!(
            f.finish_operation(
                &j,
                token,
                &evidence(now, 1, 5),
                &snapshot(now, 3, &wanted, &[]),
                now
            ),
            Err(FenceError::Stopped)
        );
        let mut drain = MockDrain {
            binding: binding(),
            epoch: 1,
            independently_quarantined: true,
            all_work_terminated: false,
        };
        assert_eq!(
            f.confirm_drained(&drain),
            Err(FenceError::CompletionUncertain)
        );
        assert!(!f.can_release_guards());
        drain.all_work_terminated = true;
        assert_eq!(f.confirm_drained(&drain), Ok(()));
        assert!(f.can_release_guards());
        assert_eq!(
            f.prepare_admission(&evidence(now, 2, 6), now),
            Err(FenceError::Stopped)
        );
    }

    #[test]
    fn rejected_request_does_not_consume_operation_sequence() {
        let now = Instant::now();
        let (mut f, j) = active(now);
        let wanted = [peer(1, 2)];
        let mut r = request(2, 1, MockCommand::Add(wanted[0].clone()));
        assert!(matches!(
            f.begin_operation(
                &j,
                &r,
                &evidence(now, 1, 3),
                &snapshot(now, 1, &wanted, &[]),
                now
            ),
            Err(FenceError::InvalidSequence)
        ));
        r.sequence = 1;
        r.revision = 2;
        assert!(matches!(
            f.begin_operation(
                &j,
                &r,
                &evidence(now, 1, 3),
                &snapshot(now, 1, &wanted, &[]),
                now
            ),
            Err(FenceError::RevisionChanged)
        ));
        r.revision = 1;
        r.observation_sequence = 2;
        let mut e = evidence(now, 1, 4);
        e.independently_quarantined = false;
        assert!(f
            .begin_operation(&j, &r, &e, &snapshot(now, 2, &wanted, &[]), now)
            .is_ok());
        assert_eq!(f.phase(), FencePhase::Active);
    }

    #[test]
    fn supervisor_lease_expiry_is_permanent_even_during_idle() {
        let now = Instant::now();
        let (mut f, _) = active(now);
        let later = now + Duration::from_secs(4);
        let e = evidence(later, 1, 3);
        assert_eq!(f.renew_supervisor(&e.supervisor_lease, later), Ok(()));
        assert_eq!(f.check_supervisor_deadline(later), Ok(()));
        let expired = later + SUPERVISOR_LEASE_AGE;
        assert_eq!(
            f.check_supervisor_deadline(expired),
            Err(FenceError::SupervisorLeaseLost)
        );
        let e = evidence(expired, 1, 4);
        assert_eq!(
            f.renew_supervisor(&e.supervisor_lease, expired),
            Err(FenceError::Stopped)
        );
        assert!(!f.can_release_guards());
    }

    #[test]
    fn invalid_or_rebooted_supervisor_refuses_admission_and_operations() {
        let now = Instant::now();
        for case in 0..4 {
            let (mut f, _) = fixture();
            let mut e = evidence(now, 1, 1);
            match case {
                0 => e.supervisor_lease.valid = false,
                1 => e.supervisor_lease.binding.supervisor += 1,
                2 => e.supervisor_lease.renewed_at = now + Duration::from_secs(1),
                _ => e.supervisor_lease.renewed_at = now - SUPERVISOR_LEASE_AGE,
            }
            assert_eq!(
                f.prepare_admission(&e, now),
                Err(FenceError::SupervisorLeaseLost)
            );
            let (mut f, _) = active(now);
            assert_eq!(
                f.renew_supervisor(&e.supervisor_lease, now),
                Err(FenceError::SupervisorLeaseLost)
            );
            assert_eq!(f.phase(), FencePhase::Stopped);
        }
    }

    #[test]
    fn deterministic_randomized_stale_epoch_and_stopped_invariants() {
        let now = Instant::now();
        let wanted = [peer(1, 2)];
        let (mut f, j) = active(now);
        let mut rng = 0x6a09_e667_f3bc_c909_u64;
        for _ in 0..512 {
            // Fixed-seed xorshift for reproducibility, not cryptography.
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let mut r = request(1, 1, MockCommand::Add(wanted[0].clone()));
            r.epoch = -((rng % 1000) as i64);
            assert!(matches!(
                f.begin_operation(
                    &j,
                    &r,
                    &evidence(now, 1, 3),
                    &snapshot(now, 1, &wanted, &[]),
                    now
                ),
                Err(FenceError::InvalidIdentity)
            ));
            assert_eq!(f.phase(), FencePhase::Active);
        }
        f.stop();
        for seq in 1..=128 {
            assert!(matches!(
                f.begin_operation(
                    &j,
                    &request(seq, seq, MockCommand::Add(wanted[0].clone())),
                    &evidence(now, 1, seq + 2),
                    &snapshot(now, seq, &wanted, &[]),
                    now
                ),
                Err(FenceError::Stopped)
            ));
        }
    }

    #[test]
    fn unverified_effect_or_timeout_never_releases_in_flight() {
        let now = Instant::now();
        let wanted = [peer(1, 2)];
        for late in [false, true] {
            let (mut f, j) = active(now);
            let token = f
                .begin_operation(
                    &j,
                    &request(1, 1, MockCommand::Add(wanted[0].clone())),
                    &evidence(now, 1, 3),
                    &snapshot(now, 1, &wanted, &[]),
                    now,
                )
                .expect("dispatch");
            let end = if late {
                now + Duration::from_secs(6)
            } else {
                now
            };
            assert_eq!(
                f.finish_operation(
                    &j,
                    token,
                    &evidence(end, 1, 4),
                    &snapshot(end, 2, &wanted, &[]),
                    end
                ),
                Err(FenceError::CompletionUncertain)
            );
            assert!(f.has_in_flight());
            assert!(!f.can_release_guards());
        }
    }
}
