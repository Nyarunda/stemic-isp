//! Mock-only worker outline for router jobs.
//!
//! This is a design sketch, not a runnable binary. It shows the control
//! flow that a future worker must follow. No live router, no credentials,
//! and no mutation path are activated.

#![forbid(unsafe_code)]

use time::OffsetDateTime;

/// High-level steps a mock worker performs for a single claimed job.
///
/// Phase A (short DB transaction)
/// 1. Re-validate tenant, router non-retired, revision, and pin.
/// 2. Claim the job (see job_protocol::claim_job).
/// 3. Decrypt credentials only if a loopback mock target is configured.
/// 4. Commit and release the DB connection.
///
/// Phase B (no DB, no locks)
/// 5. Run the bounded mock transport (existing 5 s operation / 30 s budget).
/// 6. Capture a redacted outcome only.
///
/// Phase C (short DB transaction)
/// 7. Re-validate claim generation, deadline, router revision, and pin.
/// 8. Complete the job (see job_protocol::complete_job).
/// 9. For a successful read, update last-good observation atomically.
/// 10. Commit.
///
/// If any re-validation fails, the outcome is discarded (not published).
pub fn mock_worker_steps() -> &'static str {
    "Phase A: claim in short tx → Phase B: mock transport → Phase C: complete in short tx"
}

/// Scheduling rules the worker must honour (from phase-3d2b10/11).
pub struct WorkerConstraints {
    /// Maximum concurrent slots per installation (shared with manual reads).
    pub max_slots: u8,
    /// Maximum pending distinct device reads per tenant.
    pub max_pending_per_tenant: u32,
    /// Lease duration used for the database claim.
    pub lease_seconds: u16,
    /// Monotonic transport budget.
    pub transport_budget_seconds: u16,
}

impl Default for WorkerConstraints {
    fn default() -> Self {
        Self {
            max_slots: 8,
            max_pending_per_tenant: 100,
            lease_seconds: 45,
            transport_budget_seconds: 30,
        }
    }
}

/// Back-off parameters for transient failures (proposed).
pub struct RetryPolicy {
    pub min_seconds: u16,
    pub max_seconds: u16,
    pub max_attempts: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            min_seconds: 2,
            max_seconds: 300,
            max_attempts: 5,
        }
    }
}

/// Pure helper: next due time after a transient failure.
pub fn next_due_after_failure(
    now: OffsetDateTime,
    attempt: u32,
    policy: &RetryPolicy,
) -> OffsetDateTime {
    let exp = attempt.min(8);
    let secs = policy
        .min_seconds
        .saturating_mul(1u16 << exp)
        .min(policy.max_seconds);
    now + time::Duration::seconds(i64::from(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn backoff_is_bounded() {
        let now = datetime!(2026-12-29 12:00 UTC);
        let policy = RetryPolicy::default();
        let next = next_due_after_failure(now, 10, &policy);
        let delta = next - now;
        assert!(delta.whole_seconds() <= i64::from(policy.max_seconds));
        assert!(delta.whole_seconds() >= i64::from(policy.min_seconds));
    }
}
