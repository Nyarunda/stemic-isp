//! Independent, lab-only SQLx client for the ungranted 0019 verifier.
//! No connection pool, reconnect, epoch issuance, report, or mutation.
//! Not wired into the executable or mock helper. A database proof alone
//! is not host ownership, supervisor, journal or firewall authority.

use std::time::Instant;

use sqlx::{ConnectOptions, PgConnection};
use tokio::time::timeout;

use super::credentials;
use crate::{AgentError, CALL_DEADLINE};

// This login is execute-only in the proposed grant plan. The transaction
// itself must be read-write READ COMMITTED, as required by 0019.
const FACTS: &str = r#"
SELECT pg_backend_pid(),
       pg_postmaster_start_time()::text,
       (SELECT backend_start::text FROM pg_catalog.pg_stat_activity
         WHERE pid=pg_backend_pid()),
       session_user='isp_wg_verifier' AND current_user=session_user
           AND NOT pg_is_in_recovery()
           AND current_setting('transaction_read_only')='off'
           AND current_setting('transaction_isolation')='read committed'
"#;

const VERIFY: &str = r#"
SELECT pg_backend_pid(),
       pg_postmaster_start_time()::text,
       (SELECT backend_start::text FROM pg_catalog.pg_stat_activity
         WHERE pid=pg_backend_pid()),
       CASE WHEN session_user='isp_wg_verifier' AND current_user=session_user
                 AND NOT pg_is_in_recovery()
                 AND current_setting('transaction_read_only')='off'
                 AND current_setting('transaction_isolation')='read committed'
            THEN isp.wireguard_verify_bound_epoch(
                 $1, $2::text::uuid, $3::text::uuid, $4::text::uuid,
                 $5::text::uuid, $6::text::uuid)
            ELSE false END
"#;

type Facts = (i32, String, Option<String>, bool);

/// Exact grant identity from independently trusted configuration and the
/// pending DB-issued epoch. Never create this from untrusted operation IPC.
/// No Debug implementation: the challenge is not audit data.
#[derive(PartialEq, Eq)]
pub struct EpochBinding {
    epoch: i64,
    installation: u128,
    resource: u128,
    primary: u128,
    controller: u128,
    challenge: u128,
}

impl EpochBinding {
    pub fn new(
        epoch: i64,
        installation: u128,
        resource: u128,
        primary: u128,
        controller: u128,
        challenge: u128,
    ) -> Result<Self, AgentError> {
        if epoch <= 0
            || [installation, resource, primary, controller, challenge].contains(&0)
        {
            return Err(AgentError::InvalidOwnership);
        }
        Ok(Self {
            epoch,
            installation,
            resource,
            primary,
            controller,
            challenge,
        })
    }
}

// PostgreSQL accepts 32 hexadecimal UUID digits without hyphens.
// Bind strings as text with explicit UUID casts, never interpolate SQL.
fn uuid_text(id: u128) -> String {
    format!("{id:032x}")
}

#[derive(PartialEq, Eq)]
struct SessionIdentity {
    pid: i32,
    postmaster: String,
    backend: String,
}

impl SessionIdentity {
    fn checked(facts: Facts) -> Result<Self, AgentError> {
        let (pid, postmaster, backend, accepted) = facts;
        if !accepted || pid <= 0 || postmaster.is_empty() {
            return Err(AgentError::LockLost);
        }
        let backend = backend
            .filter(|value| !value.is_empty())
            .ok_or(AgentError::LockLost)?;
        Ok(Self {
            pid,
            postmaster,
            backend,
        })
    }

    fn verify(&self, facts: Facts) -> Result<(), AgentError> {
        if Self::checked(facts)? != *self {
            return Err(AgentError::LockLost);
        }
        Ok(())
    }
}

/// Single-use, non-cloneable DB-only proof. A subsequent check must obtain
/// new evidence. The timestamp covers the complete query, not merely its
/// result. This token is not an admission grant or an operation permit.
pub struct VerifiedEpoch {
    binding: EpochBinding,
    started: Instant,
    captured: Instant,
    sequence: u64,
}

impl VerifiedEpoch {
    pub fn consume(self, expected: &EpochBinding, now: Instant) -> Result<u64, AgentError> {
        if self.binding != *expected
            || self.captured < self.started
            || now
                .checked_duration_since(self.captured)
                .is_none()
            || !now
                .checked_duration_since(self.started)
                .is_some_and(|age| age < CALL_DEADLINE)
        {
            return Err(AgentError::LockLost);
        }
        Ok(self.sequence)
    }
}

fn remaining(started: Instant) -> Result<std::time::Duration, AgentError> {
    CALL_DEADLINE
        .checked_sub(started.elapsed())
        .filter(|value| !value.is_zero())
        .ok_or(AgentError::Timeout)
}

/// Owns a single original SQLx connection and immutable binding. On any
/// error, timeout, cancellation or failed authority check, the connection
/// is dropped and this verifier can never be resumed. No reconnect method.
pub struct LabEpochVerifier {
    connection: Option<PgConnection>,
    identity: SessionIdentity,
    binding: EpochBinding,
    sequence: u64,
}

impl LabEpochVerifier {
    /// Explicit lab constructor. The protected credential reader enforces
    /// the separate verifier login and VerifyFull TLS; no arbitrary URL
    /// or supplied PgConnectOptions. No caller invokes this from main.
    pub async fn connect(binding: EpochBinding) -> Result<Self, AgentError> {
        let started = Instant::now();
        let options = credentials::load_verifier()?;
        let (connection, identity) = timeout(remaining(started)?, async {
            let mut connection = options
                .connect()
                .await
                .map_err(|_| AgentError::DatabaseUnavailable)?;
            for statement in [
                "SET statement_timeout = '4s'",
                "SET lock_timeout = '3s'",
                "SET default_transaction_isolation = 'read committed'",
            ] {
                sqlx::query(statement)
                    .execute(&mut connection)
                    .await
                    .map_err(|_| AgentError::DatabaseUnavailable)?;
            }
            let facts = sqlx::query_as::<_, Facts>(FACTS)
                .fetch_one(&mut connection)
                .await
                .map_err(|_| AgentError::DatabaseUnavailable)?;
            let identity = SessionIdentity::checked(facts)?;
            Ok::<_, AgentError>((connection, identity))
        })
        .await
        .map_err(|_| AgentError::Timeout)??;
        remaining(started)?;
        Ok(Self {
            connection: Some(connection),
            identity,
            binding,
            sequence: 0,
        })
    }

    /// Move the original connection out before the first await; dropping
    /// the future on cancellation leaves the handle stopped and closes
    /// the connection. Restore it only after all checks succeed.
    pub async fn verify(&mut self) -> Result<VerifiedEpoch, AgentError> {
        let mut connection = self.connection.take().ok_or(AgentError::Stopped)?;
        let started = Instant::now();
        let next = self.sequence.checked_add(1).ok_or(AgentError::Stopped)?;
        let facts = timeout(
            remaining(started)?,
            sqlx::query_as::<_, Facts>(VERIFY)
                .bind(self.binding.epoch)
                .bind(uuid_text(self.binding.installation))
                .bind(uuid_text(self.binding.resource))
                .bind(uuid_text(self.binding.primary))
                .bind(uuid_text(self.binding.controller))
                .bind(uuid_text(self.binding.challenge))
                .fetch_one(&mut connection),
        )
        .await
        .map_err(|_| AgentError::Timeout)?
        .map_err(|_| AgentError::LockLost)?;
        self.identity.verify(facts)?;
        remaining(started)?;
        let captured = Instant::now();
        self.sequence = next;
        self.connection = Some(connection);
        Ok(VerifiedEpoch {
            binding: EpochBinding {
                epoch: self.binding.epoch,
                installation: self.binding.installation,
                resource: self.binding.resource,
                primary: self.binding.primary,
                controller: self.binding.controller,
                challenge: self.binding.challenge,
            },
            started,
            captured,
            sequence: next,
        })
    }

    pub fn stopped(&self) -> bool {
        self.connection.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn binding() -> EpochBinding {
        EpochBinding::new(1, 2, 3, 4, 5, 6).expect("binding")
    }

    fn facts(pid: i32, primary: &str, backend: &str, accepted: bool) -> Facts {
        (pid, primary.to_owned(), Some(backend.to_owned()), accepted)
    }

    #[test]
    fn grant_fields_are_nonzero_and_uuid_encoding_is_fixed() {
        assert!(EpochBinding::new(0, 2, 3, 4, 5, 6).is_err());
        assert!(EpochBinding::new(1, 2, 3, 0, 5, 6).is_err());
        assert!(EpochBinding::new(1, 2, 3, 4, 5, 0).is_err());
        assert_eq!(uuid_text(1), "00000000000000000000000000000001");
    }

    #[test]
    fn changed_session_primary_backend_or_false_wrapper_fails_closed() {
        let identity = SessionIdentity::checked(facts(1, "primary", "backend", true))
            .expect("identity");
        assert_eq!(identity.verify(facts(1, "primary", "backend", true)), Ok(()));
        for changed in [
            facts(2, "primary", "backend", true),
            facts(1, "other", "backend", true),
            facts(1, "primary", "other", true),
            facts(1, "primary", "backend", false),
            (1, "primary".to_owned(), None, true),
        ] {
            assert_eq!(identity.verify(changed), Err(AgentError::LockLost));
        }
    }

    #[test]
    fn proof_is_bound_to_exact_grant_and_complete_query_window() {
        let now = Instant::now();
        let proof = |started, captured| VerifiedEpoch {
            binding: binding(),
            started,
            captured,
            sequence: 1,
        };
        assert_eq!(proof(now, now).consume(&binding(), now), Ok(1));
        let wrong = EpochBinding::new(2, 2, 3, 4, 5, 6).expect("other epoch");
        assert!(proof(now, now).consume(&wrong, now).is_err());
        assert!(proof(now, now + Duration::from_secs(1))
            .consume(&binding(), now)
            .is_err());
        assert!(proof(now, now - Duration::from_secs(1))
            .consume(&binding(), now)
            .is_err());
        assert!(proof(now - CALL_DEADLINE, now)
            .consume(&binding(), now)
            .is_err());
    }

    #[tokio::test]
    async fn stopped_verifier_never_reopens_connection() {
        let mut verifier = LabEpochVerifier {
            connection: None,
            identity: SessionIdentity::checked(facts(1, "primary", "backend", true))
                .expect("identity"),
            binding: binding(),
            sequence: 1,
        };
        assert!(verifier.stopped());
        for _ in 0..2 {
            assert!(matches!(verifier.verify().await, Err(AgentError::Stopped)));
        }
    }
}
