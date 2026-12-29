//! Router job domain types for Stemic ISP.
//!
//! These types model the scheduling, claim, and outcome of work that must be
//! performed against a managed router. They are deliberately free of I/O and
//! of any concrete transport (RouterOS API, REST, RADIUS, etc.).
//!
//! Design alignment:
//! - Matches the proposed `router_jobs` table in phase-3d2b10 (read leases /
//!   scheduled jobs).
//! - Extends the same model to future mutation jobs (hotspot provisioning,
//!   WireGuard peers, queue changes) while keeping mutation fencing as a
//!   separate, still-blocked concern.
//! - Desired state lives in Network/Billing; these jobs only carry the
//!   idempotent command that should be applied and the observed outcome.
//!
//! # Safety
//! No secrets, raw credentials, management addresses, or unredacted router
//! replies are stored in these types.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// Composite identity of a job. Always tenant-scoped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobId {
    pub tenant_id: Uuid,
    pub job_id: Uuid,
}

/// Composite identity of the target router.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RouterRef {
    pub tenant_id: Uuid,
    pub router_id: Uuid,
}

/// What kind of work the job represents.
///
/// Read jobs are the only ones that may be implemented today (see
/// phase-3d2b10/11). Mutation variants exist so the type system can already
/// express the future hotspot / WireGuard / queue path without forcing an
/// early activation decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    /// Scheduled or manual inventory / health observation.
    /// Fixed, read-only command set. No side effects.
    ScheduledInventoryHealth,
    /// Explicit operator-initiated read (same safety properties as above).
    ManualTestRead,

    // ---- Future mutation kinds (activation remains blocked) ----
    /// Apply a hotspot access entitlement (user, profile, session timeout).
    ProvisionHotspotAccess {
        entitlement_id: Uuid,
        /// Logical managed object identity that must be idempotent.
        managed_object_id: String,
    },
    /// Revoke a previously provisioned hotspot access.
    RevokeHotspotAccess {
        entitlement_id: Uuid,
        managed_object_id: String,
    },
    /// Create or update a WireGuard peer.
    ApplyWireGuardPeer { peer_id: Uuid },
    /// Remove a WireGuard peer.
    RemoveWireGuardPeer { peer_id: Uuid },
    /// Apply a simple queue / rate-limit change.
    ApplyQueue { queue_id: Uuid },
}

/// Lifecycle of a single job.
///
/// Transitions are enforced by the worker, not by this type. A terminal
/// state is final.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobState {
    Queued,
    /// Claimed by a worker; lease is live.
    Leased,
    /// Waiting for the next retry window.
    RetryWait,
    Completed,
    Cancelled,
    /// Unrecoverable failure or explicit terminal rejection.
    Terminal,
}

/// Stable, redacted outcome of a finished attempt.
/// Never contains raw router replies or secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobOutcome {
    Success {
        /// Optional redacted summary (e.g. "3 interfaces, 1 hotspot user").
        summary: Option<String>,
    },
    TransientFailure {
        reason: String,
        retryable: bool,
    },
    PermanentFailure {
        reason: String,
    },
    /// Claim was superseded, router was retired, or revision changed.
    Discarded,
}

/// Claim metadata that proves which worker currently owns the job.
///
/// The lease is scheduling coordination only. It is *not* network fencing
/// (see phase-3d2b10 "Future mutation fencing — BLOCKED").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobClaim {
    /// Opaque identity of this particular claim. Never reused.
    pub claim_id: Uuid,
    /// Worker process incarnation that holds the lease.
    pub worker_incarnation: Uuid,
    /// Absolute deadline after which the claim may be reclaimed.
    pub lease_deadline: OffsetDateTime,
    /// Generation number; incremented on every new claim of the same job.
    pub generation: u64,
}

/// Snapshot of the router state captured at claim time.
/// Completion must re-validate these values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimSnapshot {
    pub router_revision: i64,
    pub trust_revision: i64,
    /// Pin / fingerprint digest captured at claim (never the raw secret).
    pub pin_digest: Option<String>,
}

/// A durable router job.
///
/// This is the domain representation of the proposed `router_jobs` row.
/// Persistence, RLS, and the actual claim protocol live outside this type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterJob {
    pub id: JobId,
    pub router: RouterRef,
    pub kind: JobKind,
    pub state: JobState,

    /// When the job becomes eligible to be claimed.
    pub due_at: OffsetDateTime,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,

    /// Logical idempotency key supplied by the caller (e.g. entitlement id
    /// or a deterministic hash of the desired command).
    pub idempotency_key: String,
    /// Digest of the canonical payload. Used to detect superseded revisions.
    pub payload_digest: String,

    pub attempt_count: u32,
    /// Absolute deadline after which further retries are forbidden.
    pub retry_deadline: Option<OffsetDateTime>,

    /// Present only while the job is leased.
    pub claim: Option<JobClaim>,
    /// Snapshot taken when the current claim was acquired.
    pub claim_snapshot: Option<ClaimSnapshot>,

    /// Redacted outcome of the most recent completed attempt.
    pub last_outcome: Option<JobOutcome>,
    /// Correlation id that ties this job to the originating domain event.
    pub correlation_id: Option<Uuid>,
}

impl RouterJob {
    /// Returns true when the job is in a state that may still be claimed.
    pub fn is_claimable(&self) -> bool {
        matches!(self.state, JobState::Queued | JobState::RetryWait)
    }

    /// Returns true when the job has reached a final state.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            JobState::Completed | JobState::Cancelled | JobState::Terminal
        )
    }

    /// Whether this job is a pure observation (safe to implement today).
    pub fn is_read_only(&self) -> bool {
        matches!(
            self.kind,
            JobKind::ScheduledInventoryHealth | JobKind::ManualTestRead
        )
    }
}

/// Parameters required to enqueue a new job.
/// The caller is responsible for constructing a stable idempotency key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnqueueJob {
    pub router: RouterRef,
    pub kind: JobKind,
    pub due_at: OffsetDateTime,
    pub idempotency_key: String,
    pub payload_digest: String,
    pub correlation_id: Option<Uuid>,
}

/// Result of a successful claim operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimedJob {
    pub job: RouterJob,
    pub claim: JobClaim,
    pub snapshot: ClaimSnapshot,
}

/// Errors that can occur while working with router jobs at the domain level.
/// Transport and database errors are mapped into these by the worker.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    #[error("job is not in a claimable state")]
    NotClaimable,
    #[error("claim generation or deadline no longer matches")]
    StaleClaim,
    #[error("router revision or trust changed since claim")]
    RevisionMismatch,
    #[error("router has been retired")]
    RouterRetired,
    #[error("retry deadline has passed")]
    RetryExpired,
    #[error("job is already terminal")]
    AlreadyTerminal,
    #[error("mutation jobs are not yet activated")]
    MutationBlocked,
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn sample_job() -> RouterJob {
        RouterJob {
            id: JobId {
                tenant_id: Uuid::nil(),
                job_id: Uuid::nil(),
            },
            router: RouterRef {
                tenant_id: Uuid::nil(),
                router_id: Uuid::nil(),
            },
            kind: JobKind::ScheduledInventoryHealth,
            state: JobState::Queued,
            due_at: datetime!(2026-12-29 12:00 UTC),
            created_at: datetime!(2026-12-29 11:00 UTC),
            updated_at: datetime!(2026-12-29 11:00 UTC),
            idempotency_key: "health:router-1".into(),
            payload_digest: "sha256:abc".into(),
            attempt_count: 0,
            retry_deadline: None,
            claim: None,
            claim_snapshot: None,
            last_outcome: None,
            correlation_id: None,
        }
    }

    #[test]
    fn queued_read_job_is_claimable_and_read_only() {
        let job = sample_job();
        assert!(job.is_claimable());
        assert!(!job.is_terminal());
        assert!(job.is_read_only());
    }

    #[test]
    fn completed_job_is_terminal() {
        let mut job = sample_job();
        job.state = JobState::Completed;
        job.last_outcome = Some(JobOutcome::Success { summary: None });
        assert!(job.is_terminal());
        assert!(!job.is_claimable());
    }

    #[test]
    fn mutation_kind_is_not_read_only() {
        let mut job = sample_job();
        job.kind = JobKind::ProvisionHotspotAccess {
            entitlement_id: Uuid::nil(),
            managed_object_id: "hs-user-42".into(),
        };
        assert!(!job.is_read_only());
    }
}
