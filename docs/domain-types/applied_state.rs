//! Applied state observed on a router after a job completes.
//!
//! This is the read-back of what the device actually contains.
//! It is compared against DesiredAccess to detect drift.
//! No raw router replies are stored.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// Kind of managed object whose applied state we record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppliedKind {
    HotspotUser,
    WireGuardPeer,
    Queue,
    Observation,
}

/// Last confirmed state of a managed object on a router.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedState {
    pub tenant_id: Uuid,
    pub router_id: Uuid,
    pub kind: AppliedKind,
    /// Logical identity that matches the managed_object_id used in the job.
    pub managed_object_id: String,
    /// Revision of the router at the time the observation was made.
    pub router_revision: i64,
    /// Redacted summary of the observed configuration.
    pub observed_summary: Option<String>,
    /// Absolute time the observation was recorded.
    pub observed_at: OffsetDateTime,
    /// Optional absolute deadline that was confirmed on the device
    /// (e.g. session timeout end).
    pub confirmed_deadline: Option<OffsetDateTime>,
    /// True when the observation is considered complete and fresh.
    pub is_complete: bool,
}

impl AppliedState {
    /// Drift exists when the confirmed deadline has already passed
    /// or the observation is incomplete.
    pub fn has_drift(&self, now: OffsetDateTime) -> bool {
        if !self.is_complete {
            return true;
        }
        if let Some(deadline) = self.confirmed_deadline {
            if now > deadline {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn incomplete_observation_is_drift() {
        let state = AppliedState {
            tenant_id: Uuid::nil(),
            router_id: Uuid::nil(),
            kind: AppliedKind::Observation,
            managed_object_id: "health".into(),
            router_revision: 1,
            observed_summary: None,
            observed_at: datetime!(2026-12-29 12:00 UTC),
            confirmed_deadline: None,
            is_complete: false,
        };
        assert!(state.has_drift(datetime!(2026-12-29 12:01 UTC)));
    }
}
