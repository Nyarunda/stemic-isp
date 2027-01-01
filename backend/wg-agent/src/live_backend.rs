//! Lock backend that observes the real interface. Locks come from the existing host-file and pinned
//! database-session implementation; only the interface observation differs: instead of an identity
//! injected at construction, every check reads the interface again, so a replaced or moved interface is
//! noticed before the next operation.

use std::time::Duration;

use crate::postgres_lock::{HostLease, LabLockBackend, PostgresLease};
use crate::wg_host::WgHost;
use crate::{AgentError, InterfaceIdentity, LockBackend};

pub struct LiveLockBackend {
    locks: LabLockBackend,
    host: WgHost,
}

impl LiveLockBackend {
    pub fn new(host: WgHost) -> Result<Self, AgentError> {
        // The injected identity is never used for checks here; it only satisfies the lock backend's
        // constructor and is the same first real observation.
        let first = host.identity().map_err(|_| AgentError::ObservationFailed)?;
        Ok(Self {
            locks: LabLockBackend::new(first),
            host,
        })
    }
}

impl LockBackend for LiveLockBackend {
    type HostLease = HostLease;
    type DatabaseLease = PostgresLease;

    async fn try_host_lock(
        &mut self,
        name: &'static str,
        deadline: Duration,
    ) -> Result<HostLease, AgentError> {
        self.locks.try_host_lock(name, deadline).await
    }

    async fn try_database_lock(
        &mut self,
        key: (i32, i32),
        deadline: Duration,
    ) -> Result<PostgresLease, AgentError> {
        self.locks.try_database_lock(key, deadline).await
    }

    async fn observe_interface(
        &mut self,
        name: &str,
        deadline: Duration,
    ) -> Result<InterfaceIdentity, AgentError> {
        if deadline.is_zero() {
            return Err(AgentError::Timeout);
        }
        if name != self.host.iface() {
            return Err(AgentError::ForeignInterface);
        }
        tokio::task::block_in_place(|| self.host.identity())
            .map_err(|_| AgentError::ObservationFailed)
    }
}
