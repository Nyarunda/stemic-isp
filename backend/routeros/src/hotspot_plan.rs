//! Planning for "repair hotspot" and "change hotspot IP". Pure functions only: they take a snapshot of what the router
//! has and say what would have to change. They send nothing and do not know how to. See
//! `docs/router-repair-and-hotspot-ip-design.md`.
//!
//! * Repair can only **add** or **change**. There is no remove action, so no plan can remove anything.
//! * Hand-made rules (anything without the Stemic tag) are ignored, never changed.
//! * A plan that would touch the interface or address Stemic uses to reach the router is refused.
//! * A preview token binds an approval to one snapshot and one plan, and expires.

use sha2::{Digest, Sha256};
use std::net::Ipv4Addr;
use std::time::Duration;

/// The tag on the NAT rule Stemic adds for the hotspot.
pub const NAT_TAG: &str = "stemic-hotspot-nat";
/// A preview approval lasts this long.
pub const TOKEN_LIFETIME: Duration = Duration::from_secs(600);

// ---------- addresses ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: u32,
    prefix: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RangeError {
    #[error("not a valid address range")]
    Invalid,
    #[error("the hotspot range must be a private range (10.x, 172.16-31.x or 192.168.x)")]
    NotPrivate,
    #[error("the range must be between /16 and /24 so it has room for guests")]
    BadSize,
    #[error("the range overlaps another network on the router")]
    Overlaps,
    #[error("the range contains the address Stemic uses to reach the router")]
    ContainsManagement,
    #[error("the router address must be a usable address inside the range")]
    BadGateway,
    #[error("the guest address pool must sit inside the range and leave out the router address")]
    BadPool,
}

impl Cidr {
    /// `192.168.50.0/24`. The host bits must be zero.
    pub fn parse(text: &str) -> Result<Self, RangeError> {
        let (ip, prefix) = text.split_once('/').ok_or(RangeError::Invalid)?;
        let ip: Ipv4Addr = ip.parse().map_err(|_| RangeError::Invalid)?;
        let prefix: u8 = prefix.parse().map_err(|_| RangeError::Invalid)?;
        if prefix > 32 {
            return Err(RangeError::Invalid);
        }
        let c = Self {
            addr: u32::from(ip),
            prefix,
        };
        if c.addr & !c.mask() != 0 {
            return Err(RangeError::Invalid);
        }
        Ok(c)
    }
    fn mask(&self) -> u32 {
        if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - self.prefix)
        }
    }
    fn first(&self) -> u32 {
        self.addr
    }
    fn last(&self) -> u32 {
        self.addr | !self.mask()
    }
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let ip = u32::from(ip);
        ip >= self.first() && ip <= self.last()
    }
    pub fn overlaps(&self, other: &Cidr) -> bool {
        self.first() <= other.last() && other.first() <= self.last()
    }
    pub fn prefix(&self) -> u8 {
        self.prefix
    }
    fn private(&self) -> bool {
        [("10.0.0.0/8"), ("172.16.0.0/12"), ("192.168.0.0/16")]
            .iter()
            .filter_map(|p| Cidr::parse(p).ok())
            .any(|p| p.first() <= self.first() && self.last() <= p.last())
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", Ipv4Addr::from(self.addr), self.prefix)
    }
}

/// How Stemic reaches the router; nothing in a plan may disturb it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Management {
    pub interface: String,
    pub address: Ipv4Addr,
}

/// The hotspot as the ISP wants it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub interface: String,
    pub server: String,
    pub profile: String,
    pub pool: String,
    pub network: Cidr,
    /// The router's own address on the hotspot interface.
    pub gateway: Ipv4Addr,
    pub pool_first: Ipv4Addr,
    pub pool_last: Ipv4Addr,
}

/// Checks a wanted range against the router. `other_networks` are every address range already on the router
/// except the hotspot's own current one.
pub fn check_range(
    wanted: &Wanted,
    other_networks: &[Cidr],
    management: &Management,
) -> Result<(), RangeError> {
    let n = &wanted.network;
    if !n.private() {
        return Err(RangeError::NotPrivate);
    }
    if !(16..=24).contains(&n.prefix) {
        return Err(RangeError::BadSize);
    }
    if other_networks.iter().any(|o| o.overlaps(n)) {
        return Err(RangeError::Overlaps);
    }
    if n.contains(management.address) {
        return Err(RangeError::ContainsManagement);
    }
    let g = u32::from(wanted.gateway);
    if !n.contains(wanted.gateway) || g == n.first() || g == n.last() {
        return Err(RangeError::BadGateway);
    }
    let (a, b) = (u32::from(wanted.pool_first), u32::from(wanted.pool_last));
    let inside = n.contains(wanted.pool_first) && n.contains(wanted.pool_last);
    if !inside || a > b || (a..=b).contains(&g) || a == n.first() || b == n.last() {
        return Err(RangeError::BadPool);
    }
    Ok(())
}

// ---------- what the router has ----------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// (name, first, last)
    pub pools: Vec<(String, Ipv4Addr, Ipv4Addr)>,
    /// (name, address pool)
    pub profiles: Vec<(String, Option<String>)>,
    /// (interface, address with prefix as the router stores it)
    pub addresses: Vec<(String, Cidr, Ipv4Addr)>,
    /// DHCP networks.
    pub dhcp_networks: Vec<Cidr>,
    /// (interface, pool)
    pub dhcp_servers: Vec<(String, String)>,
    /// (name, interface, profile)
    pub hotspot_servers: Vec<(String, String, String)>,
    /// (comment tag, source range)
    pub nat_rules: Vec<(Option<String>, Cidr)>,
    pub live_sessions: u32,
}

impl Snapshot {
    /// A fingerprint of everything that matters to a plan; any change to the router's setup changes it. Guests
    /// coming and going do not: the count of live sessions is shown to the owner but is not part of the setup.
    pub fn hash(&self) -> [u8; 32] {
        let mut setup = self.clone();
        setup.live_sessions = 0;
        Sha256::digest(format!("{setup:?}").as_bytes()).into()
    }
}

// ---------- plans ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Piece {
    Pool,
    Profile,
    Address,
    DhcpNetwork,
    DhcpServer,
    HotspotServer,
    Nat,
}

/// There is deliberately no `Remove`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Add,
    Change,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub piece: Piece,
    pub action: Action,
    /// Whether applying this step drops guests who are online.
    pub disconnects_guests: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Blocker {
    #[error("the hotspot would use the interface Stemic reaches the router through")]
    ManagementInterface,
    #[error("the interface already has a different address; use Change hotspot IP")]
    DifferentAddress,
    #[error("too much differs to repair safely; a person should look at the router")]
    TooBroken,
    #[error(transparent)]
    Range(#[from] RangeError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub items: Vec<Item>,
    pub blockers: Vec<Blocker>,
    pub guests_online: u32,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.blockers.is_empty()
    }
    pub fn disconnects_guests(&self) -> bool {
        self.items.iter().any(|i| i.disconnects_guests)
    }
    /// Fingerprint of the plan, for the preview token.
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(format!("{:?}{:?}", self.items, self.blockers).as_bytes()).into()
    }
}

fn item(piece: Piece, action: Action, disconnects: bool) -> Item {
    Item {
        piece,
        action,
        disconnects_guests: disconnects,
    }
}

/// Repair: add what is missing and fix what disagrees with the wanted setup. Never removes, never changes an address.
pub fn plan_repair(snapshot: &Snapshot, wanted: &Wanted, management: &Management) -> Plan {
    let mut items = Vec::new();
    let mut blockers = Vec::new();
    if wanted.interface == management.interface {
        blockers.push(Blocker::ManagementInterface);
    }
    // Pool
    match snapshot.pools.iter().find(|p| p.0 == wanted.pool) {
        None => items.push(item(Piece::Pool, Action::Add, false)),
        Some(p) if p.1 != wanted.pool_first || p.2 != wanted.pool_last => {
            items.push(item(Piece::Pool, Action::Change, false));
        }
        Some(_) => {}
    }
    // Profile
    match snapshot.profiles.iter().find(|p| p.0 == wanted.profile) {
        None => items.push(item(Piece::Profile, Action::Add, false)),
        Some(p) if p.1.as_deref() != Some(wanted.pool.as_str()) => {
            items.push(item(Piece::Profile, Action::Change, false));
        }
        Some(_) => {}
    }
    // Address: add if the interface has none; a different one is not a repair.
    let on_interface: Vec<_> = snapshot
        .addresses
        .iter()
        .filter(|a| a.0 == wanted.interface)
        .collect();
    if on_interface.is_empty() {
        items.push(item(Piece::Address, Action::Add, false));
    } else if !on_interface
        .iter()
        .any(|a| a.1 == wanted.network && a.2 == wanted.gateway)
    {
        blockers.push(Blocker::DifferentAddress);
    }
    // DHCP
    if !snapshot.dhcp_networks.contains(&wanted.network) {
        items.push(item(Piece::DhcpNetwork, Action::Add, false));
    }
    match snapshot
        .dhcp_servers
        .iter()
        .find(|d| d.0 == wanted.interface)
    {
        None => items.push(item(Piece::DhcpServer, Action::Add, false)),
        Some(d) if d.1 != wanted.pool => items.push(item(Piece::DhcpServer, Action::Change, false)),
        Some(_) => {}
    }
    // Hotspot server: changing a running one affects guests.
    match snapshot
        .hotspot_servers
        .iter()
        .find(|s| s.0 == wanted.server)
    {
        None => items.push(item(Piece::HotspotServer, Action::Add, false)),
        Some(s) if s.1 != wanted.interface || s.2 != wanted.profile => {
            items.push(item(
                Piece::HotspotServer,
                Action::Change,
                snapshot.live_sessions > 0,
            ));
        }
        Some(_) => {}
    }
    // NAT: only the rule Stemic tagged counts; hand-made rules are none of our business.
    if !snapshot
        .nat_rules
        .iter()
        .any(|r| r.0.as_deref() == Some(NAT_TAG) && r.1 == wanted.network)
    {
        items.push(item(Piece::Nat, Action::Add, false));
    }
    if items.len() >= 6 {
        blockers.push(Blocker::TooBroken);
    }
    items.sort_by_key(|i| i.piece);
    Plan {
        items,
        blockers,
        guests_online: snapshot.live_sessions,
    }
}

/// Change the hotspot to a new range: every piece that depends on the address moves in one plan.
pub fn plan_change_ip(
    snapshot: &Snapshot,
    wanted: &Wanted,
    management: &Management,
    other_networks: &[Cidr],
) -> Plan {
    let mut blockers = Vec::new();
    if wanted.interface == management.interface {
        blockers.push(Blocker::ManagementInterface);
    }
    if let Err(e) = check_range(wanted, other_networks, management) {
        blockers.push(Blocker::Range(e));
    }
    let moves = |exists: bool| if exists { Action::Change } else { Action::Add };
    let already_there = snapshot
        .addresses
        .iter()
        .any(|a| a.0 == wanted.interface && a.1 == wanted.network && a.2 == wanted.gateway);
    let mut items = Vec::new();
    if !already_there {
        let has = snapshot.addresses.iter().any(|a| a.0 == wanted.interface);
        // Guests hold leases from the old range: every one of them drops.
        items.push(item(Piece::Address, moves(has), snapshot.live_sessions > 0));
    }
    let pool_ok = snapshot
        .pools
        .iter()
        .any(|p| p.0 == wanted.pool && p.1 == wanted.pool_first && p.2 == wanted.pool_last);
    if !pool_ok {
        items.push(item(
            Piece::Pool,
            moves(snapshot.pools.iter().any(|p| p.0 == wanted.pool)),
            false,
        ));
    }
    if !snapshot.dhcp_networks.contains(&wanted.network) {
        items.push(item(
            Piece::DhcpNetwork,
            moves(!snapshot.dhcp_networks.is_empty()),
            false,
        ));
    }
    if !snapshot
        .dhcp_servers
        .iter()
        .any(|d| d.0 == wanted.interface && d.1 == wanted.pool)
    {
        items.push(item(
            Piece::DhcpServer,
            moves(
                snapshot
                    .dhcp_servers
                    .iter()
                    .any(|d| d.0 == wanted.interface),
            ),
            false,
        ));
    }
    if !snapshot
        .profiles
        .iter()
        .any(|p| p.0 == wanted.profile && p.1.as_deref() == Some(wanted.pool.as_str()))
    {
        items.push(item(
            Piece::Profile,
            moves(snapshot.profiles.iter().any(|p| p.0 == wanted.profile)),
            false,
        ));
    }
    if !snapshot
        .nat_rules
        .iter()
        .any(|r| r.0.as_deref() == Some(NAT_TAG) && r.1 == wanted.network)
    {
        let has = snapshot
            .nat_rules
            .iter()
            .any(|r| r.0.as_deref() == Some(NAT_TAG));
        items.push(item(Piece::Nat, moves(has), false));
    }
    items.sort_by_key(|i| i.piece);
    Plan {
        items,
        blockers,
        guests_online: snapshot.live_sessions,
    }
}

// ---------- preview token ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub snapshot_hash: [u8; 32],
    pub plan_hash: [u8; 32],
    pub router_revision: i64,
    /// Seconds since the preview was made, according to the caller's clock.
    pub age: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("the preview is too old; make a new one")]
    Expired,
    #[error("the router changed since the preview; make a new one")]
    RouterChanged,
    #[error("this is not the plan that was previewed")]
    PlanChanged,
    #[error("the router record changed since the preview; make a new one")]
    RevisionChanged,
    #[error("this plan is blocked and cannot be applied")]
    Blocked,
}

/// May this approval be used now? `current` is a fresh read of the router and a fresh plan made from it.
pub fn check_preview(
    preview: &Preview,
    current_snapshot: &Snapshot,
    current_plan: &Plan,
    current_revision: i64,
) -> Result<(), TokenError> {
    if !current_plan.blockers.is_empty() {
        return Err(TokenError::Blocked);
    }
    if preview.age > TOKEN_LIFETIME {
        return Err(TokenError::Expired);
    }
    if preview.router_revision != current_revision {
        return Err(TokenError::RevisionChanged);
    }
    if preview.snapshot_hash != current_snapshot.hash() {
        return Err(TokenError::RouterChanged);
    }
    if preview.plan_hash != current_plan.hash() {
        return Err(TokenError::PlanChanged);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }
    fn net(s: &str) -> Cidr {
        Cidr::parse(s).unwrap()
    }
    fn mgmt() -> Management {
        Management {
            interface: "wg-stemic".into(),
            address: ip("10.99.0.2"),
        }
    }
    fn wanted() -> Wanted {
        Wanted {
            interface: "bridge-hs".into(),
            server: "hotspot1".into(),
            profile: "hsprof1".into(),
            pool: "hs-pool".into(),
            network: net("10.20.0.0/22"),
            gateway: ip("10.20.0.1"),
            pool_first: ip("10.20.0.2"),
            pool_last: ip("10.20.3.254"),
        }
    }
    fn healthy() -> Snapshot {
        let w = wanted();
        Snapshot {
            pools: vec![("hs-pool".into(), w.pool_first, w.pool_last)],
            profiles: vec![("hsprof1".into(), Some("hs-pool".into()))],
            addresses: vec![("bridge-hs".into(), w.network, w.gateway)],
            dhcp_networks: vec![w.network],
            dhcp_servers: vec![("bridge-hs".into(), "hs-pool".into())],
            hotspot_servers: vec![("hotspot1".into(), "bridge-hs".into(), "hsprof1".into())],
            nat_rules: vec![(Some(NAT_TAG.into()), w.network)],
            live_sessions: 12,
        }
    }

    #[test]
    fn guests_coming_and_going_do_not_change_the_snapshot_hash() {
        let a = healthy();
        let mut b = healthy();
        b.live_sessions = 99;
        assert_eq!(a.hash(), b.hash());
        b.pools.clear();
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn a_healthy_hotspot_needs_no_repair() {
        let plan = plan_repair(&healthy(), &wanted(), &mgmt());
        assert!(plan.is_empty());
        assert_eq!(plan.guests_online, 12);
    }

    #[test]
    fn repair_adds_what_is_missing_in_the_fixed_order_and_fixes_what_disagrees() {
        let mut s = healthy();
        s.pools.clear();
        s.nat_rules.clear();
        s.profiles[0].1 = Some("old-pool".into());
        let plan = plan_repair(&s, &wanted(), &mgmt());
        let got: Vec<_> = plan.items.iter().map(|i| (i.piece, i.action)).collect();
        assert_eq!(
            got,
            [
                (Piece::Pool, Action::Add),
                (Piece::Profile, Action::Change),
                (Piece::Nat, Action::Add)
            ]
        );
        assert!(plan.blockers.is_empty());
        assert!(!plan.disconnects_guests());
    }

    #[test]
    fn changing_a_running_hotspot_server_is_flagged_as_dropping_guests() {
        let mut s = healthy();
        s.hotspot_servers[0].2 = "other-profile".into();
        let plan = plan_repair(&s, &wanted(), &mgmt());
        assert_eq!(plan.items.len(), 1);
        assert!(plan.disconnects_guests());
        s.live_sessions = 0;
        assert!(!plan_repair(&s, &wanted(), &mgmt()).disconnects_guests());
    }

    #[test]
    fn hand_made_rules_are_ignored_and_nothing_is_ever_removed() {
        let mut s = healthy();
        s.nat_rules = vec![
            (None, net("10.20.0.0/22")),
            (Some("someone-elses".into()), net("10.20.0.0/22")),
        ];
        let plan = plan_repair(&s, &wanted(), &mgmt());
        assert_eq!(plan.items, vec![item(Piece::Nat, Action::Add, false)]);
        // The action type has no remove; every item is an add or a change.
        assert!(plan
            .items
            .iter()
            .all(|i| matches!(i.action, Action::Add | Action::Change)));
    }

    #[test]
    fn repair_refuses_the_management_interface_a_different_address_and_a_wreck() {
        let mut w = wanted();
        w.interface = "wg-stemic".into();
        assert!(plan_repair(&healthy(), &w, &mgmt())
            .blockers
            .contains(&Blocker::ManagementInterface));

        let mut s = healthy();
        s.addresses = vec![(
            "bridge-hs".into(),
            net("192.168.77.0/24"),
            ip("192.168.77.1"),
        )];
        assert_eq!(
            plan_repair(&s, &wanted(), &mgmt()).blockers,
            vec![Blocker::DifferentAddress]
        );

        let wreck = Snapshot::default();
        let plan = plan_repair(&wreck, &wanted(), &mgmt());
        assert!(plan.blockers.contains(&Blocker::TooBroken));
    }

    #[test]
    fn ranges_are_checked_before_anything_is_planned() {
        let others = [net("192.168.88.0/24")];
        assert_eq!(check_range(&wanted(), &others, &mgmt()), Ok(()));
        let with = |f: &dyn Fn(&mut Wanted)| {
            let mut w = wanted();
            f(&mut w);
            check_range(&w, &others, &mgmt())
        };
        assert_eq!(
            with(&|w| {
                w.network = net("8.8.8.0/24");
                w.gateway = ip("8.8.8.1");
                w.pool_first = ip("8.8.8.2");
                w.pool_last = ip("8.8.8.200");
            }),
            Err(RangeError::NotPrivate)
        );
        assert_eq!(
            with(&|w| {
                w.network = net("10.20.0.0/28");
                w.gateway = ip("10.20.0.1");
                w.pool_first = ip("10.20.0.2");
                w.pool_last = ip("10.20.0.12");
            }),
            Err(RangeError::BadSize)
        );
        assert_eq!(
            with(&|w| {
                w.network = net("192.168.88.0/24");
                w.gateway = ip("192.168.88.1");
                w.pool_first = ip("192.168.88.2");
                w.pool_last = ip("192.168.88.200");
            }),
            Err(RangeError::Overlaps)
        );
        assert_eq!(
            with(&|w| {
                w.network = net("10.99.0.0/24");
                w.gateway = ip("10.99.0.1");
                w.pool_first = ip("10.99.0.3");
                w.pool_last = ip("10.99.0.200");
            }),
            Err(RangeError::ContainsManagement)
        );
        assert_eq!(
            with(&|w| w.gateway = ip("10.20.0.0")),
            Err(RangeError::BadGateway)
        );
        assert_eq!(
            with(&|w| w.gateway = ip("10.30.0.1")),
            Err(RangeError::BadGateway)
        );
        assert_eq!(
            with(&|w| w.pool_first = ip("10.20.0.1")),
            Err(RangeError::BadPool)
        );
        assert_eq!(
            with(&|w| w.pool_last = ip("10.20.3.255")),
            Err(RangeError::BadPool)
        );
        assert_eq!(
            with(&|w| w.pool_last = ip("10.30.0.5")),
            Err(RangeError::BadPool)
        );
        for bad in [
            "10.20.0.1/22",
            "10.20.0.0",
            "10.20.0.0/33",
            "x/22",
            "10.20.0/22",
        ] {
            assert_eq!(Cidr::parse(bad), Err(RangeError::Invalid), "{bad}");
        }
    }

    #[test]
    fn change_ip_moves_every_dependent_piece_together_and_warns_about_guests() {
        let mut old = healthy();
        let w_old = wanted();
        old.addresses = vec![("bridge-hs".into(), w_old.network, w_old.gateway)];
        let mut new = wanted();
        new.network = net("172.20.0.0/22");
        new.gateway = ip("172.20.0.1");
        new.pool_first = ip("172.20.0.2");
        new.pool_last = ip("172.20.3.254");
        let plan = plan_change_ip(&old, &new, &mgmt(), &[]);
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let pieces: Vec<_> = plan.items.iter().map(|i| i.piece).collect();
        assert_eq!(
            pieces,
            [Piece::Pool, Piece::Address, Piece::DhcpNetwork, Piece::Nat]
        );
        assert!(plan.items.iter().all(|i| i.action == Action::Change));
        assert!(plan.disconnects_guests());
        assert_eq!(plan.guests_online, 12);
        // Already there: nothing to do.
        let mut done = old.clone();
        done.addresses = vec![("bridge-hs".into(), new.network, new.gateway)];
        done.pools = vec![("hs-pool".into(), new.pool_first, new.pool_last)];
        done.dhcp_networks = vec![new.network];
        done.nat_rules = vec![(Some(NAT_TAG.into()), new.network)];
        assert!(plan_change_ip(&done, &new, &mgmt(), &[]).is_empty());
    }

    #[test]
    fn change_ip_with_a_bad_range_or_the_management_path_is_blocked_with_the_reason() {
        let mut new = wanted();
        new.network = net("10.99.0.0/24");
        new.gateway = ip("10.99.0.1");
        new.pool_first = ip("10.99.0.3");
        new.pool_last = ip("10.99.0.200");
        let plan = plan_change_ip(&healthy(), &new, &mgmt(), &[]);
        assert_eq!(
            plan.blockers,
            vec![Blocker::Range(RangeError::ContainsManagement)]
        );
        let mut on_mgmt = wanted();
        on_mgmt.interface = "wg-stemic".into();
        assert!(plan_change_ip(&healthy(), &on_mgmt, &mgmt(), &[])
            .blockers
            .contains(&Blocker::ManagementInterface));
    }

    #[test]
    fn a_preview_is_bound_to_the_router_the_plan_the_revision_and_the_clock() {
        let s = healthy();
        let mut broken = s.clone();
        broken.nat_rules.clear();
        let plan = plan_repair(&broken, &wanted(), &mgmt());
        let preview = Preview {
            snapshot_hash: broken.hash(),
            plan_hash: plan.hash(),
            router_revision: 4,
            age: Duration::from_secs(60),
        };
        assert_eq!(check_preview(&preview, &broken, &plan, 4), Ok(()));
        let old = Preview {
            age: TOKEN_LIFETIME + Duration::from_secs(1),
            ..preview.clone()
        };
        assert_eq!(
            check_preview(&old, &broken, &plan, 4),
            Err(TokenError::Expired)
        );
        assert_eq!(
            check_preview(&preview, &broken, &plan, 5),
            Err(TokenError::RevisionChanged)
        );
        // One more guest online is not a change to the router's setup.
        let mut busier = broken.clone();
        busier.live_sessions += 1;
        let busier_plan = plan_repair(&busier, &wanted(), &mgmt());
        assert_eq!(check_preview(&preview, &busier, &busier_plan, 4), Ok(()));
        // The router's setup changed since the preview.
        let mut moved = broken.clone();
        moved.pools.clear();
        let moved_plan = plan_repair(&moved, &wanted(), &mgmt());
        assert_eq!(
            check_preview(&preview, &moved, &moved_plan, 4),
            Err(TokenError::RouterChanged)
        );
        // Same router, different plan.
        let other = Plan {
            items: vec![],
            blockers: vec![],
            guests_online: 12,
        };
        assert_eq!(
            check_preview(&preview, &broken, &other, 4),
            Err(TokenError::PlanChanged)
        );
        // A blocked plan never applies, whatever the token says.
        let mut w = wanted();
        w.interface = "wg-stemic".into();
        let blocked = plan_repair(&broken, &w, &mgmt());
        assert_eq!(
            check_preview(&preview, &broken, &blocked, 4),
            Err(TokenError::Blocked)
        );
    }
}
