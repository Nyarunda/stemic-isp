//! Claim and completion protocol for router jobs.
//!
//! Pure domain functions that express the rules from phase-3d2b10.
//! Actual SQL (SKIP LOCKED, SECURITY DEFINER, RLS) lives in the migration
//! and is not implemented here.

#![forbid(unsafe_code)]

use time::OffsetDateTime;
use uuid::Uuid;

use crate::router_jobs::{
    ClaimSnapshot, ClaimedJob, JobClaim, JobError, JobOutcome, JobState, RouterJob,
};

/// Inputs required to claim a job. All values must come from a trusted
/// short transaction that has already locked the row and verified tenant
/// scope, router revision, and non-retired status.
#[derive(Clone, Debug)]
pub struct ClaimRequest {
    pub job: RouterJob,
    pub now: OffsetDateTime,
    pub worker_incarnation: Uuid,
    pub lease_duration: time::Duration,
    pub snapshot: ClaimSnapshot,
}

/// Attempt to claim a job. Returns the claimed job or a domain error.
pub fn claim_job(req: ClaimRequest) -> Result<ClaimedJob, JobError> {
    if !req.job.is_claimable() {
        return Err(JobError::NotClaimable);
    }
    if req.job.is_terminal() {
        return Err(JobError::AlreadyTerminal);
    }
    if let Some(deadline) = req.job.retry_deadline {
        if req.now > deadline {
            return Err(JobError::RetryExpired);
        }
    }
    // Mutation kinds remain blocked until fencing is independently verified.
    if !req.job.is_read_only() {
        return Err(JobError::MutationBlocked);
    }

    let claim = JobClaim {
        claim_id: Uuid::new_v4(),
        worker_incarnation: req.worker_incarnation,
        lease_deadline: req.now + req.lease_duration,
        generation: req
            .job
            .claim
            .as_ref()
            .map(|c| c.generation.saturating_add(1))
            .unwrap_or(1),
    };

    let mut job = req.job;
    job.state = JobState::Leased;
    job.claim = Some(claim.clone());
    job.claim_snapshot = Some(req.snapshot.clone());
    job.updated_at = req.now;

    Ok(ClaimedJob {
        job,
        claim,
        snapshot: req.snapshot,
    })
}

/// Inputs required to complete a previously claimed job.
/// The caller must re-validate that the claim generation, deadline,
/// router revision, and trust revision still match.
#[derive(Clone, Debug)]
pub struct CompleteRequest {
    pub job: RouterJob,
    pub now: OffsetDateTime,
    pub expected_claim_id: Uuid,
    pub expected_generation: u64,
    pub outcome: JobOutcome,
}

/// Record the outcome of a claimed job and move it to a terminal or
/// retry-wait state.
pub fn complete_job(req: CompleteRequest) -> Result<RouterJob, JobError> {
    let Some(claim) = &req.job.claim else {
        return Err(JobError::StaleClaim);
    };
    if claim.claim_id != req.expected_claim_id || claim.generation != req.expected_generation {
        return Err(JobError::StaleClaim);
    }
    if req.now > claim.lease_deadline {
        return Err(JobError::StaleClaim);
    }
    if req.job.state != JobState::Leased {
        return Err(JobError::NotClaimable);
    }

    let mut job = req.job;
    job.claim = None;
    job.claim_snapshot = None;
    job.attempt_count = job.attempt_count.saturating_add(1);
    job.last_outcome = Some(req.outcome.clone());
    job.updated_at = req.now;

    match req.outcome {
        JobOutcome::Success { .. } => {
            job.state = JobState::Completed;
        }
        JobOutcome::Discarded => {
            job.state = JobState::Cancelled;
        }
        JobOutcome::PermanentFailure { .. } => {
            job.state = JobState::Terminal;
        }
        JobOutcome::TransientFailure { retryable, .. } => {
            if retryable {
                job.state = JobState::RetryWait;
            } else {
                job.state = JobState::Terminal;
            }
        }
    }

    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router_jobs::{JobId, JobKind, RouterRef};
    use time::macros::datetime;

    fn queued_read_job() -> RouterJob {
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
            idempotency_key: "health".into(),
            payload_digest: "d".into(),
            attempt_count: 0,
            retry_deadline: None,
            claim: None,
            claim_snapshot: None,
            last_outcome: None,
            correlation_id: None,
        }
    }

    #[test]
    fn claim_then_complete_success() {
        let now = datetime!(2026-12-29 12:00 UTC);
        let claimed = claim_job(ClaimRequest {
            job: queued_read_job(),
            now,
            worker_incarnation: Uuid::nil(),
            lease_duration: time::Duration::seconds(45),
            snapshot: ClaimSnapshot {
                router_revision: 1,
                trust_revision: 1,
                pin_digest: None,
            },
        })
        .unwrap();

        assert_eq!(claimed.job.state, JobState::Leased);
        assert!(claimed.job.claim.is_some());

        let finished = complete_job(CompleteRequest {
            job: claimed.job.clone(),
            now,
            expected_claim_id: claimed.claim.claim_id,
            expected_generation: claimed.claim.generation,
            outcome: JobOutcome::Success { summary: None },
        })
        .unwrap();

        assert_eq!(finished.state, JobState::Completed);
        assert!(finished.claim.is_none());
        assert_eq!(finished.attempt_count, 1);
    }

    #[test]
    fn mutation_claim_is_blocked() {
        let mut job = queued_read_job();
        job.kind = JobKind::ProvisionHotspotAccess {
            entitlement_id: Uuid::nil(),
            managed_object_id: "x".into(),
        };
        let err = claim_job(ClaimRequest {
            job,
            now: datetime!(2026-12-29 12:00 UTC),
            worker_incarnation: Uuid::nil(),
            lease_duration: time::Duration::seconds(45),
            snapshot: ClaimSnapshot {
                router_revision: 1,
                trust_revision: 1,
                pin_digest: None,
            },
        })
        .unwrap_err();
        assert_eq!(err, JobError::MutationBlocked);
    }
}
