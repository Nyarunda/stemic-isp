//! Turns the rows of `isp.wg_reader_desired_snapshot()` into a desired snapshot, or an error.
//! The function repeats the revision and peer count on every row, so a result that is cut short,
//! mixed from two moments, duplicated or malformed is refused instead of being read as "fewer peers".
//! An empty desired set is exactly one row without key and address. No database access happens here.

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::time::Instant;

use isp_domain::wireguard::{DesiredPeer, MAX_PEERS};

use crate::reconciliation::{DesiredSnapshot, ReconcileError};

pub struct DesiredRow {
    pub revision: i64,
    pub peer_count: i64,
    pub public_key: Option<Vec<u8>>,
    pub tunnel_ip: Option<Ipv4Addr>,
}

pub fn snapshot_from_rows(
    rows: Vec<DesiredRow>,
    captured: Instant,
) -> Result<DesiredSnapshot, ReconcileError> {
    let first = rows.first().ok_or(ReconcileError::Incomplete)?;
    let (revision, count) = (first.revision, first.peer_count);
    if revision <= 0 || count < 0 || count as u64 > MAX_PEERS as u64 {
        return Err(ReconcileError::InvalidSnapshot);
    }
    if rows
        .iter()
        .any(|r| r.revision != revision || r.peer_count != count)
    {
        return Err(ReconcileError::InvalidSnapshot);
    }
    if count == 0 {
        let only = rows.len() == 1 && first.public_key.is_none() && first.tunnel_ip.is_none();
        if !only {
            return Err(ReconcileError::InvalidSnapshot);
        }
        return DesiredSnapshot::new(revision as u64, Vec::new(), true, captured);
    }
    if rows.len() != count as usize {
        return Err(ReconcileError::Incomplete);
    }
    let mut keys = HashSet::new();
    let mut ips = HashSet::new();
    let mut peers = Vec::with_capacity(rows.len());
    for row in rows {
        let (Some(key), Some(ip)) = (row.public_key, row.tunnel_ip) else {
            return Err(ReconcileError::InvalidSnapshot);
        };
        let public_key: [u8; 32] = key
            .try_into()
            .map_err(|_| ReconcileError::InvalidSnapshot)?;
        if !keys.insert(public_key) || !ips.insert(ip) {
            return Err(ReconcileError::InvalidSnapshot);
        }
        peers.push(DesiredPeer {
            public_key,
            tunnel_ip: ip,
        });
    }
    DesiredSnapshot::new(revision as u64, peers, true, captured)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(rev: i64, count: i64, n: u8) -> DesiredRow {
        DesiredRow {
            revision: rev,
            peer_count: count,
            public_key: Some(vec![n; 32]),
            tunnel_ip: Some(Ipv4Addr::new(100, 96, 1, n)),
        }
    }

    fn parse(rows: Vec<DesiredRow>) -> Result<DesiredSnapshot, ReconcileError> {
        snapshot_from_rows(rows, Instant::now())
    }

    #[test]
    fn a_complete_snapshot_is_accepted() {
        assert!(parse(vec![row(5, 2, 1), row(5, 2, 2)]).is_ok());
        let empty = DesiredRow {
            revision: 5,
            peer_count: 0,
            public_key: None,
            tunnel_ip: None,
        };
        assert!(parse(vec![empty]).is_ok());
    }

    #[test]
    fn anything_short_mixed_or_odd_is_refused_never_read_as_empty() {
        assert_eq!(parse(vec![]).err(), Some(ReconcileError::Incomplete));
        assert_eq!(
            parse(vec![row(5, 3, 1), row(5, 3, 2)]).err(),
            Some(ReconcileError::Incomplete)
        );
        for rows in [
            vec![row(5, 2, 1), row(6, 2, 2)],
            vec![row(5, 2, 1), row(5, 1, 2)],
            vec![row(5, 2, 1), row(5, 2, 1)],
            vec![row(0, 1, 1)],
            vec![row(-3, 1, 1)],
            vec![row(5, -1, 1)],
            vec![row(5, 0, 1)],
        ] {
            assert_eq!(parse(rows).err(), Some(ReconcileError::InvalidSnapshot));
        }
        let mut short_key = row(5, 1, 1);
        short_key.public_key = Some(vec![1; 31]);
        assert_eq!(
            parse(vec![short_key]).err(),
            Some(ReconcileError::InvalidSnapshot)
        );
        let mut no_ip = row(5, 1, 1);
        no_ip.tunnel_ip = None;
        assert_eq!(
            parse(vec![no_ip]).err(),
            Some(ReconcileError::InvalidSnapshot)
        );
        let mut same_ip = row(5, 2, 2);
        same_ip.tunnel_ip = Some(Ipv4Addr::new(100, 96, 1, 1));
        assert_eq!(
            parse(vec![row(5, 2, 1), same_ip]).err(),
            Some(ReconcileError::InvalidSnapshot)
        );
    }
}
