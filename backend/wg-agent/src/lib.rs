//! Lab-only dry-run lock and ownership policy.
//! Linux lock-only adapters are available but not wired into the executable.
//! `wg_host` is a typed adapter for the owned interface (show, add one /32, remove); it is not wired into the
//! executable, which still only prints its dry-run banner. No router network adapter exists.
#![forbid(unsafe_code)]

pub mod audit;
pub mod blocking;
#[cfg(unix)]
pub mod config;
pub mod desired_rows;
pub mod fencing;
#[cfg(target_os = "linux")]
pub mod fencing_journal;
#[cfg(target_os = "linux")]
pub mod helper_ipc;
#[cfg(target_os = "linux")]
pub mod host_lock;
#[cfg(target_os = "linux")]
pub mod live_backend;
#[cfg(target_os = "linux")]
pub mod postgres_lock;
pub mod reconciliation;
#[cfg(unix)]
pub mod report;
#[cfg(target_os = "linux")]
pub mod runtime;
#[cfg(target_os = "linux")]
pub mod source;
pub mod watchdog;
#[cfg(unix)]
pub mod wg_host;

use std::time::Duration;

use isp_domain::wireguard::{reconcile, DesiredPeer, PublicKey};

/// Installation-wide, reserved advisory lock key. A real adapter must use
/// a dedicated, pinned PostgreSQL session, never a pooled connection.
pub const GATEWAY_LOCK_KEY: (i32, i32) = (0x5354_5747, 1);
pub const HOST_LOCK_NAME: &str = "isp-wg-agent.lock";
pub const CALL_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentError {
    HostBusy,
    HostInvalid,
    DatabaseUnavailable,
    DatabaseNotPrimary,
    InvalidCredentials,
    CleanupUncertain,
    InitialCheckAndCleanupFailed {
        initial: FailureCode,
        cleanup: FailureCode,
    },
    DatabaseBusy,
    LockLost,
    Timeout,
    ObservationFailed,
    ForeignInterface,
    InvalidOwnership,
    InvalidOperation,
    Stopped,
}

/// Non-recursive, redacted classification for preserving both failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureCode {
    Host,
    Database,
    Credentials,
    Cleanup,
    Timeout,
    LockLost,
    Observation,
    Ownership,
    Operation,
    Stopped,
}

impl AgentError {
    fn code(self) -> FailureCode {
        match self {
            Self::HostBusy | Self::HostInvalid => FailureCode::Host,
            Self::DatabaseUnavailable | Self::DatabaseNotPrimary | Self::DatabaseBusy => {
                FailureCode::Database
            }
            Self::InvalidCredentials => FailureCode::Credentials,
            Self::CleanupUncertain | Self::InitialCheckAndCleanupFailed { .. } => {
                FailureCode::Cleanup
            }
            Self::LockLost => FailureCode::LockLost,
            Self::Timeout => FailureCode::Timeout,
            Self::ObservationFailed => FailureCode::Observation,
            Self::ForeignInterface | Self::InvalidOwnership => FailureCode::Ownership,
            Self::InvalidOperation => FailureCode::Operation,
            Self::Stopped => FailureCode::Stopped,
        }
    }
}

/// Quarantine a guard if explicit cleanup is uncertain or cancelled.
/// This deliberately retains a bounded resource for the process lifetime.
/// A supervisor must terminate the stopped process; never retry in-process.
/// No destructor releases the guard without confirmed cleanup.
struct ShutdownGuard<H>(Option<H>);

impl<H> ShutdownGuard<H> {
    fn new(host: H) -> Self {
        Self(Some(host))
    }

    fn confirmed(mut self) {
        drop(self.0.take());
    }
}

impl<H> Drop for ShutdownGuard<H> {
    fn drop(&mut self) {
        if let Some(host) = self.0.take() {
            std::mem::forget(host);
        }
    }
}

/// Verification never reconnects or reacquires. A cancelled or failed
/// verification cannot authorize another operation.
#[allow(async_fn_in_trait)]
pub trait Lease {
    async fn verify(&mut self, deadline: Duration) -> Result<(), AgentError>;
}

/// Normal cleanup is explicit; Drop is only a fail-closed fallback.
#[allow(async_fn_in_trait)]
pub trait DatabaseLease: Lease {
    async fn release(self, deadline: Duration) -> Result<(), AgentError>;
}

/// No mutating operation exists. Implementations that spawn work must
/// retain the host guard until the connection-owning task has terminated.
#[allow(async_fn_in_trait)]
pub trait LockBackend {
    type HostLease: Lease;
    type DatabaseLease: DatabaseLease;

    async fn try_host_lock(
        &mut self,
        name: &'static str,
        deadline: Duration,
    ) -> Result<Self::HostLease, AgentError>;

    async fn try_database_lock(
        &mut self,
        key: (i32, i32),
        deadline: Duration,
    ) -> Result<Self::DatabaseLease, AgentError>;

    async fn observe_interface(
        &mut self,
        name: &str,
        deadline: Duration,
    ) -> Result<InterfaceIdentity, AgentError>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NamespaceIdentity {
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InterfaceKind {
    WireGuard,
    Other,
}

/// No Debug implementation: public key material is not audit data.
pub struct InterfaceIdentity {
    pub name: String,
    pub namespace: NamespaceIdentity,
    pub index: u32,
    pub kind: InterfaceKind,
    pub public_key: PublicKey,
}

/// Loaded only from a future protected, operator-created ownership record.
/// Observation alone must never create this record or adopt an interface.
pub struct OwnershipRecord {
    name: String,
    namespace: NamespaceIdentity,
    index: u32,
    public_key: PublicKey,
}

impl OwnershipRecord {
    pub fn new(
        name: String,
        namespace: NamespaceIdentity,
        index: u32,
        public_key: PublicKey,
    ) -> Result<Self, AgentError> {
        if !(4..=15).contains(&name.len())
            || !name.starts_with("wg-")
            || !name.as_bytes()[3].is_ascii_alphanumeric()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || namespace.inode == 0
            || index == 0
            || public_key == [0; 32]
        {
            return Err(AgentError::InvalidOwnership);
        }
        Ok(Self {
            name,
            namespace,
            index,
            public_key,
        })
    }

    fn verify(&self, observed: &InterfaceIdentity) -> Result<(), AgentError> {
        if observed.kind != InterfaceKind::WireGuard
            || observed.name != self.name
            || observed.namespace != self.namespace
            || observed.index != self.index
            || observed.public_key != self.public_key
        {
            return Err(AgentError::ForeignInterface);
        }
        Ok(())
    }
}

/// Fixed typed operations. Construction checks peer shape, not tenant
/// authorization; the future adapter must accept only trusted planner output
/// from a fresh desired snapshot. This increment only previews operations.
pub struct Operation(pub(crate) OperationKind);

pub(crate) enum OperationKind {
    Show,
    Add(DesiredPeer),
    Remove(PublicKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DryRunSummary {
    Show,
    AddOne,
    RemoveOne,
}

impl Operation {
    pub fn show() -> Self {
        Self(OperationKind::Show)
    }

    pub fn add(peer: DesiredPeer) -> Result<Self, AgentError> {
        reconcile(std::slice::from_ref(&peer), &[]).map_err(|_| AgentError::InvalidOperation)?;
        Ok(Self(OperationKind::Add(peer)))
    }

    pub fn remove(key: PublicKey) -> Result<Self, AgentError> {
        if key == [0; 32] {
            return Err(AgentError::InvalidOperation);
        }
        Ok(Self(OperationKind::Remove(key)))
    }

    fn summary(&self) -> DryRunSummary {
        match &self.0 {
            OperationKind::Show => DryRunSummary::Show,
            OperationKind::Add(peer) => {
                let _ = peer;
                DryRunSummary::AddOne
            }
            OperationKind::Remove(key) => {
                let _ = key;
                DryRunSummary::RemoveOne
            }
        }
    }
}

/// Owns both original guards. Failed or cancelled checks stop the run.
/// The real backend additionally retains a host guard inside the DB task
/// so cancellation cannot drop the last host descriptor too early.
pub struct DryRun<B: LockBackend> {
    database: B::DatabaseLease,
    host: B::HostLease,
    backend: B,
    ownership: OwnershipRecord,
    stopped: bool,
}

impl<B: LockBackend> DryRun<B> {
    pub async fn start(mut backend: B, ownership: OwnershipRecord) -> Result<Self, AgentError> {
        let host = backend.try_host_lock(HOST_LOCK_NAME, CALL_DEADLINE).await?;
        let database = backend
            .try_database_lock(GATEWAY_LOCK_KEY, CALL_DEADLINE)
            .await?;
        let mut run = Self {
            database,
            host,
            backend,
            ownership,
            stopped: false,
        };
        if let Err(error) = run.check().await {
            return match run.shutdown().await {
                Ok(()) => Err(error),
                Err(cleanup) => Err(AgentError::InitialCheckAndCleanupFailed {
                    initial: error.code(),
                    cleanup: cleanup.code(),
                }),
            };
        }
        Ok(run)
    }

    async fn check(&mut self) -> Result<(), AgentError> {
        if self.stopped {
            return Err(AgentError::Stopped);
        }
        // Also covers cancellation while any of the awaits is pending.
        self.stopped = true;
        self.host.verify(CALL_DEADLINE).await?;
        self.database.verify(CALL_DEADLINE).await?;
        let observed = self
            .backend
            .observe_interface(&self.ownership.name, CALL_DEADLINE)
            .await?;
        self.ownership.verify(&observed)?;
        self.host.verify(CALL_DEADLINE).await?;
        self.database.verify(CALL_DEADLINE).await?;
        self.stopped = false;
        Ok(())
    }

    /// Returns a redacted preview only; there is no apply or command method.
    pub async fn preview(&mut self, operation: &Operation) -> Result<DryRunSummary, AgentError> {
        self.check().await?;
        Ok(operation.summary())
    }

    /// Consuming shutdown releases the host only after confirmed DB cleanup.
    /// An error or cancellation quarantines the host until process termination.
    pub async fn shutdown(self) -> Result<(), AgentError> {
        let Self { database, host, .. } = self;
        let guard = ShutdownGuard::new(host);
        let result = database.release(CALL_DEADLINE).await;
        if result.is_ok() {
            guard.confirmed();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::net::Ipv4Addr;
    use std::rc::Rc;

    const NS: NamespaceIdentity = NamespaceIdentity {
        device: 1,
        inode: 42,
    };

    #[derive(Default)]
    struct State {
        host_held: bool,
        db_held: bool,
        host_lost: bool,
        db_lost: bool,
        db_failure: Option<AgentError>,
        cleanup_failure: bool,
        cleanup_stall: bool,
        observation_failure: Option<AgentError>,
        foreign_kind: bool,
        foreign_name: bool,
        foreign_namespace: bool,
        foreign_index: bool,
        foreign_key: bool,
        lose_db_during_observation: bool,
        observations: usize,
    }

    #[derive(Clone, Default)]
    struct Mock(Rc<RefCell<State>>);

    struct Guard {
        state: Rc<RefCell<State>>,
        host: bool,
    }

    impl Lease for Guard {
        async fn verify(&mut self, deadline: Duration) -> Result<(), AgentError> {
            assert_eq!(deadline, CALL_DEADLINE);
            let state = self.state.borrow();
            let held = if self.host {
                state.host_held && !state.host_lost
            } else {
                state.db_held && !state.db_lost
            };
            if held {
                Ok(())
            } else {
                Err(AgentError::LockLost)
            }
        }
    }

    impl DatabaseLease for Guard {
        async fn release(self, deadline: Duration) -> Result<(), AgentError> {
            assert_eq!(deadline, CALL_DEADLINE);
            let (fail, stall) = {
                let state = self.state.borrow();
                (state.cleanup_failure, state.cleanup_stall)
            };
            if stall {
                std::future::pending::<()>().await;
            }
            drop(self);
            if fail {
                Err(AgentError::CleanupUncertain)
            } else {
                Ok(())
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let mut state = self.state.borrow_mut();
            if self.host {
                state.host_held = false;
            } else {
                state.db_held = false;
            }
        }
    }

    impl LockBackend for Mock {
        type HostLease = Guard;
        type DatabaseLease = Guard;

        async fn try_host_lock(
            &mut self,
            name: &'static str,
            deadline: Duration,
        ) -> Result<Guard, AgentError> {
            assert_eq!(name, HOST_LOCK_NAME);
            assert_eq!(deadline, CALL_DEADLINE);
            let mut state = self.0.borrow_mut();
            if state.host_held {
                return Err(AgentError::HostBusy);
            }
            state.host_held = true;
            Ok(Guard {
                state: self.0.clone(),
                host: true,
            })
        }

        async fn try_database_lock(
            &mut self,
            key: (i32, i32),
            deadline: Duration,
        ) -> Result<Guard, AgentError> {
            assert_eq!(key, GATEWAY_LOCK_KEY);
            assert_eq!(deadline, CALL_DEADLINE);
            let mut state = self.0.borrow_mut();
            assert!(state.host_held);
            if let Some(error) = state.db_failure {
                return Err(error);
            }
            if state.db_held {
                return Err(AgentError::DatabaseBusy);
            }
            state.db_held = true;
            Ok(Guard {
                state: self.0.clone(),
                host: false,
            })
        }

        async fn observe_interface(
            &mut self,
            name: &str,
            deadline: Duration,
        ) -> Result<InterfaceIdentity, AgentError> {
            assert_eq!(name, "wg-stemic");
            assert_eq!(deadline, CALL_DEADLINE);
            let mut state = self.0.borrow_mut();
            state.observations += 1;
            if let Some(error) = state.observation_failure {
                return Err(error);
            }
            if state.lose_db_during_observation {
                state.db_lost = true;
            }
            Ok(InterfaceIdentity {
                name: if state.foreign_name {
                    "wg-other".into()
                } else {
                    name.into()
                },
                namespace: NamespaceIdentity {
                    device: NS.device,
                    inode: if state.foreign_namespace {
                        43
                    } else {
                        NS.inode
                    },
                },
                index: if state.foreign_index { 8 } else { 7 },
                kind: if state.foreign_kind {
                    InterfaceKind::Other
                } else {
                    InterfaceKind::WireGuard
                },
                public_key: if state.foreign_key { [2; 32] } else { [1; 32] },
            })
        }
    }

    fn record() -> OwnershipRecord {
        let Ok(record) = OwnershipRecord::new("wg-stemic".into(), NS, 7, [1; 32]) else {
            panic!("invalid fixture");
        };
        record
    }

    async fn start(mock: Mock) -> DryRun<Mock> {
        let Ok(run) = DryRun::start(mock, record()).await else {
            panic!("mock start failed");
        };
        run
    }

    #[tokio::test]
    async fn second_process_is_refused_and_shutdown_releases_both_guards() {
        let mock = Mock::default();
        let run = start(mock.clone()).await;
        assert!(matches!(
            DryRun::start(mock.clone(), record()).await,
            Err(AgentError::HostBusy)
        ));
        assert!(mock.0.borrow().db_held);
        assert_eq!(run.shutdown().await, Ok(()));
        assert!(!mock.0.borrow().host_held);
        assert!(!mock.0.borrow().db_held);
        let _next = start(mock).await;
    }

    #[tokio::test]
    async fn uncertain_shutdown_quarantines_generic_host() {
        let mock = Mock::default();
        let run = start(mock.clone()).await;
        mock.0.borrow_mut().cleanup_failure = true;
        assert_eq!(run.shutdown().await, Err(AgentError::CleanupUncertain));
        assert!(mock.0.borrow().host_held);
        assert!(matches!(
            DryRun::start(mock, record()).await,
            Err(AgentError::HostBusy)
        ));
    }

    #[tokio::test]
    async fn cancelled_shutdown_quarantines_generic_host() {
        let mock = Mock::default();
        let run = start(mock.clone()).await;
        mock.0.borrow_mut().cleanup_stall = true;
        assert!(
            tokio::time::timeout(Duration::from_millis(20), run.shutdown())
                .await
                .is_err()
        );
        assert!(mock.0.borrow().host_held);
        assert!(matches!(
            DryRun::start(mock, record()).await,
            Err(AgentError::HostBusy)
        ));
    }

    #[tokio::test]
    async fn initial_check_and_cleanup_failures_are_both_reported() {
        let mock = Mock::default();
        {
            let mut state = mock.0.borrow_mut();
            state.foreign_key = true;
            state.cleanup_failure = true;
        }
        assert!(matches!(
            DryRun::start(mock.clone(), record()).await,
            Err(AgentError::InitialCheckAndCleanupFailed {
                initial: FailureCode::Ownership,
                cleanup: FailureCode::Cleanup,
            })
        ));
        assert!(mock.0.borrow().host_held);
    }

    #[tokio::test]
    async fn partial_lock_acquisition_releases_host_guard() {
        for error in [AgentError::DatabaseBusy, AgentError::Timeout] {
            let mock = Mock::default();
            mock.0.borrow_mut().db_failure = Some(error);
            assert!(matches!(
                DryRun::start(mock.clone(), record()).await,
                Err(e) if e == error
            ));
            assert!(!mock.0.borrow().host_held);
            assert!(!mock.0.borrow().db_held);
            assert_eq!(mock.0.borrow().observations, 0);
            mock.0.borrow_mut().db_failure = None;
            let _retry = start(mock).await;
        }
    }

    #[tokio::test]
    async fn ownership_refuses_every_foreign_identity_component() {
        for mutate in [
            (|s: &mut State| s.foreign_kind = true) as fn(&mut State),
            |s| s.foreign_name = true,
            |s| s.foreign_namespace = true,
            |s| s.foreign_index = true,
            |s| s.foreign_key = true,
        ] {
            let mock = Mock::default();
            mutate(&mut mock.0.borrow_mut());
            assert!(matches!(
                DryRun::start(mock.clone(), record()).await,
                Err(AgentError::ForeignInterface)
            ));
            assert!(!mock.0.borrow().host_held);
            assert!(!mock.0.borrow().db_held);
        }
    }

    #[tokio::test]
    async fn wrong_kind_or_key_during_run_is_foreign_and_stops_preview() {
        for change_key in [false, true] {
            let mock = Mock::default();
            let mut run = start(mock.clone()).await;
            {
                let mut state = mock.0.borrow_mut();
                state.foreign_kind = !change_key;
                state.foreign_key = change_key;
            }
            assert_eq!(
                run.preview(&Operation::show()).await,
                Err(AgentError::ForeignInterface)
            );
            {
                let mut state = mock.0.borrow_mut();
                state.foreign_kind = false;
                state.foreign_key = false;
            }
            assert_eq!(
                run.preview(&Operation::show()).await,
                Err(AgentError::Stopped)
            );
            assert_eq!(mock.0.borrow().observations, 2);
        }
    }

    #[tokio::test]
    async fn invalid_record_is_rejected() {
        for (name, ns, index, key) in [
            ("eth0", NS, 7, [1; 32]),
            ("wg-../x", NS, 7, [1; 32]),
            ("wg-stemic", NS, 0, [1; 32]),
            ("wg-stemic", NS, 7, [0; 32]),
        ] {
            assert!(matches!(
                OwnershipRecord::new(name.into(), ns, index, key),
                Err(AgentError::InvalidOwnership)
            ));
        }
    }

    #[tokio::test]
    async fn lost_lock_stops_permanently_without_reacquisition() {
        for lose_host in [true, false] {
            let mock = Mock::default();
            let mut run = start(mock.clone()).await;
            {
                let mut state = mock.0.borrow_mut();
                state.host_lost = lose_host;
                state.db_lost = !lose_host;
            }
            assert_eq!(
                run.preview(&Operation::show()).await,
                Err(AgentError::LockLost)
            );
            {
                let mut state = mock.0.borrow_mut();
                state.host_lost = false;
                state.db_lost = false;
            }
            assert_eq!(
                run.preview(&Operation::show()).await,
                Err(AgentError::Stopped)
            );
            assert_eq!(mock.0.borrow().observations, 1);
        }
    }

    #[tokio::test]
    async fn lock_lost_during_observation_blocks_preview() {
        let mock = Mock::default();
        let mut run = start(mock.clone()).await;
        mock.0.borrow_mut().lose_db_during_observation = true;
        assert_eq!(
            run.preview(&Operation::show()).await,
            Err(AgentError::LockLost)
        );
        assert_eq!(
            run.preview(&Operation::show()).await,
            Err(AgentError::Stopped)
        );
    }

    #[tokio::test]
    async fn timeout_or_partial_observation_failure_stops_run() {
        for error in [AgentError::Timeout, AgentError::ObservationFailed] {
            let mock = Mock::default();
            let mut run = start(mock.clone()).await;
            assert_eq!(
                run.preview(&Operation::show()).await,
                Ok(DryRunSummary::Show)
            );
            mock.0.borrow_mut().observation_failure = Some(error);
            assert_eq!(run.preview(&Operation::show()).await, Err(error));
            mock.0.borrow_mut().observation_failure = None;
            assert_eq!(
                run.preview(&Operation::show()).await,
                Err(AgentError::Stopped)
            );
        }
    }

    #[tokio::test]
    async fn preview_rechecks_identity_and_emits_only_redacted_summary() {
        let mock = Mock::default();
        let mut run = start(mock.clone()).await;
        let Ok(add) = Operation::add(DesiredPeer {
            public_key: [2; 32],
            tunnel_ip: Ipv4Addr::new(100, 96, 0, 2),
        }) else {
            panic!("valid peer rejected");
        };
        let Ok(remove) = Operation::remove([2; 32]) else {
            panic!("valid key rejected");
        };
        assert_eq!(run.preview(&add).await, Ok(DryRunSummary::AddOne));
        assert_eq!(run.preview(&remove).await, Ok(DryRunSummary::RemoveOne));
        assert!(matches!(
            Operation::add(DesiredPeer {
                public_key: [2; 32],
                tunnel_ip: Ipv4Addr::LOCALHOST,
            }),
            Err(AgentError::InvalidOperation)
        ));
        assert!(matches!(
            Operation::remove([0; 32]),
            Err(AgentError::InvalidOperation)
        ));
        mock.0.borrow_mut().foreign_index = true;
        assert_eq!(run.preview(&add).await, Err(AgentError::ForeignInterface));
        assert_eq!(run.preview(&remove).await, Err(AgentError::Stopped));
    }
}
