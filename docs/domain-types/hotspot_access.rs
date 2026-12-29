//! Hotspot access domain types for Stemic ISP.
//!
//! Models the desired-state path from a paid order or redeemed voucher
//! (hotspot_pass) to an access intent that can later drive a RouterJob.
//!
//! Design alignment: phase-3d2b12 (automated hotspot access provisioning).
//! Activation remains BLOCKED; these types express the domain model only.
//! No raw MACs, voucher codes, credentials, or router replies are stored.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// Source of a hotspot pass. Exactly one is present.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PassSource {
    Order { order_id: Uuid },
    Voucher { voucher_id: Uuid },
}

/// Immutable hotspot pass (financial entitlement).
/// Created only after a committed paid order or successful single-use voucher redemption.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotspotPass {
    pub tenant_id: Uuid,
    pub pass_id: Uuid,
    pub source: PassSource,
    /// Database-generated immutable timestamp of the transaction that issued the pass.
    pub created_at: OffsetDateTime,
    /// Snapshot of the purchased duration in seconds.
    pub duration_seconds: u32,
    /// Device limit snapshotted at creation (proposed default: 1).
    pub device_limit: u8,
}

/// Activation / network state of an access intent.
/// Terminal entitlement state is distinct from network state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessState {
    AwaitingActivation,
    Blocked,
    Eligible,
    Provisioning,
    Active,
    Expiring,
    Expired,
    Revoked,
    /// Ambiguous result; must not grant traffic.
    Uncertain,
}

/// Desired access intent derived from a hotspot pass.
/// Idempotency key is (tenant_id, pass_id).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotspotAccessIntent {
    pub tenant_id: Uuid,
    pub intent_id: Uuid,
    pub pass_id: Uuid,
    pub source: PassSource,
    /// Router and binding revision captured when the intent was created.
    pub router_id: Uuid,
    pub binding_revision: i64,
    /// Logical managed object identity used on the router (idempotent).
    pub managed_object_id: String,
    pub duration_seconds: u32,
    pub device_limit: u8,
    /// Absolute UTC deadline for first activation (created_at + 24 h).
    pub redeem_by: OffsetDateTime,
    pub state: AccessState,
    /// Set exactly once on first independently confirmed activation.
    pub activated_at: Option<OffsetDateTime>,
    /// Immutable end = activated_at + duration_seconds.
    pub ends_at: Option<OffsetDateTime>,
}

/// Pseudonymous device binding for a pass.
/// Raw MAC is never persisted; only a keyed HMAC and version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceBinding {
    pub tenant_id: Uuid,
    pub pass_id: Uuid,
    /// HMAC of the canonical MAC under a server-held key.
    pub device_key: String,
    pub key_version: u16,
    /// Retention deadline (proposed max 30 days after terminal state).
    pub retain_until: OffsetDateTime,
}

/// Parameters to create an access intent from a committed pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateAccessIntent {
    pub tenant_id: Uuid,
    pub pass: HotspotPass,
    pub router_id: Uuid,
    pub binding_revision: i64,
    pub managed_object_id: String,
    pub now: OffsetDateTime,
}

impl HotspotAccessIntent {
    /// Build a new intent from a pass. Does not activate anything.
    pub fn from_pass(input: CreateAccessIntent) -> Self {
        let redeem_by = input.pass.created_at + time::Duration::hours(24);
        Self {
            tenant_id: input.tenant_id,
            intent_id: Uuid::new_v4(),
            pass_id: input.pass.pass_id,
            source: input.pass.source,
            router_id: input.router_id,
            binding_revision: input.binding_revision,
            managed_object_id: input.managed_object_id,
            duration_seconds: input.pass.duration_seconds,
            device_limit: input.pass.device_limit,
            redeem_by,
            state: AccessState::AwaitingActivation,
            activated_at: None,
            ends_at: None,
        }
    }

    /// True when first activation is still allowed.
    pub fn is_activatable(&self, now: OffsetDateTime) -> bool {
        matches!(
            self.state,
            AccessState::AwaitingActivation | AccessState::Eligible
        ) && now < self.redeem_by
    }

    /// True when the entitlement has a confirmed absolute end time.
    pub fn has_confirmed_end(&self) -> bool {
        self.activated_at.is_some() && self.ends_at.is_some()
    }
}

/// Errors specific to the hotspot access domain.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error("activation window has closed")]
    RedeemByPassed,
    #[error("intent is not in an activatable state")]
    NotActivatable,
    #[error("device limit already reached")]
    DeviceLimitReached,
    #[error("activation remains blocked pending fencing and owner approval")]
    ActivationBlocked,
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn sample_pass() -> HotspotPass {
        HotspotPass {
            tenant_id: Uuid::nil(),
            pass_id: Uuid::nil(),
            source: PassSource::Order {
                order_id: Uuid::nil(),
            },
            created_at: datetime!(2026-12-29 10:00 UTC),
            duration_seconds: 3600,
            device_limit: 1,
        }
    }

    #[test]
    fn intent_sets_redeem_by_to_24_hours() {
        let pass = sample_pass();
        let intent = HotspotAccessIntent::from_pass(CreateAccessIntent {
            tenant_id: pass.tenant_id,
            pass: pass.clone(),
            router_id: Uuid::nil(),
            binding_revision: 1,
            managed_object_id: "hs-42".into(),
            now: datetime!(2026-12-29 10:30 UTC),
        });
        assert_eq!(intent.redeem_by, datetime!(2026-12-30 10:00 UTC));
        assert_eq!(intent.state, AccessState::AwaitingActivation);
        assert!(intent.is_activatable(datetime!(2026-12-29 12:00 UTC)));
        assert!(!intent.is_activatable(datetime!(2026-12-30 10:01 UTC)));
    }
}
