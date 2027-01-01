//! Read-only desired-state reader: one dedicated connection for the `isp_wg_reader` login, which can run
//! only `wg_reader_desired_snapshot()` and `wg_reader_desired_revision()`. No pool and no automatic
//! reconnect: a broken connection ends the run. Rows are validated by `desired_rows`, never trusted.

use std::net::Ipv4Addr;

use sqlx::{ConnectOptions, Connection, PgConnection};

use super::credentials;
use crate::desired_rows::DesiredRow;
use crate::reconciliation::ReconcileError;
use crate::AgentError;

pub struct PgDesiredReader {
    connection: PgConnection,
}

type RawRow = (i64, i64, Option<Vec<u8>>, Option<String>);

pub(crate) async fn fetch_rows(
    connection: &mut PgConnection,
) -> Result<Vec<DesiredRow>, ReconcileError> {
    let raw = sqlx::query_as::<_, RawRow>(
        "SELECT revision, peer_count, public_key, host(tunnel_ip) \
         FROM isp.wg_reader_desired_snapshot()",
    )
    .fetch_all(connection)
    .await
    .map_err(|_| ReconcileError::SourceUnavailable)?;
    raw.into_iter()
        .map(|(revision, peer_count, public_key, ip)| {
            let tunnel_ip = match ip {
                None => None,
                Some(text) => Some(
                    text.parse::<Ipv4Addr>()
                        .map_err(|_| ReconcileError::InvalidSnapshot)?,
                ),
            };
            Ok(DesiredRow {
                revision,
                peer_count,
                public_key,
                tunnel_ip,
            })
        })
        .collect()
}

pub(crate) async fn fetch_revision(connection: &mut PgConnection) -> Result<u64, ReconcileError> {
    let revision = sqlx::query_scalar::<_, i64>("SELECT isp.wg_reader_desired_revision()")
        .fetch_one(connection)
        .await
        .map_err(|_| ReconcileError::SourceUnavailable)?;
    u64::try_from(revision)
        .ok()
        .filter(|r| *r > 0)
        .ok_or(ReconcileError::InvalidSnapshot)
}

impl PgDesiredReader {
    pub async fn connect() -> Result<Self, AgentError> {
        let options = credentials::load_reader()?;
        let mut connection = options
            .connect()
            .await
            .map_err(|_| AgentError::DatabaseUnavailable)?;
        for statement in [
            "SET statement_timeout = '4s'",
            "SET default_transaction_read_only = on",
        ] {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .map_err(|_| AgentError::DatabaseUnavailable)?;
        }
        // Desired state must come from the primary; a standby could be behind.
        let primary = sqlx::query_scalar::<_, bool>("SELECT NOT pg_is_in_recovery()")
            .fetch_one(&mut connection)
            .await
            .map_err(|_| AgentError::DatabaseUnavailable)?;
        if !primary {
            return Err(AgentError::DatabaseNotPrimary);
        }
        Ok(Self { connection })
    }

    pub async fn rows(&mut self) -> Result<Vec<DesiredRow>, ReconcileError> {
        fetch_rows(&mut self.connection).await
    }

    pub async fn revision(&mut self) -> Result<u64, ReconcileError> {
        fetch_revision(&mut self.connection).await
    }

    pub async fn close(self) {
        let _ = self.connection.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual check against a scratch database: set WG_TEST_READER_URL to a plain (non-TLS) URL for a login
    /// named isp_wg_reader, then run with `--ignored`. Not run in CI.
    #[tokio::test]
    #[ignore]
    async fn reads_the_snapshot_and_revision_as_the_reader_login() {
        let url = std::env::var("WG_TEST_READER_URL").expect("WG_TEST_READER_URL");
        let mut connection = PgConnection::connect(&url).await.expect("connect");
        let rows = fetch_rows(&mut connection).await.expect("rows");
        let revision = fetch_revision(&mut connection).await.expect("revision");
        let snapshot = crate::desired_rows::snapshot_from_rows(rows, std::time::Instant::now());
        assert!(snapshot.is_ok());
        assert!(revision > 0);
    }
}
