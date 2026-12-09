//! Synthetic independent firewall evidence, deliberately a different format.
use super::{Binding, Stamp};

pub const FIREWALL_LAB: u64 = 0x4649_5245;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirewallClaims {
    pub closed_readback: bool,
    pub traffic_denied: bool,
    pub all_paths_covered: bool,
    pub independent_enforcer: bool,
    pub native_gate_expiry: bool,
    pub management_preserved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirewallEvidence {
    source: u64,
    claims: FirewallClaims,
    stamp: Stamp,
    binding: Binding,
}

impl FirewallEvidence {
    pub fn from_mock(source: u64, claims: FirewallClaims, stamp: Stamp, binding: Binding) -> Self {
        Self {
            source,
            claims,
            stamp,
            binding,
        }
    }

    pub(super) fn verify(self, binding: Binding) -> Option<Stamp> {
        (self.source == FIREWALL_LAB
            && self.binding == binding
            && self.claims.closed_readback
            && self.claims.traffic_denied
            && self.claims.all_paths_covered
            && self.claims.independent_enforcer
            && self.claims.native_gate_expiry
            && self.claims.management_preserved)
            .then_some(self.stamp)
    }
}
