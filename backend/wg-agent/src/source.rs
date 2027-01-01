//! The real snapshot source: desired state from the read-only database reader, observed state from the
//! owned interface. Each call reads fresh; nothing is cached, and the observation sequence only rises.

use std::time::{Duration, Instant};

use tokio::time::timeout;

use crate::desired_rows::snapshot_from_rows;
use crate::postgres_lock::PgDesiredReader;
use crate::reconciliation::{DesiredSnapshot, ObservedSnapshot, ReconcileError, SnapshotSource};
use crate::wg_host::WgHost;

pub struct AgentSource {
    reader: PgDesiredReader,
    host: WgHost,
    sequence: u64,
    deadline: Duration,
}

impl AgentSource {
    pub fn new(reader: PgDesiredReader, host: WgHost, deadline: Duration) -> Self {
        Self {
            reader,
            host,
            sequence: 0,
            deadline,
        }
    }
}

impl SnapshotSource for AgentSource {
    async fn desired(&mut self) -> Result<DesiredSnapshot, ReconcileError> {
        let rows = timeout(self.deadline, self.reader.rows())
            .await
            .map_err(|_| ReconcileError::Timeout)??;
        snapshot_from_rows(rows, Instant::now())
    }

    async fn observed(&mut self) -> Result<ObservedSnapshot, ReconcileError> {
        let peers = tokio::task::block_in_place(|| self.host.observe())
            .map_err(|_| ReconcileError::SourceUnavailable)?;
        self.sequence += 1;
        ObservedSnapshot::new(self.sequence, peers, true, Instant::now())
    }

    async fn current_revision(&mut self) -> Result<u64, ReconcileError> {
        timeout(self.deadline, self.reader.revision())
            .await
            .map_err(|_| ReconcileError::Timeout)?
    }
}
