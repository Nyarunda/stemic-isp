//! Pure, bounded reconciliation policy for a dedicated WireGuard interface.
//! No shell, private keys, database, or networking dependencies.
//!
//! Every invocation needs a complete, fresh, trusted desired/observed
//! snapshot. Remove unauthorized or drifted peers first. The caller MUST
//! observe again after applying a batch; never add using a stale plan.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

pub type PublicKey = [u8; 32];
pub const MAX_PEERS: usize = 65_533;
pub const MAX_BATCH: usize = 128;
pub const MAX_ALLOWED_IPS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesiredPeer {
    pub public_key: PublicKey,
    pub tunnel_ip: Ipv4Addr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedPeer {
    pub public_key: PublicKey,
    /// Host-reported allowed addresses, including unexpected IPv6 or CIDRs.
    pub allowed_ips: Vec<(IpAddr, u8)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    Converged,
    /// Remove these peers and obtain a new snapshot before adding anything.
    Remove(Vec<PublicKey>),
    /// Add at most MAX_BATCH peers, each with exactly its authorized /32.
    Add(Vec<DesiredPeer>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    TooManyPeers,
    InvalidDesiredKey,
    InvalidDesiredAddress,
    DuplicateDesiredKey,
    DuplicateDesiredAddress,
    InvalidObservedKey,
    DuplicateObservedKey,
    DuplicateObservedAddress,
    InvalidObservedPrefix,
    TooManyAllowedIps,
}

fn valid_address(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && b == 96 && !matches!(u32::from(ip), 0x6460_0000 | 0x6460_0001 | 0x6460_ffff)
}

/// Compute one deterministic, bounded batch of operations. Exclusively
/// managed interfaces only: unknown observed peers are unauthorized.
/// A malformed or incomplete snapshot must never be supplied as empty.
pub fn reconcile(desired: &[DesiredPeer], observed: &[ObservedPeer]) -> Result<Plan, PlanError> {
    if desired.len() > MAX_PEERS || observed.len() > MAX_PEERS {
        return Err(PlanError::TooManyPeers);
    }
    let mut by_key = BTreeMap::new();
    let mut addresses = BTreeSet::new();
    for peer in desired {
        if peer.public_key == [0; 32] {
            return Err(PlanError::InvalidDesiredKey);
        }
        if !valid_address(peer.tunnel_ip) {
            return Err(PlanError::InvalidDesiredAddress);
        }
        if by_key.insert(peer.public_key, peer).is_some() {
            return Err(PlanError::DuplicateDesiredKey);
        }
        if !addresses.insert(peer.tunnel_ip) {
            return Err(PlanError::DuplicateDesiredAddress);
        }
    }

    let mut seen = BTreeSet::new();
    let mut observed_addresses = BTreeSet::new();
    let mut remove = BTreeSet::new();
    for peer in observed {
        if peer.public_key == [0; 32] {
            return Err(PlanError::InvalidObservedKey);
        }
        if !seen.insert(peer.public_key) {
            return Err(PlanError::DuplicateObservedKey);
        }
        if peer.allowed_ips.len() > MAX_ALLOWED_IPS {
            return Err(PlanError::TooManyAllowedIps);
        }
        for (address, prefix) in &peer.allowed_ips {
            let max_prefix = if address.is_ipv4() { 32 } else { 128 };
            if *prefix > max_prefix {
                return Err(PlanError::InvalidObservedPrefix);
            }
            if !observed_addresses.insert(*address) {
                return Err(PlanError::DuplicateObservedAddress);
            }
        }
        let exact = by_key.get(&peer.public_key).is_some_and(|wanted| {
            peer.allowed_ips.as_slice() == [(IpAddr::V4(wanted.tunnel_ip), 32)]
        });
        if !exact {
            remove.insert(peer.public_key);
        }
    }

    if !remove.is_empty() {
        return Ok(Plan::Remove(remove.into_iter().take(MAX_BATCH).collect()));
    }

    let add: Vec<_> = by_key
        .into_iter()
        .filter(|(key, _)| !seen.contains(key))
        .take(MAX_BATCH)
        .map(|(_, peer)| peer.clone())
        .collect();
    if add.is_empty() {
        Ok(Plan::Converged)
    } else {
        Ok(Plan::Add(add))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desired(key: u8, host: u8) -> DesiredPeer {
        DesiredPeer {
            public_key: [key; 32],
            tunnel_ip: Ipv4Addr::new(100, 96, 0, host),
        }
    }

    fn observed(peer: &DesiredPeer) -> ObservedPeer {
        ObservedPeer {
            public_key: peer.public_key,
            allowed_ips: vec![(IpAddr::V4(peer.tunnel_ip), 32)],
        }
    }

    #[test]
    fn matching_and_empty_state_are_idempotent() {
        let a = desired(1, 2);
        assert_eq!(reconcile(&[], &[]), Ok(Plan::Converged));
        assert_eq!(
            reconcile(std::slice::from_ref(&a), &[observed(&a)]),
            Ok(Plan::Converged)
        );
    }

    #[test]
    fn rotation_requires_observed_removal_before_add() {
        let old = desired(1, 2);
        let new = desired(2, 3);
        assert_eq!(
            reconcile(std::slice::from_ref(&new), &[observed(&old)]),
            Ok(Plan::Remove(vec![old.public_key]))
        );
        assert_eq!(
            reconcile(std::slice::from_ref(&new), &[]),
            Ok(Plan::Add(vec![new.clone()]))
        );
        assert_eq!(
            reconcile(std::slice::from_ref(&new), &[observed(&new)]),
            Ok(Plan::Converged)
        );
    }

    #[test]
    fn drift_and_unregistered_peers_are_removed_before_add() {
        let a = desired(1, 2);
        let b = desired(2, 3);
        let unknown = desired(3, 4);
        let mut drift = observed(&a);
        drift
            .allowed_ips
            .push((IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0));
        assert_eq!(
            reconcile(&[a, b], &[observed(&unknown), drift]),
            Ok(Plan::Remove(vec![[1; 32], [3; 32]]))
        );
    }

    #[test]
    fn drift_is_removed_then_replaced_then_converges() {
        let wanted = desired(1, 2);
        let mut drift = observed(&wanted);
        drift.allowed_ips = vec![(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)];
        let desired = std::slice::from_ref(&wanted);
        assert_eq!(
            reconcile(desired, &[drift]),
            Ok(Plan::Remove(vec![wanted.public_key]))
        );
        assert_eq!(reconcile(desired, &[]), Ok(Plan::Add(vec![wanted.clone()])));
        assert_eq!(
            reconcile(desired, &[observed(&wanted)]),
            Ok(Plan::Converged)
        );
    }

    #[test]
    fn rejects_duplicate_keys_and_addresses() {
        assert_eq!(
            reconcile(&[desired(1, 2), desired(1, 3)], &[]),
            Err(PlanError::DuplicateDesiredKey)
        );
        assert_eq!(
            reconcile(&[desired(1, 2), desired(2, 2)], &[]),
            Err(PlanError::DuplicateDesiredAddress)
        );
        assert_eq!(
            reconcile(&[], &[observed(&desired(1, 2)), observed(&desired(2, 2))]),
            Err(PlanError::DuplicateObservedAddress)
        );
        let a = observed(&desired(1, 2));
        assert_eq!(
            reconcile(&[], &[a.clone(), a]),
            Err(PlanError::DuplicateObservedKey)
        );
    }

    #[test]
    fn rejects_reserved_and_outside_addresses_and_zero_key() {
        assert_eq!(
            reconcile(&[desired(1, 1)], &[]),
            Err(PlanError::InvalidDesiredAddress)
        );
        assert_eq!(
            reconcile(&[desired(0, 2)], &[]),
            Err(PlanError::InvalidDesiredKey)
        );
        for ip in [
            Ipv4Addr::new(100, 96, 255, 255),
            Ipv4Addr::new(100, 95, 0, 2),
            Ipv4Addr::new(127, 0, 0, 1),
        ] {
            let peer = DesiredPeer {
                public_key: [1; 32],
                tunnel_ip: ip,
            };
            assert_eq!(
                reconcile(&[peer], &[]),
                Err(PlanError::InvalidDesiredAddress)
            );
        }
    }

    #[test]
    fn observed_allowed_ip_bound_is_enforced() {
        let peer = ObservedPeer {
            public_key: [1; 32],
            allowed_ips: (0..=MAX_ALLOWED_IPS)
                .map(|i| (IpAddr::V4(Ipv4Addr::from(i as u32)), 32))
                .collect(),
        };
        assert_eq!(reconcile(&[], &[peer]), Err(PlanError::TooManyAllowedIps));
    }

    #[test]
    fn batches_are_bounded_and_deterministic() {
        let mut peers: Vec<_> = (1..=200).map(|i| desired(i, i + 1)).collect();
        peers.reverse();
        let expected: Vec<_> = peers.iter().rev().take(MAX_BATCH).cloned().collect();
        assert_eq!(reconcile(&peers, &[]), Ok(Plan::Add(expected)));
        let observed: Vec<_> = peers.iter().map(observed).collect();
        let expected_keys: Vec<_> = (1..=128).map(|i| [i; 32]).collect();
        assert_eq!(reconcile(&[], &observed), Ok(Plan::Remove(expected_keys)));
        let partial: Vec<_> = peers
            .iter()
            .rev()
            .take(MAX_BATCH)
            .map(self::observed)
            .collect();
        let remaining: Vec<_> = peers.iter().rev().skip(MAX_BATCH).cloned().collect();
        assert_eq!(reconcile(&peers, &partial), Ok(Plan::Add(remaining)));
        assert_eq!(reconcile(&peers, &observed), Ok(Plan::Converged));
        let still_present: Vec<_> = observed
            .iter()
            .filter(|peer| peer.public_key[0] > MAX_BATCH as u8)
            .cloned()
            .collect();
        let remaining_keys: Vec<_> = (129..=200).map(|i| [i; 32]).collect();
        assert_eq!(
            reconcile(&[], &still_present),
            Ok(Plan::Remove(remaining_keys))
        );
        assert_eq!(reconcile(&[], &[]), Ok(Plan::Converged));
    }
}
