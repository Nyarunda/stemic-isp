//! Lab-only bounded Unix IPC and simulated resource helper.
//!
//! No listener creation, arbitrary path, network execution,
//! privileges or service entry point. An operator-owned supervisor must
//! supply the accepted stream and independently acquired mock evidence.
//! Optional DB-gated simulation uses the independent verifier without
//! turning its DB proof into mock host or resource evidence.
//! The real journal is reused unchanged; the fencer is a shadow model,
//! not proof of database, kernel, host-lock or firewall authority.

use std::fs;
use std::net::Ipv4Addr;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use std::time::{Duration, Instant};

use isp_domain::wireguard::{DesiredPeer, ObservedPeer};
use rustix::process::geteuid;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::fencing::{
    MockBinding, MockCommand, MockEvidence, MockFencer, MockJournal, MockPersist, MockRecord,
    MockRequest, MockSnapshot,
};
use crate::fencing_journal::{JournalIdentity, LabJournal};
use crate::postgres_lock::epoch_verifier::{EpochBinding, LabEpochVerifier};

const SOCKET: &str = "/run/isp-wg-helper-lab/control.sock";
const WINDOW: Duration = Duration::from_secs(5);
const FRAME_SIZE: usize = 70;
const VERSION: u8 = 1;
const ACK: u8 = 1;
const REJECT: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperError {
    Privileged,
    InvalidEndpoint,
    InvalidPeer,
    Protocol,
    Timeout,
    Disconnected,
    Journal,
    Evidence,
    Stopped,
}

/// Expected local peer identity supplied by a trusted supervisor, never
/// by the stream. PID alone is not a process-incarnation proof.
pub struct ExpectedPeer {
    pub uid: u32,
    pub gid: u32,
    pub pid: i32,
}

fn check_peer(stream: &UnixStream, expected: &ExpectedPeer) -> Result<(), HelperError> {
    let actual = stream.peer_cred().map_err(|_| HelperError::InvalidPeer)?;
    if expected.uid == 0
        || expected.pid <= 0
        || actual.uid() != expected.uid
        || actual.gid() != expected.gid
        || actual.pid() != Some(expected.pid)
    {
        return Err(HelperError::InvalidPeer);
    }
    Ok(())
}

fn check_endpoint(stream: &UnixStream, peer: &ExpectedPeer) -> Result<(), HelperError> {
    let uid = geteuid().as_raw();
    if uid == 0 {
        return Err(HelperError::Privileged);
    }
    if peer.uid == uid {
        return Err(HelperError::InvalidPeer);
    }
    // Only an already accepted, supervisor-provisioned pathname socket.
    // Never bind, unlink, follow a symlink or accept a path from the wire.
    let address = stream
        .local_addr()
        .map_err(|_| HelperError::InvalidEndpoint)?;
    if address.as_pathname() != Some(Path::new(SOCKET)) {
        return Err(HelperError::InvalidEndpoint);
    }
    for path in ["/", "/run", "/run/isp-wg-helper-lab"] {
        let m = fs::symlink_metadata(path).map_err(|_| HelperError::InvalidEndpoint)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(HelperError::InvalidEndpoint);
        }
    }
    let m = fs::symlink_metadata(SOCKET).map_err(|_| HelperError::InvalidEndpoint)?;
    if !m.file_type().is_socket()
        || m.uid() != uid
        || m.gid() != peer.gid
        || m.mode() & 0o7777 != 0o660
        || m.nlink() != 1
    {
        return Err(HelperError::InvalidEndpoint);
    }
    check_peer(stream, peer)
}

/// No variable-length strings, arbitrary addresses/ports/interfaces, file
/// descriptors, proof flags or logging fields. Connection binding comes
/// solely from the helper. Only simulated add/remove are represented.
fn decode(bytes: &[u8; FRAME_SIZE], binding: MockBinding) -> Result<MockRequest, HelperError> {
    if bytes[0] != VERSION {
        return Err(HelperError::Protocol);
    }
    let number = |offset: usize| -> Result<i64, HelperError> {
        let n = i64::from_be_bytes(
            bytes[offset..offset + 8]
                .try_into()
                .map_err(|_| HelperError::Protocol)?,
        );
        if n <= 0 {
            return Err(HelperError::Protocol);
        }
        Ok(n)
    };
    let key: [u8; 32] = bytes[34..66]
        .try_into()
        .map_err(|_| HelperError::Protocol)?;
    if key == [0; 32] {
        return Err(HelperError::Protocol);
    }
    let ip: [u8; 4] = bytes[66..70]
        .try_into()
        .map_err(|_| HelperError::Protocol)?;
    let command = match bytes[1] {
        1 => MockCommand::Add(DesiredPeer {
            public_key: key,
            tunnel_ip: Ipv4Addr::from(ip),
        }),
        2 if ip == [0; 4] => MockCommand::Remove(key),
        _ => return Err(HelperError::Protocol),
    };
    Ok(MockRequest {
        binding,
        epoch: number(2)?,
        sequence: number(10)?,
        revision: number(18)?,
        observation_sequence: number(26)?,
        command,
    })
}

async fn read_frame(stream: &mut UnixStream) -> Result<[u8; FRAME_SIZE], HelperError> {
    let mut bytes = [0; FRAME_SIZE];
    timeout(WINDOW, stream.read_exact(&mut bytes))
        .await
        .map_err(|_| HelperError::Timeout)?
        .map_err(|_| HelperError::Disconnected)?;
    Ok(bytes)
}

async fn reply(stream: &mut UnixStream, code: u8) -> Result<(), HelperError> {
    timeout(WINDOW, stream.write_all(&[VERSION, code]))
        .await
        .map_err(|_| HelperError::Timeout)?
        .map_err(|_| HelperError::Disconnected)
}

/// Owned mock snapshot supplied by a trusted lab harness, never decoded
/// from IPC. The model checks capture window, identity and revision.
pub struct LabSnapshot {
    pub binding: MockBinding,
    pub epoch: i64,
    pub revision: i64,
    pub sequence: i64,
    pub started: Instant,
    pub captured: Instant,
    pub complete: bool,
    pub desired: Vec<DesiredPeer>,
    pub observed: Vec<ObservedPeer>,
}

impl LabSnapshot {
    fn as_model(&self) -> MockSnapshot<'_> {
        MockSnapshot {
            binding: self.binding,
            epoch: self.epoch,
            revision: self.revision,
            observation_sequence: self.sequence,
            read_started: self.started,
            captured_at: self.captured,
            complete: self.complete,
            desired: &self.desired,
            observed: &self.observed,
        }
    }
}

/// Synchronous injected lab evidence only. Implementations must be
/// bounded and nonblocking; there is no real DB or mutation interface.
/// The completion snapshot is a simulated observation, not an applied
/// state report. No request data may become independent evidence.
pub trait LabEvidenceSource {
    fn evidence(&mut self) -> Result<MockEvidence, HelperError>;
    fn snapshot(&mut self) -> Result<LabSnapshot, HelperError>;
}

// Private gate: DB evidence remains independent of the mock model and
// never supplies any MockEvidence field. The unguarded variant is used
// only by the explicitly mock-only entry point.
trait EpochGate {
    async fn check(&mut self, binding: MockBinding, epoch: i64) -> Result<(), HelperError>;
}

struct MockOnly;

impl EpochGate for MockOnly {
    async fn check(&mut self, _: MockBinding, _: i64) -> Result<(), HelperError> {
        Ok(())
    }
}

struct DatabaseGate {
    verifier: LabEpochVerifier,
    last_sequence: u64,
}

fn epoch_binding(binding: MockBinding, epoch: i64) -> Result<EpochBinding, HelperError> {
    EpochBinding::new(
        epoch,
        binding.installation,
        binding.resource,
        binding.primary,
        binding.controller,
        binding.challenge,
    )
    .map_err(|_| HelperError::Evidence)
}

impl EpochGate for DatabaseGate {
    async fn check(&mut self, binding: MockBinding, epoch: i64) -> Result<(), HelperError> {
        let expected = epoch_binding(binding, epoch)?;
        let proof = self
            .verifier
            .verify()
            .await
            .map_err(|_| HelperError::Evidence)?;
        let sequence = proof
            .consume(&expected, Instant::now())
            .map_err(|_| HelperError::Evidence)?;
        if self.last_sequence.checked_add(1) != Some(sequence) {
            return Err(HelperError::Evidence);
        }
        self.last_sequence = sequence;
        Ok(())
    }
}

trait Journal {
    fn current(&mut self) -> Result<(i64, bool), HelperError>;
    fn persist(&mut self, epoch: i64) -> Result<(), HelperError>;
}

impl Journal for LabJournal {
    fn current(&mut self) -> Result<(i64, bool), HelperError> {
        self.verify()
            .map(|record| (record.epoch(), record.recovery_required()))
            .map_err(|_| HelperError::Journal)
    }

    fn persist(&mut self, epoch: i64) -> Result<(), HelperError> {
        self.persist_epoch(epoch)
            .map_err(|_| HelperError::Journal)?;
        Ok(())
    }
}

struct Session<J> {
    journal: J,
    model: MockFencer,
    shadow: MockJournal,
    binding: MockBinding,
    epoch: i64,
}

impl<J: Journal> Session<J> {
    async fn admit(
        mut journal: J,
        binding: MockBinding,
        source: &mut impl LabEvidenceSource,
        gate: &mut impl EpochGate,
    ) -> Result<Self, HelperError> {
        let (high_water, _) = journal.current()?;
        // The unchanged model cannot import a persisted positive epoch.
        // It is a single-run shadow only; real high-water is authoritative.
        let record = MockRecord::provision(binding.installation, binding.resource)
            .map_err(|_| HelperError::Evidence)?;
        let mut model = MockFencer::new(binding, record).map_err(|_| HelperError::Evidence)?;
        let mut shadow = MockJournal::new(record);
        let first = source.evidence()?;
        if first.epoch <= high_water {
            return Err(HelperError::Journal);
        }
        gate.check(binding, first.epoch).await?;
        model
            .prepare_admission(&first, Instant::now())
            .map_err(|_| HelperError::Evidence)?;
        let epoch = first.epoch;
        journal.persist(epoch)?;
        if journal.current()? != (epoch, true) {
            return Err(HelperError::Journal);
        }
        // Re-verify after the durable write. A failed proof burns the epoch
        // and must not emit an admission acknowledgement.
        gate.check(binding, epoch).await?;
        let second = source.evidence()?;
        model
            .persist_admission(&mut shadow, &second, Instant::now(), MockPersist::Confirmed)
            .map_err(|_| HelperError::Evidence)?;
        Ok(Self {
            journal,
            model,
            shadow,
            binding,
            epoch,
        })
    }

    fn verify_disk(&mut self) -> Result<(), HelperError> {
        if self.journal.current()? != (self.epoch, true) {
            self.model.stop();
            return Err(HelperError::Journal);
        }
        Ok(())
    }

    async fn simulate(
        &mut self,
        request: &MockRequest,
        source: &mut impl LabEvidenceSource,
        gate: &mut impl EpochGate,
    ) -> Result<u8, HelperError> {
        self.verify_disk()?;
        gate.check(self.binding, self.epoch).await?;
        self.verify_disk()?;
        let proof = source.evidence()?;
        let snapshot = source.snapshot()?;
        let token = match self.model.begin_operation(
            &self.shadow,
            request,
            &proof,
            &snapshot.as_model(),
            Instant::now(),
        ) {
            Ok(token) => token,
            Err(_) if self.model.phase() == crate::fencing::FencePhase::Active => {
                return Ok(REJECT)
            }
            Err(_) => return Err(HelperError::Evidence),
        };
        // No dispatch adapter exists. The lab harness independently supplies
        // a simulated post-operation observation; no success reply alone.
        gate.check(self.binding, self.epoch).await?;
        let after = source.evidence()?;
        let observed = source.snapshot()?;
        self.verify_disk()?;
        self.model
            .finish_operation(
                &self.shadow,
                token,
                &after,
                &observed.as_model(),
                Instant::now(),
            )
            .map_err(|_| HelperError::Evidence)?;
        Ok(ACK)
    }

    async fn serve_one(
        &mut self,
        stream: &mut UnixStream,
        source: &mut impl LabEvidenceSource,
        gate: &mut impl EpochGate,
    ) -> Result<(), HelperError> {
        self.model
            .check_supervisor_deadline(Instant::now())
            .map_err(|_| HelperError::Stopped)?;
        let frame = read_frame(stream).await?;
        self.model
            .check_supervisor_deadline(Instant::now())
            .map_err(|_| HelperError::Stopped)?;
        let code = match decode(&frame, self.binding) {
            Ok(request) => self.simulate(&request, source, gate).await?,
            Err(HelperError::Protocol) => REJECT,
            Err(error) => return Err(error),
        };
        reply(stream, code).await
    }
}

/// Single-use lab helper. No listener, no arbitrary file path, no runtime
/// grant, and no capability. The supervisor must authenticate the origin
/// of the accepted descriptor and protect its pathname; pathname metadata
/// alone does not authenticate descriptor provenance. No actual operation
/// can be dispatched. The caller must retain external guards until the
/// lab helper has terminated. Cancellation closes the stream and journal;
/// this is safe only because no real work can be in flight.
pub async fn run_lab(
    stream: UnixStream,
    peer: ExpectedPeer,
    binding: MockBinding,
    source: &mut impl LabEvidenceSource,
) -> Result<(), HelperError> {
    run_with_gate(stream, peer, binding, source, &mut MockOnly).await
}

/// Optional DB-gated simulation; NOT a real resource executor. The
/// supervisor supplies the expected pending epoch and binding outside IPC.
/// Mock snapshots and host evidence remain mock-only. No grant, issuer,
/// reporting, listener or network mutation is introduced by this function.
/// Calling it against a real database requires separate lab approval.
pub async fn run_db_gated_lab(
    stream: UnixStream,
    peer: ExpectedPeer,
    binding: MockBinding,
    epoch: i64,
    source: &mut impl LabEvidenceSource,
) -> Result<(), HelperError> {
    check_endpoint(&stream, &peer)?;
    let verifier = LabEpochVerifier::connect(epoch_binding(binding, epoch)?)
        .await
        .map_err(|_| HelperError::Evidence)?;
    let mut gate = DatabaseGate {
        verifier,
        last_sequence: 0,
    };
    run_with_gate(stream, peer, binding, source, &mut gate).await
}

async fn run_with_gate(
    mut stream: UnixStream,
    peer: ExpectedPeer,
    binding: MockBinding,
    source: &mut impl LabEvidenceSource,
    gate: &mut impl EpochGate,
) -> Result<(), HelperError> {
    check_endpoint(&stream, &peer)?;
    let journal = LabJournal::open_lab(JournalIdentity {
        installation: binding.installation,
        resource: binding.resource,
    })
    .map_err(|_| HelperError::Journal)?;
    let mut session = Session::admit(journal, binding, source, gate).await?;
    check_endpoint(&stream, &peer)?;
    // Only emitted after real disk persistence and fresh model evidence.
    reply(&mut stream, ACK).await?;
    loop {
        if let Err(error) = check_endpoint(&stream, &peer) {
            session.model.stop();
            return Err(error);
        }
        if let Err(error) = session.serve_one(&mut stream, source, gate).await {
            session.model.stop();
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fencing::MockSupervisorLease;
    use std::cell::Cell;
    use std::rc::Rc;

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

    fn frame() -> [u8; FRAME_SIZE] {
        let mut bytes = [0; FRAME_SIZE];
        bytes[0] = VERSION;
        bytes[1] = 1;
        for offset in [2, 10, 18, 26] {
            bytes[offset..offset + 8].copy_from_slice(&1_i64.to_be_bytes());
        }
        bytes[34..66].fill(9);
        bytes[66..70].copy_from_slice(&[100, 96, 0, 2]);
        bytes
    }

    struct MemoryJournal {
        epoch: Rc<Cell<i64>>,
        fail: bool,
    }

    impl Journal for MemoryJournal {
        fn current(&mut self) -> Result<(i64, bool), HelperError> {
            Ok((self.epoch.get(), self.epoch.get() > 0))
        }

        fn persist(&mut self, epoch: i64) -> Result<(), HelperError> {
            if self.fail || epoch <= self.epoch.get() {
                return Err(HelperError::Journal);
            }
            self.epoch.set(epoch);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Source {
        verification: i64,
        observation: i64,
        fail_after_persist: bool,
    }

    impl LabEvidenceSource for Source {
        fn evidence(&mut self) -> Result<MockEvidence, HelperError> {
            self.verification += 1;
            if self.fail_after_persist && self.verification == 2 {
                return Err(HelperError::Evidence);
            }
            let now = Instant::now();
            Ok(MockEvidence {
                binding: binding(),
                epoch: 1,
                revision: 1,
                verification_sequence: self.verification,
                captured_at: now,
                reporting_enabled: true,
                epoch_issued: true,
                committed: true,
                primary_verified: true,
                original_locks: true,
                owned_interface: true,
                supervisor_lease: MockSupervisorLease {
                    binding: binding(),
                    epoch: 1,
                    renewed_at: now,
                    valid: true,
                },
                independently_quarantined: true,
                prior_work_drained: true,
            })
        }

        fn snapshot(&mut self) -> Result<LabSnapshot, HelperError> {
            self.observation += 1;
            let now = Instant::now();
            let peer = DesiredPeer {
                public_key: [9; 32],
                tunnel_ip: Ipv4Addr::new(100, 96, 0, 2),
            };
            let observed = if self.observation == 1 {
                Vec::new()
            } else {
                vec![ObservedPeer {
                    public_key: peer.public_key,
                    allowed_ips: vec![(peer.tunnel_ip.into(), 32)],
                }]
            };
            Ok(LabSnapshot {
                binding: binding(),
                epoch: 1,
                revision: 1,
                sequence: self.observation,
                started: now,
                captured: now,
                complete: true,
                desired: vec![peer],
                observed,
            })
        }
    }

    #[test]
    fn fixed_frame_refuses_unknown_version_command_and_bad_numbers() {
        let good = frame();
        assert!(decode(&good, binding()).is_ok());
        for offset in [0, 1, 2, 10, 18, 26] {
            let mut bad = good;
            bad[offset] = 255;
            assert!(decode(&bad, binding()).is_err());
        }
        let mut bad = good;
        bad[34..66].fill(0);
        assert!(decode(&bad, binding()).is_err());
        let mut bad = good;
        bad[1] = 2;
        assert!(decode(&bad, binding()).is_err());
        bad[66..].fill(0);
        assert!(decode(&bad, binding()).is_ok());
    }

    #[tokio::test]
    async fn admission_refuses_stale_or_failed_persistence_and_burns_uncertain_ack() {
        for (initial, fail, fail_after, expected) in [
            (1, false, false, 1),
            (0, true, false, 0),
            (0, false, true, 1),
        ] {
            let epoch = Rc::new(Cell::new(initial));
            let journal = MemoryJournal {
                epoch: epoch.clone(),
                fail,
            };
            let mut source = Source {
                fail_after_persist: fail_after,
                ..Source::default()
            };
            assert!(Session::admit(journal, binding(), &mut source, &mut MockOnly)
                .await
                .is_err());
            assert_eq!(epoch.get(), expected);
        }
    }

    #[tokio::test]
    async fn socket_pair_simulation_ack_and_replay_refusal() {
        let (mut client, mut server) = UnixStream::pair().expect("socket pair");
        let epoch = Rc::new(Cell::new(0));
        let mut source = Source::default();
        let mut session = Session::admit(
            MemoryJournal {
                epoch: epoch.clone(),
                fail: false,
            },
            binding(),
            &mut source,
            &mut MockOnly,
        )
        .await
        .expect("admit");
        assert_eq!(epoch.get(), 1);
        for expected in [ACK, REJECT] {
            client.write_all(&frame()).await.expect("request");
            session
                .serve_one(&mut server, &mut source, &mut MockOnly)
                .await
                .expect("serve");
            let mut response = [0; 2];
            client.read_exact(&mut response).await.expect("response");
            assert_eq!(response, [VERSION, expected]);
        }
    }

    struct TestGate {
        checks: usize,
        fail_at: usize,
    }

    impl EpochGate for TestGate {
        async fn check(&mut self, _: MockBinding, epoch: i64) -> Result<(), HelperError> {
            self.checks += 1;
            if epoch != 1 || self.checks == self.fail_at {
                return Err(HelperError::Evidence);
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn gate_failure_before_or_after_persistence_is_fail_closed() {
        for (fail_at, expected_epoch) in [(1, 0), (2, 1)] {
            let epoch = Rc::new(Cell::new(0));
            let journal = MemoryJournal {
                epoch: epoch.clone(),
                fail: false,
            };
            let mut gate = TestGate { checks: 0, fail_at };
            let result =
                Session::admit(journal, binding(), &mut Source::default(), &mut gate).await;
            assert!(matches!(result, Err(HelperError::Evidence)));
            assert_eq!(epoch.get(), expected_epoch);
        }
    }

    #[tokio::test]
    async fn database_gate_failure_prevents_simulated_operation_ack() {
        for fail_at in [3, 4] {
            let (mut client, mut server) = UnixStream::pair().expect("socket pair");
            let mut source = Source::default();
            let mut gate = TestGate { checks: 0, fail_at };
            let mut session = Session::admit(
                MemoryJournal {
                    epoch: Rc::new(Cell::new(0)),
                    fail: false,
                },
                binding(),
                &mut source,
                &mut gate,
            )
            .await
            .expect("admit");
            client.write_all(&frame()).await.expect("request");
            assert_eq!(
                session
                    .serve_one(&mut server, &mut source, &mut gate)
                    .await,
                Err(HelperError::Evidence)
            );
            drop(server);
            let mut response = [0; 2];
            assert_eq!(client.read(&mut response).await.expect("eof"), 0);
        }
    }

    #[tokio::test]
    async fn incomplete_frame_disconnect_is_not_a_command() {
        let (mut client, mut server) = UnixStream::pair().expect("socket pair");
        client.write_all(&frame()[..10]).await.expect("partial");
        drop(client);
        assert_eq!(
            read_frame(&mut server).await,
            Err(HelperError::Disconnected)
        );
    }

    #[tokio::test]
    async fn unnamed_socket_is_never_public_lab_endpoint() {
        let (_, server) = UnixStream::pair().expect("socket pair");
        let peer = ExpectedPeer {
            uid: 12345,
            gid: 12345,
            pid: 1,
        };
        assert!(check_endpoint(&server, &peer).is_err());
        assert_eq!(check_peer(&server, &peer), Err(HelperError::InvalidPeer));
    }
}
