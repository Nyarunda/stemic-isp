//! Synthetic fencing evidence; this is not authentication or a real adapter.
use super::{Binding, Stamp};

pub const FENCING_LAB: u64 = 0x4645_4e43;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FenceClaims {
    pub committed: bool,
    pub primary_verified: bool,
    pub original_locks: bool,
    pub sole_resource_owner: bool,
    pub prior_work_drained: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FencingEvidence {
    binding: Binding,
    stamp: Stamp,
    source: u64,
    claims: FenceClaims,
}

impl FencingEvidence {
    pub fn from_mock(binding: Binding, stamp: Stamp, source: u64, claims: FenceClaims) -> Self {
        Self {
            binding,
            stamp,
            source,
            claims,
        }
    }

    pub(super) fn verify(self, binding: Binding, recovering: bool) -> Option<Stamp> {
        (self.source == FENCING_LAB
            && self.binding == binding
            && self.claims.committed
            && self.claims.primary_verified
            && self.claims.original_locks
            && self.claims.sole_resource_owner
            && (!recovering || self.claims.prior_work_drained))
            .then_some(self.stamp)
    }
}
