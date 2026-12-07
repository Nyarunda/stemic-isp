//! Lab-only dry-run lock and ownership policy.
//! An isolated host lock adapter exists on Linux but is not wired into the run.
//! No real database, process, socket or network adapter exists.
//! This crate cannot apply a WireGuard change or open a router connection.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod host_lock;

use std::time::Duration;

use isp_domain::wireguard::{reconcile, DesiredPeer, PublicKey};

/// Installation-wide, reserved advisory lock key. A real adapter must use
/// a dedicated, pinned PostgreSQL session, never a pooled connection.
pub const GATEWAY_LOCK_KEY: i64 = 0x5354_5747_0000_0001;
pub const HOST_LOCK_NAME: &str = "isp-wg-agent.lock";
pub const CALL_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentError {
    HostBusy,
    DatabaseBusy,
    LockLost,
    Timeout,
    ObservationFailed,
    ForeignInterface,
    InvalidOwnership,
    InvalidOperation,
    Stopped,
}

/// A guard owns its original lock until dropped. Verification must not
/// reconnect, reopen or reacquire the lock. Adapter methods must finish
/// within the deadline or return Timeout and terminate any in-flight work.
pub trait Lease {
    fn verify(&mut self, deadline: Duration) -> Result<(), AgentError>;
}

/// No mutating operation exists in this interface. The real host/DB adapter
/// is a separate increment, gated by lab approval. Lock guards must release
/// their own resources on Drop, including on partial acquisition failure.
pub trait LockBackend {
    type HostLease: Lease;
    type DatabaseLease: Lease;

    fn try_host_lock(
        &mut self,
        name: &'static str,
        deadline: Duration,
    ) -> Result<Self::HostLease, AgentError>;

    fn try_database_lock(
        &mut self,
        key: i64,
        deadline: Duration,
    ) -> Result<Self::DatabaseLease, AgentError>;

    fn observe_interface(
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
pub struct Operation(OperationKind);

enum OperationKind {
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

/// A run holds both original guards. Field order releases the DB guard
/// before the host guard on Drop. No automatic reacquisition is possible.
/// A failed check permanently stops this run; only a new run can retry.
pub struct DryRun<B: LockBackend> {
    database: B::DatabaseLease,
    host: B::HostLease,
    backend: B,
    ownership: OwnershipRecord,
    stopped: bool,
}

impl<B: LockBackend> DryRun<B> {
    pub fn start(mut backend: B, ownership: OwnershipRecord) -> Result<Self, AgentError> {
        let host = backend.try_host_lock(HOST_LOCK_NAME, CALL_DEADLINE)?;
        let database = backend.try_database_lock(GATEWAY_LOCK_KEY, CALL_DEADLINE)?;
        let mut run = Self {
            database,
            host,
            backend,
            ownership,
            stopped: false,
        };
        run.check()?;
        Ok(run)
    }

    fn check(&mut self) -> Result<(), AgentError> {
        if self.stopped {
            return Err(AgentError::Stopped);
        }
        let result = (|| {
            self.host.verify(CALL_DEADLINE)?;
            self.database.verify(CALL_DEADLINE)?;
            let observed = self
                .backend
                .observe_interface(&self.ownership.name, CALL_DEADLINE)?;
            self.ownership.verify(&observed)?;
            // Observation may have consumed time or lost the DB session.
            self.host.verify(CALL_DEADLINE)?;
            self.database.verify(CALL_DEADLINE)
        })();
        if result.is_err() {
            self.stopped = true;
        }
        result
    }

    /// Returns a redacted preview only; there is no apply or command method.
    pub fn preview(&mut self, operation: &Operation) -> Result<DryRunSummary, AgentError> {
        self.check()?;
        Ok(operation.summary())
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
        fn verify(&mut self, deadline: Duration) -> Result<(), AgentError> {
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

        fn try_host_lock(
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

        fn try_database_lock(&mut self, key: i64, deadline: Duration) -> Result<Guard, AgentError> {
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

        fn observe_interface(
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

    fn start(mock: Mock) -> DryRun<Mock> {
        let Ok(run) = DryRun::start(mock, record()) else {
            panic!("mock start failed");
        };
        run
    }

    #[test]
    fn second_process_is_refused_and_drop_releases_both_guards() {
        let mock = Mock::default();
        let run = start(mock.clone());
        assert!(matches!(
            DryRun::start(mock.clone(), record()),
            Err(AgentError::HostBusy)
        ));
        assert!(mock.0.borrow().db_held);
        drop(run);
        assert!(!mock.0.borrow().host_held);
        assert!(!mock.0.borrow().db_held);
        let _next = start(mock);
    }

    #[test]
    fn partial_lock_acquisition_releases_host_guard() {
        for error in [AgentError::DatabaseBusy, AgentError::Timeout] {
            let mock = Mock::default();
            mock.0.borrow_mut().db_failure = Some(error);
            assert!(matches!(
                DryRun::start(mock.clone(), record()),
                Err(e) if e == error
            ));
            assert!(!mock.0.borrow().host_held);
            assert!(!mock.0.borrow().db_held);
            assert_eq!(mock.0.borrow().observations, 0);
            mock.0.borrow_mut().db_failure = None;
            let _retry = start(mock);
        }
    }

    #[test]
    fn ownership_refuses_every_foreign_identity_component() {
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
                DryRun::start(mock.clone(), record()),
                Err(AgentError::ForeignInterface)
            ));
            assert!(!mock.0.borrow().host_held);
            assert!(!mock.0.borrow().db_held);
        }
    }

    #[test]
    fn wrong_kind_or_key_during_run_is_foreign_and_stops_preview() {
        for change_key in [false, true] {
            let mock = Mock::default();
            let mut run = start(mock.clone());
            {
                let mut state = mock.0.borrow_mut();
                state.foreign_kind = !change_key;
                state.foreign_key = change_key;
            }
            assert_eq!(
                run.preview(&Operation::show()),
                Err(AgentError::ForeignInterface)
            );
            {
                let mut state = mock.0.borrow_mut();
                state.foreign_kind = false;
                state.foreign_key = false;
            }
            assert_eq!(run.preview(&Operation::show()), Err(AgentError::Stopped));
            assert_eq!(mock.0.borrow().observations, 2);
        }
    }

    #[test]
    fn invalid_record_is_rejected() {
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

    #[test]
    fn lost_lock_stops_permanently_without_reacquisition() {
        for lose_host in [true, false] {
            let mock = Mock::default();
            let mut run = start(mock.clone());
            {
                let mut state = mock.0.borrow_mut();
                state.host_lost = lose_host;
                state.db_lost = !lose_host;
            }
            assert_eq!(run.preview(&Operation::show()), Err(AgentError::LockLost));
            {
                let mut state = mock.0.borrow_mut();
                state.host_lost = false;
                state.db_lost = false;
            }
            assert_eq!(run.preview(&Operation::show()), Err(AgentError::Stopped));
            assert_eq!(mock.0.borrow().observations, 1);
        }
    }

    #[test]
    fn lock_lost_during_observation_blocks_preview() {
        let mock = Mock::default();
        let mut run = start(mock.clone());
        mock.0.borrow_mut().lose_db_during_observation = true;
        assert_eq!(run.preview(&Operation::show()), Err(AgentError::LockLost));
        assert_eq!(run.preview(&Operation::show()), Err(AgentError::Stopped));
    }

    #[test]
    fn timeout_or_partial_observation_failure_stops_run() {
        for error in [AgentError::Timeout, AgentError::ObservationFailed] {
            let mock = Mock::default();
            let mut run = start(mock.clone());
            assert_eq!(run.preview(&Operation::show()), Ok(DryRunSummary::Show));
            mock.0.borrow_mut().observation_failure = Some(error);
            assert_eq!(run.preview(&Operation::show()), Err(error));
            mock.0.borrow_mut().observation_failure = None;
            assert_eq!(run.preview(&Operation::show()), Err(AgentError::Stopped));
        }
    }

    #[test]
    fn preview_rechecks_identity_and_emits_only_redacted_summary() {
        let mock = Mock::default();
        let mut run = start(mock.clone());
        let Ok(add) = Operation::add(DesiredPeer {
            public_key: [2; 32],
            tunnel_ip: Ipv4Addr::new(100, 96, 0, 2),
        }) else {
            panic!("valid peer rejected");
        };
        let Ok(remove) = Operation::remove([2; 32]) else {
            panic!("valid key rejected");
        };
        assert_eq!(run.preview(&add), Ok(DryRunSummary::AddOne));
        assert_eq!(run.preview(&remove), Ok(DryRunSummary::RemoveOne));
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
        assert_eq!(run.preview(&add), Err(AgentError::ForeignInterface));
        assert_eq!(run.preview(&remove), Err(AgentError::Stopped));
    }
}
