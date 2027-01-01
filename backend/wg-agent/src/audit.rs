//! Structured audit lines: event names, counts and fixed codes only. No keys, addresses, paths,
//! credentials or error text can be passed in, so none can appear.

use crate::reconciliation::{ApplyOutcome, BatchKind, ReconcileError};
use crate::AgentError;

pub fn start(live: bool) -> String {
    format!("event=start mode={}", if live { "live" } else { "dry_run" })
}

pub fn cycle(outcome: &ApplyOutcome) -> String {
    let kind = match outcome.preview.kind {
        BatchKind::Converged => "converged",
        BatchKind::Remove => "remove",
        BatchKind::Add => "add",
    };
    format!(
        "event=cycle kind={kind} operations={} applied={} verified={} revision={} observation={}",
        outcome.preview.operations,
        outcome.applied,
        outcome.verified,
        outcome.preview.revision,
        outcome.preview.observation_sequence
    )
}

pub fn stopped(error: ReconcileError) -> String {
    format!("event=stopped reason={}", reason(error))
}

pub fn reason(error: ReconcileError) -> &'static str {
    match error {
        ReconcileError::Incomplete => "incomplete_snapshot",
        ReconcileError::InvalidSnapshot => "invalid_snapshot",
        ReconcileError::StaleSnapshot => "stale_snapshot",
        ReconcileError::RevisionChanged => "revision_changed",
        ReconcileError::ObservationReused => "observation_reused",
        ReconcileError::SourceUnavailable => "source_unavailable",
        ReconcileError::Timeout => "timeout",
        ReconcileError::Lock(AgentError::LockLost) => "lock_lost",
        ReconcileError::Lock(_) => "lock_or_interface_check_failed",
        ReconcileError::Stopped => "already_stopped",
        ReconcileError::Host => "host_failed",
        ReconcileError::Verification => "verification_failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconciliation::BatchPreview;

    #[test]
    fn lines_carry_only_fixed_words_and_numbers() {
        let outcome = ApplyOutcome {
            preview: BatchPreview {
                revision: 4,
                observation_sequence: 9,
                kind: BatchKind::Remove,
                operations: 2,
            },
            applied: 2,
            verified: true,
        };
        assert_eq!(
            cycle(&outcome),
            "event=cycle kind=remove operations=2 applied=2 verified=true revision=4 observation=9"
        );
        assert_eq!(start(false), "event=start mode=dry_run");
        assert_eq!(
            stopped(ReconcileError::Verification),
            "event=stopped reason=verification_failed"
        );
        assert_eq!(
            reason(ReconcileError::Lock(AgentError::LockLost)),
            "lock_lost"
        );
    }
}
