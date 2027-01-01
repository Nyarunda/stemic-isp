//! Applied-state reporting, payload side only.
//!
//! This builds the observation array that `isp.wireguard_record_observation` accepts (the same shape it
//! validates: a base64 public key and a list of allowed addresses per peer) from a real observation, and
//! defines what a reporter must look like. There is deliberately NO database implementation yet: the
//! design (phase-3d2b5c, phase-3d2b4) keeps reporting disabled and ungranted until the fencing helper
//! integration is reviewed, and a report must come from the session that issued the epoch, after an
//! independent verifier and the durable journal have accepted it. A preview, a command result or a
//! handshake can never become a payload: only observed peers can.

use std::collections::HashSet;

use isp_domain::wireguard::{ObservedPeer, MAX_ALLOWED_IPS, MAX_PEERS};

use crate::wg_host::encode_key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportError {
    TooManyPeers,
    TooManyAddresses,
    DuplicateKey,
    InvalidKey,
    /// The reporter refused or could not complete the report. Nothing is retried.
    Rejected,
}

/// Counts returned by the database; no keys or addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportSummary {
    pub known_present: u64,
    pub known_absent: u64,
    pub unknown_present: u64,
    pub changed: u64,
}

/// Implemented later, behind the reviewed fencing gates. Each report is a complete observation with a
/// rising sequence; the reporter must refuse anything it cannot bind to the live epoch.
#[allow(async_fn_in_trait)]
pub trait AppliedStateReporter {
    async fn report(
        &mut self,
        sequence: u64,
        desired_revision: u64,
        payload: &str,
    ) -> Result<ReportSummary, ReportError>;
}

/// JSON array of `{"public_key": "<base64>", "allowed_ips": ["a.b.c.d/32"]}`, sorted by key so equal
/// observations give equal text.
pub fn observation_payload(peers: &[ObservedPeer]) -> Result<String, ReportError> {
    if peers.len() > MAX_PEERS {
        return Err(ReportError::TooManyPeers);
    }
    let mut seen = HashSet::new();
    let mut items: Vec<(String, String)> = Vec::with_capacity(peers.len());
    for peer in peers {
        if peer.public_key == [0; 32] {
            return Err(ReportError::InvalidKey);
        }
        if peer.allowed_ips.len() > MAX_ALLOWED_IPS {
            return Err(ReportError::TooManyAddresses);
        }
        if !seen.insert(peer.public_key) {
            return Err(ReportError::DuplicateKey);
        }
        let key = encode_key(&peer.public_key);
        let ips: Vec<String> = peer
            .allowed_ips
            .iter()
            .map(|(ip, prefix)| format!("\"{ip}/{prefix}\""))
            .collect();
        items.push((
            key.clone(),
            format!(
                "{{\"public_key\":\"{key}\",\"allowed_ips\":[{}]}}",
                ips.join(",")
            ),
        ));
    }
    items.sort();
    Ok(format!(
        "[{}]",
        items
            .into_iter()
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join(",")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn peer(n: u8, ips: &[(IpAddr, u8)]) -> ObservedPeer {
        ObservedPeer {
            public_key: [n; 32],
            allowed_ips: ips.to_vec(),
        }
    }

    fn v4(a: u8) -> (IpAddr, u8) {
        (IpAddr::V4(Ipv4Addr::new(100, 96, 0, a)), 32)
    }

    #[test]
    fn payload_has_the_shape_the_database_validates_and_is_sorted() {
        let text =
            observation_payload(&[peer(2, &[v4(9)]), peer(1, &[]), peer(3, &[v4(4), v4(5)])])
                .unwrap();
        let k1 = encode_key(&[1; 32]);
        let k2 = encode_key(&[2; 32]);
        let k3 = encode_key(&[3; 32]);
        assert_eq!(
            text,
            format!(
                "[{{\"public_key\":\"{k1}\",\"allowed_ips\":[]}},\
                 {{\"public_key\":\"{k2}\",\"allowed_ips\":[\"100.96.0.9/32\"]}},\
                 {{\"public_key\":\"{k3}\",\"allowed_ips\":[\"100.96.0.4/32\",\"100.96.0.5/32\"]}}]"
            )
        );
        assert_eq!(observation_payload(&[]).unwrap(), "[]");
    }

    #[test]
    fn oversized_duplicate_and_invalid_observations_are_never_reported() {
        assert_eq!(
            observation_payload(&[peer(1, &[]), peer(1, &[])]),
            Err(ReportError::DuplicateKey)
        );
        assert_eq!(
            observation_payload(&[peer(0, &[])]),
            Err(ReportError::InvalidKey)
        );
        let many: Vec<_> = (0..65).map(|i| v4(i as u8)).collect();
        assert_eq!(
            observation_payload(&[peer(1, &many)]),
            Err(ReportError::TooManyAddresses)
        );
    }
}
