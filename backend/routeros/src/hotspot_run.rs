//! Turns an approved `hotspot_plan::Plan` into typed router commands and runs it through the executor.
//! Nothing here opens a connection: it works on whatever `RouterLink` it is given (the mock, until the lab review).
//!
//! * A plan with a blocker never runs.
//! * Objects to change are found by name or tag; none or several found means the run stops before any write.
//! * The executor checks the router after each step, stops at the first failure and never retries.

use crate::executor::{run, Guard, LinkError, Lookup, Mode, PlanError, Report, RouterLink};
use crate::hotspot_ops::HotspotOp;
use crate::hotspot_plan::{Action, Blocker, Piece, Plan, Snapshot, Wanted};
use crate::write::{AddressedWrite, Name, ObjectId, Target, WriteCommand};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RunError {
    #[error("the plan has a blocker and cannot run")]
    Blocked(Vec<Blocker>),
    #[error("the plan has nothing to do")]
    Empty,
    #[error("a name in the wanted setup is not valid")]
    BadName,
    #[error("an object to change was not found on the router")]
    NotFound(Piece),
    #[error("several objects match; a person should look at the router")]
    Ambiguous(Piece),
    #[error("the router could not be read")]
    Unreadable,
    #[error(transparent)]
    Plan(#[from] PlanError),
}

impl From<LinkError> for RunError {
    fn from(_: LinkError) -> Self {
        Self::Unreadable
    }
}

fn name(v: &str) -> Result<Name, RunError> {
    Name::parse(v).map_err(|_| RunError::BadName)
}

fn only(link: &mut dyn RouterLink, what: &Lookup, piece: Piece) -> Result<ObjectId, RunError> {
    let mut found = link.resolve(what)?;
    match found.len() {
        0 => Err(RunError::NotFound(piece)),
        1 => Ok(found.remove(0)),
        _ => Err(RunError::Ambiguous(piece)),
    }
}

/// The commands for a plan, in the plan's order. Reads the router to find the objects to change.
pub fn commands_for(
    plan: &Plan,
    snapshot: &Snapshot,
    wanted: &Wanted,
    link: &mut dyn RouterLink,
) -> Result<Vec<WriteCommand>, RunError> {
    if !plan.blockers.is_empty() {
        return Err(RunError::Blocked(plan.blockers.clone()));
    }
    if plan.items.is_empty() {
        return Err(RunError::Empty);
    }
    let interface = name(&wanted.interface)?;
    let server = name(&wanted.server)?;
    let profile = name(&wanted.profile)?;
    let pool = name(&wanted.pool)?;
    let dhcp = name(&format!("{}-dhcp", wanted.server))?;
    let mut out = Vec::new();
    for item in &plan.items {
        let op = match (item.piece, item.action) {
            (Piece::Pool, Action::Add) => HotspotOp::AddPool {
                name: pool.clone(),
                first: wanted.pool_first,
                last: wanted.pool_last,
            },
            (Piece::Pool, Action::Change) => HotspotOp::SetPool {
                id: only(link, &Lookup::PoolNamed(pool.clone()), item.piece)?,
                first: wanted.pool_first,
                last: wanted.pool_last,
            },
            (Piece::Profile, Action::Add) => HotspotOp::AddProfile {
                name: profile.clone(),
                pool: pool.clone(),
            },
            (Piece::Profile, Action::Change) => {
                let id = only(link, &Lookup::ProfileNamed(profile.clone()), item.piece)?;
                out.push(WriteCommand::SetProfilePool {
                    id,
                    pool: pool.clone(),
                });
                continue;
            }
            (Piece::Address, Action::Add) => HotspotOp::AddAddress {
                interface: interface.clone(),
                network: wanted.network,
                gateway: wanted.gateway,
            },
            (Piece::Address, Action::Change) => HotspotOp::SetAddress {
                id: only(link, &Lookup::AddressOn(interface.clone()), item.piece)?,
                network: wanted.network,
                gateway: wanted.gateway,
            },
            (Piece::DhcpNetwork, Action::Add) => HotspotOp::AddDhcpNetwork {
                network: wanted.network,
                gateway: wanted.gateway,
            },
            (Piece::DhcpNetwork, Action::Change) => {
                // Only one network on the router is the hotspot's; with several, a person decides.
                if snapshot.dhcp_networks.len() != 1 {
                    return Err(RunError::Ambiguous(item.piece));
                }
                HotspotOp::SetDhcpNetwork {
                    id: only(
                        link,
                        &Lookup::DhcpNetwork(snapshot.dhcp_networks[0]),
                        item.piece,
                    )?,
                    network: wanted.network,
                    gateway: wanted.gateway,
                }
            }
            (Piece::DhcpServer, Action::Add) => HotspotOp::AddDhcpServer {
                name: dhcp.clone(),
                interface: interface.clone(),
                pool: pool.clone(),
            },
            (Piece::DhcpServer, Action::Change) => HotspotOp::SetDhcpServerPool {
                id: only(link, &Lookup::DhcpServerOn(interface.clone()), item.piece)?,
                pool: pool.clone(),
            },
            (Piece::HotspotServer, Action::Add) => HotspotOp::AddHotspotServer {
                name: server.clone(),
                interface: interface.clone(),
                profile: profile.clone(),
                pool: pool.clone(),
            },
            (Piece::HotspotServer, Action::Change) => HotspotOp::SetHotspotServer {
                id: only(
                    link,
                    &Lookup::HotspotServerNamed(server.clone()),
                    item.piece,
                )?,
                interface: interface.clone(),
                profile: profile.clone(),
            },
            (Piece::Nat, Action::Add) => HotspotOp::AddNat {
                network: wanted.network,
            },
            (Piece::Nat, Action::Change) => HotspotOp::SetNat {
                id: only(link, &Lookup::HotspotNat, item.piece)?,
                network: wanted.network,
            },
        };
        out.push(WriteCommand::Hotspot(op));
    }
    Ok(out)
}

/// Run an approved plan. `Mode::DryRun` shows what would change and writes nothing.
pub fn run_plan(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    target: Target,
    plan: &Plan,
    snapshot: &Snapshot,
    wanted: &Wanted,
) -> Result<Report, RunError> {
    let commands = commands_for(plan, snapshot, wanted, link)?;
    let addressed: Vec<AddressedWrite> = commands
        .into_iter()
        .map(|c| AddressedWrite::new(target, c))
        .collect();
    Ok(run(mode, link, guard, &addressed)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{Halt, Status};
    use crate::hotspot_plan::{plan_change_ip, plan_repair, Cidr, Management};
    use crate::write_mock::{Fault, MockRouter};
    use std::net::Ipv4Addr;

    struct Guarded {
        writes: bool,
        locks_after: usize,
        checks: usize,
    }
    impl Guard for Guarded {
        fn writes_allowed(&mut self) -> bool {
            self.writes
        }
        fn locks_held(&mut self) -> bool {
            self.checks += 1;
            self.checks <= self.locks_after
        }
    }
    fn open() -> Guarded {
        Guarded {
            writes: true,
            locks_after: usize::MAX,
            checks: 0,
        }
    }
    fn target() -> Target {
        Target {
            tenant: [1; 16],
            router: [2; 16],
        }
    }
    fn ip(v: &str) -> Ipv4Addr {
        v.parse().unwrap()
    }
    fn wanted(net: &str, gw: &str, first: &str, last: &str) -> Wanted {
        Wanted {
            interface: "bridge-hs".into(),
            server: "hs1".into(),
            profile: "hs-profile".into(),
            pool: "hs-pool".into(),
            network: Cidr::parse(net).unwrap(),
            gateway: ip(gw),
            pool_first: ip(first),
            pool_last: ip(last),
        }
    }
    fn w50() -> Wanted {
        wanted("10.5.50.0/24", "10.5.50.1", "10.5.50.10", "10.5.50.250")
    }
    fn w60() -> Wanted {
        wanted("10.5.60.0/24", "10.5.60.1", "10.5.60.10", "10.5.60.250")
    }
    fn mgmt() -> Management {
        Management {
            interface: "ether1".into(),
            address: ip("192.168.88.1"),
        }
    }
    /// A router with a complete 10.5.50.0/24 hotspot and two guests online.
    fn built() -> MockRouter {
        let mut r = MockRouter::new(target());
        r.seed(
            "/ip/pool",
            &[("name", "hs-pool"), ("ranges", "10.5.50.10-10.5.50.250")],
        );
        r.add_profile("*E1", "hs-pool");
        r.name("*E1", "hs-profile");
        r.seed(
            "/ip/address",
            &[("address", "10.5.50.1/24"), ("interface", "bridge-hs")],
        );
        r.seed(
            "/ip/dhcp-server/network",
            &[("address", "10.5.50.0/24"), ("gateway", "10.5.50.1")],
        );
        r.seed(
            "/ip/dhcp-server",
            &[
                ("name", "hs1-dhcp"),
                ("interface", "bridge-hs"),
                ("address-pool", "hs-pool"),
            ],
        );
        r.seed(
            "/ip/hotspot",
            &[
                ("name", "hs1"),
                ("interface", "bridge-hs"),
                ("profile", "hs-profile"),
            ],
        );
        r.seed(
            "/ip/firewall/nat",
            &[
                ("comment", "stemic-hotspot-nat"),
                ("src-address", "10.5.50.0/24"),
            ],
        );
        r.add_session("*11");
        r.add_session("*12");
        r
    }

    fn change_plan(r: &MockRouter) -> (Plan, Snapshot) {
        let snap = r.hotspot_snapshot();
        let plan = plan_change_ip(&snap, &w60(), &mgmt(), &[]);
        (plan, snap)
    }

    #[test]
    fn a_complete_hotspot_needs_no_repair() {
        let r = built();
        let snap = r.hotspot_snapshot();
        let plan = plan_repair(&snap, &w50(), &mgmt());
        assert!(plan.is_empty(), "{plan:?}");
    }

    #[test]
    fn repair_adds_only_what_is_missing() {
        let mut r = MockRouter::new(target());
        r.seed(
            "/ip/pool",
            &[("name", "hs-pool"), ("ranges", "10.5.50.10-10.5.50.250")],
        );
        r.seed(
            "/ip/address",
            &[("address", "10.5.50.1/24"), ("interface", "bridge-hs")],
        );
        let snap = r.hotspot_snapshot();
        let plan = plan_repair(&snap, &w50(), &mgmt());
        assert!(
            !plan.items.is_empty() && plan.blockers.is_empty(),
            "{plan:?}"
        );
        let rep = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w50(),
        )
        .unwrap();
        assert!(rep.halt.is_none(), "{rep:?}");
        assert_eq!(r.count("/ip/pool"), 1);
        assert_eq!(r.count("/ip/address"), 1);
        assert_eq!(r.count("/ip/hotspot"), 1);
        assert_eq!(r.count("/ip/firewall/nat"), 1);
        assert!(plan_repair(&r.hotspot_snapshot(), &w50(), &mgmt()).is_empty());
    }

    #[test]
    fn change_ip_moves_every_piece_and_leaves_nothing_on_the_old_range() {
        let mut r = built();
        let (plan, snap) = change_plan(&r);
        assert!(plan.disconnects_guests());
        let dry = run_plan(
            Mode::DryRun,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert_eq!(dry.count(Status::WouldChange), 4);
        assert_eq!(r.hotspot_snapshot(), snap, "dry run changed the router");
        let done = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert!(done.halt.is_none(), "{done:?}");
        let after = r.hotspot_snapshot();
        assert!(plan_change_ip(&after, &w60(), &mgmt(), &[]).is_empty());
        assert_eq!(after.addresses.len(), 1);
        assert_eq!(after.pools.len(), 1);
        assert_eq!(after.nat_rules.len(), 1);
        assert_eq!(
            after.dhcp_networks,
            vec![Cidr::parse("10.5.60.0/24").unwrap()]
        );
    }

    #[test]
    fn blocked_and_empty_plans_never_run() {
        let mut r = built();
        let snap = r.hotspot_snapshot();
        let mut w = w60();
        w.interface = "ether1".into();
        let plan = plan_change_ip(&snap, &w, &mgmt(), &[]);
        assert!(!plan.blockers.is_empty());
        let err =
            run_plan(Mode::Apply, &mut r, &mut open(), target(), &plan, &snap, &w).unwrap_err();
        assert!(matches!(err, RunError::Blocked(_)));
        assert_eq!(r.hotspot_snapshot(), snap);
        let empty = plan_repair(&snap, &w50(), &mgmt());
        let err = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &empty,
            &snap,
            &w50(),
        )
        .unwrap_err();
        assert_eq!(err, RunError::Empty);
    }

    #[test]
    fn writes_off_or_locks_lost_stop_before_or_between_steps() {
        let mut r = built();
        let (plan, snap) = change_plan(&r);
        let mut off = Guarded {
            writes: false,
            locks_after: usize::MAX,
            checks: 0,
        };
        let rep = run_plan(
            Mode::Apply,
            &mut r,
            &mut off,
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert_eq!(rep.halt, Some(Halt::WritesOff));
        assert_eq!(r.hotspot_snapshot(), snap);
        let mut lost = Guarded {
            writes: true,
            locks_after: 1,
            checks: 0,
        };
        let rep = run_plan(
            Mode::Apply,
            &mut r,
            &mut lost,
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert_eq!(rep.halt, Some(Halt::LocksLost));
        assert_ne!(
            r.hotspot_snapshot(),
            snap,
            "first step should have happened"
        );
        assert!(!plan_change_ip(&r.hotspot_snapshot(), &w60(), &mgmt(), &[]).is_empty());
    }

    #[test]
    fn a_refusal_stops_the_run_and_it_is_not_retried() {
        let mut r = built();
        let (plan, snap) = change_plan(&r);
        r.fail_next(Fault::Trap("failure: busy"));
        let rep = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert_eq!(rep.halt, Some(Halt::Refused));
        assert_eq!(r.hotspot_snapshot(), snap);
    }

    #[test]
    fn no_answer_is_judged_by_reading_the_router() {
        let mut r = built();
        let (plan, snap) = change_plan(&r);
        r.fail_next(Fault::TimeoutNothingApplied);
        let rep = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert_eq!(rep.halt, Some(Halt::NoAnswerNotApplied));
        assert_eq!(r.hotspot_snapshot(), snap);

        let mut r = built();
        r.fail_next(Fault::TimeoutAfterApplying);
        let rep = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap();
        assert!(rep.halt.is_none(), "{rep:?}");
        assert!(plan_change_ip(&r.hotspot_snapshot(), &w60(), &mgmt(), &[]).is_empty());
    }

    #[test]
    fn a_router_that_cannot_be_read_stops_before_any_write() {
        let mut r = built();
        let (plan, snap) = change_plan(&r);
        r.fail_reads(true);
        let res = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        );
        match res {
            Err(RunError::Unreadable) => {}
            Ok(rep) => assert_eq!(rep.halt, Some(Halt::ReadFailed), "{rep:?}"),
            Err(e) => panic!("{e:?}"),
        }
        r.fail_reads(false);
        assert_eq!(r.hotspot_snapshot(), snap);
    }

    #[test]
    fn several_matching_objects_stop_the_run_before_any_write() {
        let mut r = built();
        r.seed(
            "/ip/pool",
            &[("name", "hs-pool"), ("ranges", "10.9.9.10-10.9.9.20")],
        );
        let (plan, snap) = change_plan(&r);
        let before = r.hotspot_snapshot();
        let err = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            target(),
            &plan,
            &snap,
            &w60(),
        )
        .unwrap_err();
        assert!(
            matches!(err, RunError::Ambiguous(_) | RunError::NotFound(_)),
            "{err:?}"
        );
        assert_eq!(r.hotspot_snapshot(), before);
    }

    #[test]
    fn a_plan_for_another_router_is_refused() {
        let mut r = built();
        let (plan, snap) = change_plan(&r);
        let other = Target {
            tenant: [1; 16],
            router: [3; 16],
        };
        let res = run_plan(
            Mode::Apply,
            &mut r,
            &mut open(),
            other,
            &plan,
            &snap,
            &w60(),
        );
        assert!(res.is_err() || res.unwrap().halt.is_some());
        assert_eq!(r.hotspot_snapshot(), snap);
    }
}
