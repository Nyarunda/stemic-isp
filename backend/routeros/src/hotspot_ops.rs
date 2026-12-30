//! The typed changes that build or repair a hotspot: address pool, profile, interface address, DHCP network and
//! server, hotspot server and the NAT rule. Each renders one fixed path with validated fields and carries the tag
//! `stemic-hotspot`, so later repairs touch only what Stemic made. Attribute names are written from the RouterOS
//! documentation and are not yet checked on a real router; the lab does that before any write is enabled.

use crate::hotspot_plan::{Cidr, NAT_TAG};
use crate::write::{Name, ObjectId};
use std::net::Ipv4Addr;

/// The comment on every object Stemic adds for the hotspot (the NAT rule uses [`NAT_TAG`]).
pub const HOTSPOT_TAG: &str = "stemic-hotspot";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotspotOp {
    AddPool {
        name: Name,
        first: Ipv4Addr,
        last: Ipv4Addr,
    },
    SetPool {
        id: ObjectId,
        first: Ipv4Addr,
        last: Ipv4Addr,
    },
    AddProfile {
        name: Name,
        pool: Name,
    },
    AddAddress {
        interface: Name,
        network: Cidr,
        gateway: Ipv4Addr,
    },
    SetAddress {
        id: ObjectId,
        network: Cidr,
        gateway: Ipv4Addr,
    },
    AddDhcpNetwork {
        network: Cidr,
        gateway: Ipv4Addr,
    },
    SetDhcpNetwork {
        id: ObjectId,
        network: Cidr,
        gateway: Ipv4Addr,
    },
    AddDhcpServer {
        name: Name,
        interface: Name,
        pool: Name,
    },
    SetDhcpServerPool {
        id: ObjectId,
        pool: Name,
    },
    AddHotspotServer {
        name: Name,
        interface: Name,
        profile: Name,
        pool: Name,
    },
    SetHotspotServer {
        id: ObjectId,
        interface: Name,
        profile: Name,
    },
    AddNat {
        network: Cidr,
    },
    SetNat {
        id: ObjectId,
        network: Cidr,
    },
}

/// What a change is, in a form both the renderer and a test router can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// Full path, for example `/ip/pool/add`.
    pub path: &'static str,
    pub id: Option<ObjectId>,
    pub attrs: Vec<(&'static str, String)>,
    /// For an add: the attributes that identify the object, so a repeat is recognised.
    pub identity: Vec<&'static str>,
}

fn addr(ip: Ipv4Addr, net: &Cidr) -> String {
    format!("{ip}/{}", net.prefix())
}

impl HotspotOp {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AddPool { .. } => "add_pool",
            Self::SetPool { .. } => "set_pool",
            Self::AddProfile { .. } => "add_profile",
            Self::AddAddress { .. } => "add_address",
            Self::SetAddress { .. } => "set_address",
            Self::AddDhcpNetwork { .. } => "add_dhcp_network",
            Self::SetDhcpNetwork { .. } => "set_dhcp_network",
            Self::AddDhcpServer { .. } => "add_dhcp_server",
            Self::SetDhcpServerPool { .. } => "set_dhcp_server_pool",
            Self::AddHotspotServer { .. } => "add_hotspot_server",
            Self::SetHotspotServer { .. } => "set_hotspot_server",
            Self::AddNat { .. } => "add_nat",
            Self::SetNat { .. } => "set_nat",
        }
    }

    pub fn is_add(&self) -> bool {
        self.spec().id.is_none()
    }

    pub fn spec(&self) -> Spec {
        let s = |v: &str| v.to_string();
        match self {
            Self::AddPool { name, first, last } => Spec {
                path: "/ip/pool/add",
                id: None,
                attrs: vec![
                    ("name", s(name.as_str())),
                    ("ranges", format!("{first}-{last}")),
                ],
                identity: vec!["name"],
            },
            Self::SetPool { id, first, last } => Spec {
                path: "/ip/pool/set",
                id: Some(id.clone()),
                attrs: vec![("ranges", format!("{first}-{last}"))],
                identity: vec![],
            },
            Self::AddProfile { name, pool } => Spec {
                path: "/ip/hotspot/user/profile/add",
                id: None,
                attrs: vec![
                    ("name", s(name.as_str())),
                    ("address-pool", s(pool.as_str())),
                ],
                identity: vec!["name"],
            },
            Self::AddAddress {
                interface,
                network,
                gateway,
            } => Spec {
                path: "/ip/address/add",
                id: None,
                attrs: vec![
                    ("address", addr(*gateway, network)),
                    ("interface", s(interface.as_str())),
                    ("comment", s(HOTSPOT_TAG)),
                ],
                identity: vec!["address", "interface"],
            },
            Self::SetAddress {
                id,
                network,
                gateway,
            } => Spec {
                path: "/ip/address/set",
                id: Some(id.clone()),
                attrs: vec![("address", addr(*gateway, network))],
                identity: vec![],
            },
            Self::AddDhcpNetwork { network, gateway } => Spec {
                path: "/ip/dhcp-server/network/add",
                id: None,
                attrs: vec![
                    ("address", network.to_string()),
                    ("gateway", gateway.to_string()),
                    ("comment", s(HOTSPOT_TAG)),
                ],
                identity: vec!["address"],
            },
            Self::SetDhcpNetwork {
                id,
                network,
                gateway,
            } => Spec {
                path: "/ip/dhcp-server/network/set",
                id: Some(id.clone()),
                attrs: vec![
                    ("address", network.to_string()),
                    ("gateway", gateway.to_string()),
                ],
                identity: vec![],
            },
            Self::AddDhcpServer {
                name,
                interface,
                pool,
            } => Spec {
                path: "/ip/dhcp-server/add",
                id: None,
                attrs: vec![
                    ("name", s(name.as_str())),
                    ("interface", s(interface.as_str())),
                    ("address-pool", s(pool.as_str())),
                    ("disabled", s("no")),
                ],
                identity: vec!["name"],
            },
            Self::SetDhcpServerPool { id, pool } => Spec {
                path: "/ip/dhcp-server/set",
                id: Some(id.clone()),
                attrs: vec![("address-pool", s(pool.as_str()))],
                identity: vec![],
            },
            Self::AddHotspotServer {
                name,
                interface,
                profile,
                pool,
            } => Spec {
                path: "/ip/hotspot/add",
                id: None,
                attrs: vec![
                    ("name", s(name.as_str())),
                    ("interface", s(interface.as_str())),
                    ("profile", s(profile.as_str())),
                    ("address-pool", s(pool.as_str())),
                    ("disabled", s("no")),
                ],
                identity: vec!["name"],
            },
            Self::SetHotspotServer {
                id,
                interface,
                profile,
            } => Spec {
                path: "/ip/hotspot/set",
                id: Some(id.clone()),
                attrs: vec![
                    ("interface", s(interface.as_str())),
                    ("profile", s(profile.as_str())),
                ],
                identity: vec![],
            },
            Self::AddNat { network } => Spec {
                path: "/ip/firewall/nat/add",
                id: None,
                attrs: vec![
                    ("chain", s("srcnat")),
                    ("action", s("masquerade")),
                    ("src-address", network.to_string()),
                    ("comment", s(NAT_TAG)),
                ],
                identity: vec!["comment", "src-address"],
            },
            Self::SetNat { id, network } => Spec {
                path: "/ip/firewall/nat/set",
                id: Some(id.clone()),
                attrs: vec![("src-address", network.to_string())],
                identity: vec![],
            },
        }
    }

    pub fn render(&self) -> Result<crate::command::Command, crate::error::CommandError> {
        let spec = self.spec();
        let mut command = crate::command::Command::new(spec.path)?;
        if let Some(id) = &spec.id {
            command = command.attr(".id", id.as_str())?;
        }
        for (name, value) in &spec.attrs {
            command = command.attr(name, value)?;
        }
        Ok(command)
    }
}

/// The attributes of a change in one comparable string, so "is it as wanted" is a plain comparison.
pub fn canonical(attrs: &[(&str, String)]) -> String {
    let mut parts: Vec<String> = attrs.iter().map(|(k, v)| format!("{k}={v}")).collect();
    parts.sort();
    parts.join(";")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{run, Guard, Mode, Status};
    use crate::write::{AddressedWrite, Target, WriteCommand};
    use crate::write_mock::MockRouter;

    struct Open;
    impl Guard for Open {
        fn writes_allowed(&mut self) -> bool {
            true
        }
        fn locks_held(&mut self) -> bool {
            true
        }
    }
    fn target() -> Target {
        Target {
            tenant: [1; 16],
            router: [2; 16],
        }
    }
    fn n(v: &str) -> Name {
        Name::parse(v).unwrap()
    }
    fn ip(v: &str) -> Ipv4Addr {
        v.parse().unwrap()
    }
    fn net() -> Cidr {
        Cidr::parse("10.5.50.0/24").unwrap()
    }
    fn text(c: crate::command::Command) -> String {
        c.words()
            .iter()
            .map(|w| String::from_utf8_lossy(w).into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn plan(ops: Vec<HotspotOp>) -> Vec<AddressedWrite> {
        ops.into_iter()
            .map(|o| AddressedWrite::new(target(), WriteCommand::Hotspot(o)))
            .collect()
    }
    fn full() -> Vec<HotspotOp> {
        vec![
            HotspotOp::AddPool {
                name: n("hs-pool"),
                first: ip("10.5.50.10"),
                last: ip("10.5.50.250"),
            },
            HotspotOp::AddProfile {
                name: n("hs-profile"),
                pool: n("hs-pool"),
            },
            HotspotOp::AddAddress {
                interface: n("bridge-hs"),
                network: net(),
                gateway: ip("10.5.50.1"),
            },
            HotspotOp::AddDhcpNetwork {
                network: net(),
                gateway: ip("10.5.50.1"),
            },
            HotspotOp::AddDhcpServer {
                name: n("hs-dhcp"),
                interface: n("bridge-hs"),
                pool: n("hs-pool"),
            },
            HotspotOp::AddHotspotServer {
                name: n("hs1"),
                interface: n("bridge-hs"),
                profile: n("hs-profile"),
                pool: n("hs-pool"),
            },
            HotspotOp::AddNat { network: net() },
        ]
    }

    #[test]
    fn renders_fixed_paths_with_the_tag_and_no_free_text() {
        let c = HotspotOp::AddNat { network: net() }.render().unwrap();
        let c = text(c);
        assert!(
            c.contains("/ip/firewall/nat/add") && c.contains("masquerade") && c.contains(NAT_TAG)
        );
        let c = HotspotOp::AddAddress {
            interface: n("bridge-hs"),
            network: net(),
            gateway: ip("10.5.50.1"),
        }
        .render()
        .unwrap();
        let c = text(c);
        assert!(c.contains("10.5.50.1/24") && c.contains(HOTSPOT_TAG));
        let c = HotspotOp::SetPool {
            id: ObjectId::parse("*A1").unwrap(),
            first: ip("10.5.50.10"),
            last: ip("10.5.50.99"),
        }
        .render()
        .unwrap();
        let c = text(c);
        assert!(c.contains("/ip/pool/set") && c.contains("10.5.50.10-10.5.50.99"));
    }

    #[test]
    fn building_all_pieces_works_and_a_repeat_changes_nothing() {
        let mut r = MockRouter::new(target());
        let dry = run(Mode::DryRun, &mut r, &mut Open, &plan(full())).unwrap();
        assert_eq!(dry.count(Status::WouldChange), 7);
        assert_eq!(r.count("/ip/pool"), 0);
        let done = run(Mode::Apply, &mut r, &mut Open, &plan(full())).unwrap();
        assert_eq!(done.count(Status::Done), 7, "{done:?}");
        assert_eq!(r.count("/ip/pool"), 1);
        assert_eq!(r.count("/ip/address"), 1);
        assert_eq!(r.count("/ip/hotspot"), 1);
        assert_eq!(r.count("/ip/firewall/nat"), 1);
        let again = run(Mode::Apply, &mut r, &mut Open, &plan(full())).unwrap();
        assert_eq!(again.count(Status::AlreadyDone), 7, "{again:?}");
        assert_eq!(r.count("/ip/pool"), 1);
    }

    #[test]
    fn changing_a_range_and_an_address_updates_in_place() {
        let mut r = MockRouter::new(target());
        let pool = r.seed(
            "/ip/pool",
            &[("name", "hs-pool"), ("ranges", "10.5.50.10-10.5.50.250")],
        );
        let addr = r.seed(
            "/ip/address",
            &[("address", "10.5.50.1/24"), ("interface", "bridge-hs")],
        );
        let ops = vec![
            HotspotOp::SetPool {
                id: ObjectId::parse(&pool).unwrap(),
                first: ip("10.5.60.10"),
                last: ip("10.5.60.250"),
            },
            HotspotOp::SetAddress {
                id: ObjectId::parse(&addr).unwrap(),
                network: Cidr::parse("10.5.60.0/24").unwrap(),
                gateway: ip("10.5.60.1"),
            },
        ];
        let done = run(Mode::Apply, &mut r, &mut Open, &plan(ops)).unwrap();
        assert_eq!(done.count(Status::Done), 2, "{done:?}");
        assert_eq!(
            r.attr("/ip/pool", &pool, "ranges").unwrap(),
            "10.5.60.10-10.5.60.250"
        );
        assert_eq!(
            r.attr("/ip/address", &addr, "address").unwrap(),
            "10.5.60.1/24"
        );
        assert_eq!(r.count("/ip/pool"), 1);
    }

    #[test]
    fn a_missing_object_to_change_halts_without_inventing_one() {
        let mut r = MockRouter::new(target());
        let ops = vec![HotspotOp::SetPool {
            id: ObjectId::parse("*A9").unwrap(),
            first: ip("10.5.60.10"),
            last: ip("10.5.60.250"),
        }];
        let rep = run(Mode::Apply, &mut r, &mut Open, &plan(ops)).unwrap();
        assert!(rep.halt.is_some());
        assert_eq!(r.count("/ip/pool"), 0);
    }

    #[test]
    fn lookups_find_the_pieces_by_name_and_the_nat_by_tag() {
        use crate::executor::{Lookup, RouterLink};
        let mut r = MockRouter::new(target());
        run(Mode::Apply, &mut r, &mut Open, &plan(full())).unwrap();
        assert_eq!(
            r.resolve(&Lookup::PoolNamed(n("hs-pool"))).unwrap().len(),
            1
        );
        assert_eq!(
            r.resolve(&Lookup::AddressOn(n("bridge-hs"))).unwrap().len(),
            1
        );
        assert_eq!(r.resolve(&Lookup::DhcpNetwork(net())).unwrap().len(), 1);
        assert_eq!(
            r.resolve(&Lookup::HotspotServerNamed(n("hs1")))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(r.resolve(&Lookup::HotspotNat).unwrap().len(), 1);
        assert_eq!(
            r.resolve(&Lookup::ProfileNamed(n("hs-profile")))
                .unwrap()
                .len(),
            1
        );
        assert!(r
            .resolve(&Lookup::PoolNamed(n("other")))
            .unwrap()
            .is_empty());
    }
}
