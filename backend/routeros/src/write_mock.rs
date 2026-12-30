//! An in-memory router for testing writes. It applies the commands that [`crate::write`] renders, keeps a log, and
//! can be told to fail, time out, or apply a change and then never answer (the case that matters most: the change
//! happened but the caller cannot know). No network, no credentials; it is only a model for tests.
//!
//! The log records the kind of change and the outcome only, never ids, names or values.

use crate::command::Command;
use crate::write::{AddressedWrite, Target, WriteError};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What the router does with the next command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Refuses with an error message and changes nothing.
    Trap(&'static str),
    /// Never answers and changes nothing.
    TimeoutNothingApplied,
    /// Applies the change, then never answers. The caller sees a timeout.
    TimeoutAfterApplying,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Applied,
    Trap(String),
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub kind: &'static str,
    /// What the router did, whether or not the caller heard.
    pub changed: bool,
    pub outcome: Outcome,
}

/// A generic router object (pool, address, DHCP, hotspot server, NAT rule) for the hotspot changes.
#[derive(Debug, Clone)]
struct MockObj {
    id: String,
    base: String,
    attrs: BTreeMap<String, String>,
}

/// Attributes that identify an object of each kind, so adding the same thing twice is refused as a router would.
fn identity_of(base: &str) -> &'static [&'static str] {
    match base {
        "/ip/pool" | "/ip/dhcp-server" | "/ip/hotspot" => &["name"],
        "/ip/address" => &["address", "interface"],
        "/ip/dhcp-server/network" => &["address"],
        "/ip/firewall/nat" => &["comment", "src-address"],
        _ => &[],
    }
}

#[derive(Debug)]
pub struct MockRouter {
    target: Target,
    sessions: BTreeSet<String>,
    users: BTreeMap<String, bool>,
    queues: BTreeMap<String, (u64, u64)>,
    wifi: BTreeMap<String, String>,
    hidden: BTreeMap<String, bool>,
    profiles: BTreeMap<String, String>,
    servers: BTreeMap<String, String>,
    anti_hotspot: BTreeMap<String, String>,
    next_id: u32,
    objs: Vec<MockObj>,
    faults: VecDeque<Option<Fault>>,
    reads_fail: bool,
    names: BTreeMap<String, String>,
    log: Vec<LogEntry>,
}

impl MockRouter {
    pub fn new(target: Target) -> Self {
        Self {
            target,
            sessions: BTreeSet::new(),
            users: BTreeMap::new(),
            queues: BTreeMap::new(),
            wifi: BTreeMap::new(),
            hidden: BTreeMap::new(),
            profiles: BTreeMap::new(),
            servers: BTreeMap::new(),
            anti_hotspot: BTreeMap::new(),
            next_id: 0x100,
            objs: Vec::new(),
            faults: VecDeque::new(),
            reads_fail: false,
            names: BTreeMap::new(),
            log: Vec::new(),
        }
    }

    pub fn target(&self) -> Target {
        self.target
    }
    pub fn add_session(&mut self, id: &str) {
        self.sessions.insert(id.into());
    }
    pub fn add_user(&mut self, id: &str, disabled: bool) {
        self.users.insert(id.into(), disabled);
    }
    pub fn add_queue(&mut self, id: &str, upload: u64, download: u64) {
        self.queues.insert(id.into(), (upload, download));
    }
    pub fn add_wifi(&mut self, id: &str, ssid: &str) {
        self.wifi.insert(id.into(), ssid.into());
    }

    pub fn add_profile(&mut self, id: &str, pool: &str) {
        self.profiles.insert(id.into(), pool.into());
    }
    pub fn add_hotspot_server(&mut self, name: &str, pool: &str) {
        self.servers.insert(name.into(), pool.into());
    }
    pub fn ssid_hidden(&self, id: &str) -> Option<bool> {
        self.hidden.get(id).copied()
    }
    pub fn profile_pool(&self, id: &str) -> Option<&str> {
        self.profiles.get(id).map(String::as_str)
    }
    pub fn anti_hotspot_rules(&self) -> usize {
        self.anti_hotspot.len()
    }
    /// Put a generic object on the router, as if it was already there. `base` is the path without `/add`,
    /// for example `/ip/pool`. Returns its id.
    pub fn seed(&mut self, base: &str, attrs: &[(&str, &str)]) -> String {
        let id = format!("*{:X}", self.next_id);
        self.next_id += 1;
        self.objs.push(MockObj {
            id: id.clone(),
            base: base.into(),
            attrs: attrs
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
        });
        id
    }
    /// What a read of the hotspot pieces would show, in the form the planner takes.
    pub fn hotspot_snapshot(&self) -> crate::hotspot_plan::Snapshot {
        use crate::hotspot_plan::Cidr;
        let get = |o: &MockObj, k: &str| o.attrs.get(k).cloned().unwrap_or_default();
        let mut snap = crate::hotspot_plan::Snapshot::default();
        for o in self.objs.iter() {
            match o.base.as_str() {
                "/ip/pool" => {
                    if let Some((a, b)) = get(o, "ranges").split_once('-') {
                        if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                            snap.pools.push((get(o, "name"), a, b));
                        }
                    }
                }
                "/ip/address" => {
                    let text = get(o, "address");
                    if let Some((ip, prefix)) = text.split_once('/') {
                        if let (Ok(ip), Ok(prefix)) =
                            (ip.parse::<std::net::Ipv4Addr>(), prefix.parse::<u32>())
                        {
                            let mask = if prefix == 0 {
                                0
                            } else {
                                u32::MAX << (32 - prefix)
                            };
                            let net = std::net::Ipv4Addr::from(u32::from(ip) & mask);
                            if let Ok(c) = Cidr::parse(&format!("{net}/{prefix}")) {
                                snap.addresses.push((get(o, "interface"), c, ip));
                            }
                        }
                    }
                }
                "/ip/dhcp-server/network" => {
                    if let Ok(c) = Cidr::parse(&get(o, "address")) {
                        snap.dhcp_networks.push(c);
                    }
                }
                "/ip/dhcp-server" => snap
                    .dhcp_servers
                    .push((get(o, "interface"), get(o, "address-pool"))),
                "/ip/hotspot" => snap.hotspot_servers.push((
                    get(o, "name"),
                    get(o, "interface"),
                    get(o, "profile"),
                )),
                "/ip/firewall/nat" => {
                    if let Ok(c) = Cidr::parse(&get(o, "src-address")) {
                        let tag = o.attrs.get("comment").cloned();
                        snap.nat_rules.push((tag, c));
                    }
                }
                _ => {}
            }
        }
        for (id, pool) in &self.profiles {
            let name = self.names.get(id).cloned().unwrap_or_default();
            snap.profiles
                .push((name, Some(pool.clone()).filter(|p| !p.is_empty())));
        }
        snap.live_sessions = self.sessions.len() as u32;
        snap
    }
    /// The attribute of a generic object, for assertions.
    pub fn attr(&self, base: &str, id: &str, name: &str) -> Option<String> {
        self.objs
            .iter()
            .find(|o| o.base == base && o.id == id)
            .and_then(|o| o.attrs.get(name).cloned())
    }
    pub fn count(&self, base: &str) -> usize {
        self.objs.iter().filter(|o| o.base == base).count()
    }
    /// Give an object a router-side name: the user of a session, or the name of a user, queue or Wi-Fi interface.
    pub fn name(&mut self, id: &str, name: &str) {
        self.names.insert(id.into(), name.into());
    }
    pub fn session_exists(&self, id: &str) -> bool {
        self.sessions.contains(id)
    }
    pub fn user_disabled(&self, id: &str) -> Option<bool> {
        self.users.get(id).copied()
    }
    pub fn queue_limit(&self, id: &str) -> Option<(u64, u64)> {
        self.queues.get(id).copied()
    }
    pub fn ssid(&self, id: &str) -> Option<&str> {
        self.wifi.get(id).map(String::as_str)
    }
    pub fn log(&self) -> &[LogEntry] {
        &self.log
    }

    /// Make every read of the router fail, to test callers that must stop when they cannot see.
    pub fn fail_reads(&mut self, fail: bool) {
        self.reads_fail = fail;
    }
    /// The fault for the next command only; commands after it behave normally.
    pub fn fail_next(&mut self, fault: Fault) {
        self.faults.push_back(Some(fault));
    }
    /// Let `count` commands through normally, then apply the fault to the one after.
    pub fn fail_after(&mut self, count: usize, fault: Fault) {
        self.faults.clear();
        self.faults.extend(std::iter::repeat_n(None, count));
        self.faults.push_back(Some(fault));
    }

    /// Send one change to this router. A change addressed to another router is refused before anything happens.
    pub fn apply(&mut self, write: &AddressedWrite) -> Result<Outcome, WriteError> {
        let command = write.render_for(&self.target)?;
        let fault = self.faults.pop_front().flatten();
        let (changed, outcome) = match fault {
            Some(Fault::Trap(message)) => (false, Outcome::Trap(message.into())),
            Some(Fault::TimeoutNothingApplied) => (false, Outcome::TimedOut),
            Some(Fault::TimeoutAfterApplying) => match self.execute(&command) {
                Ok(()) => (true, Outcome::TimedOut),
                Err(message) => (false, Outcome::Trap(message)),
            },
            None => match self.execute(&command) {
                Ok(()) => (true, Outcome::Applied),
                Err(message) => (false, Outcome::Trap(message)),
            },
        };
        self.log.push(LogEntry {
            kind: write.kind(),
            changed,
            outcome: outcome.clone(),
        });
        Ok(outcome)
    }

    fn execute(&mut self, command: &Command) -> Result<(), String> {
        let words: Vec<String> = command
            .words()
            .iter()
            .map(|w| String::from_utf8_lossy(w).into_owned())
            .collect();
        let attrs: BTreeMap<&str, &str> = words[1..]
            .iter()
            .filter_map(|w| w.strip_prefix('=')?.split_once('='))
            .collect();
        let missing = || "no such item".to_string();
        if words[0] == "/ip/hotspot/user/profile/add" {
            let name = attrs.get("name").ok_or("missing name")?;
            if self.names.values().any(|n| n == name)
                && self
                    .profiles
                    .keys()
                    .any(|k| self.names.get(k) == Some(&(*name).to_string()))
            {
                return Err("already have such entry".into());
            }
            let id = format!("*{:X}", self.next_id);
            self.next_id += 1;
            self.profiles.insert(
                id.clone(),
                attrs.get("address-pool").unwrap_or(&"").to_string(),
            );
            self.names.insert(id, (*name).to_string());
            return Ok(());
        }
        if let Some(base) = words[0]
            .strip_suffix("/add")
            .filter(|b| !identity_of(b).is_empty())
        {
            let new: BTreeMap<String, String> = attrs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            let keys = identity_of(base);
            if self
                .objs
                .iter()
                .any(|o| o.base == base && keys.iter().all(|k| o.attrs.get(*k) == new.get(*k)))
            {
                return Err("already have such entry".into());
            }
            let id = format!("*{:X}", self.next_id);
            self.next_id += 1;
            self.objs.push(MockObj {
                id,
                base: base.into(),
                attrs: new,
            });
            return Ok(());
        }
        if let Some(base) = words[0]
            .strip_suffix("/set")
            .filter(|b| !identity_of(b).is_empty())
        {
            let id = attrs.get(".id").copied().ok_or("missing .id")?;
            let obj = self
                .objs
                .iter_mut()
                .find(|o| o.base == base && o.id == id)
                .ok_or_else(missing)?;
            for (k, v) in &attrs {
                if *k != ".id" {
                    obj.attrs.insert((*k).to_string(), (*v).to_string());
                }
            }
            return Ok(());
        }
        if words[0] == "/ip/firewall/mangle/add" {
            let ok = attrs.get("action") == Some(&"change-ttl")
                && attrs.get("new-ttl") == Some(&"set:1")
                && attrs.get("comment") == Some(&crate::write::ANTI_HOTSPOT_TAG);
            let lan = attrs.get("out-interface-list").ok_or("missing list")?;
            if !ok {
                return Err("unexpected rule".into());
            }
            let id = format!("*{:X}", self.next_id);
            self.next_id += 1;
            self.anti_hotspot.insert(id, (*lan).to_string());
            return Ok(());
        }
        let id = attrs.get(".id").copied().ok_or("missing .id")?;
        match words[0].as_str() {
            "/ip/firewall/mangle/remove" => {
                self.anti_hotspot.remove(id).map(|_| ()).ok_or_else(missing)
            }
            "/ip/hotspot/user/profile/set" => {
                let slot = self.profiles.get_mut(id).ok_or_else(missing)?;
                *slot = attrs.get("address-pool").ok_or("missing pool")?.to_string();
                Ok(())
            }
            "/ip/hotspot/active/remove" => {
                self.sessions.remove(id).then_some(()).ok_or_else(missing)
            }
            "/ip/hotspot/user/set" => {
                let slot = self.users.get_mut(id).ok_or_else(missing)?;
                *slot = attrs.get("disabled") == Some(&"yes");
                Ok(())
            }
            "/queue/simple/set" => {
                let slot = self.queues.get_mut(id).ok_or_else(missing)?;
                let (up, down) = attrs
                    .get("max-limit")
                    .and_then(|v| v.split_once('/'))
                    .and_then(|(u, d)| Some((u.parse().ok()?, d.parse().ok()?)))
                    .ok_or("bad max-limit")?;
                *slot = (up, down);
                Ok(())
            }
            "/interface/wireless/set" | "/interface/wifi/set"
                if attrs.keys().any(|k| k.ends_with("hide-ssid")) =>
            {
                if !self.wifi.contains_key(id) {
                    return Err(missing());
                }
                let value = attrs
                    .get("hide-ssid")
                    .or_else(|| attrs.get("configuration.hide-ssid"))
                    .ok_or("missing value")?;
                self.hidden.insert(id.to_string(), *value == "yes");
                Ok(())
            }
            "/interface/wireless/set" | "/interface/wifi/set" => {
                let slot = self.wifi.get_mut(id).ok_or_else(missing)?;
                let ssid = attrs
                    .get("ssid")
                    .or_else(|| attrs.get("configuration.ssid"))
                    .ok_or("missing ssid")?;
                *slot = (*ssid).to_string();
                Ok(())
            }
            _ => Err("unknown command".into()),
        }
    }
}

impl MockRouter {
    fn find(&self, base: &str, attr: &str, value: &str) -> Vec<crate::write::ObjectId> {
        self.objs
            .iter()
            .filter(|o| o.base == base && o.attrs.get(attr).map(String::as_str) == Some(value))
            .filter_map(|o| crate::write::ObjectId::parse(&o.id).ok())
            .collect()
    }
}

impl crate::executor::RouterLink for MockRouter {
    fn resolve(
        &mut self,
        what: &crate::executor::Lookup,
    ) -> Result<Vec<crate::write::ObjectId>, crate::executor::LinkError> {
        use crate::executor::Lookup;
        if self.reads_fail {
            return Err(crate::executor::LinkError);
        }
        match what {
            Lookup::HotspotProfiles => {
                return Ok(self
                    .profiles
                    .keys()
                    .filter_map(|i| crate::write::ObjectId::parse(i).ok())
                    .collect())
            }
            Lookup::AntiHotspotRules => {
                return Ok(self
                    .anti_hotspot
                    .keys()
                    .filter_map(|i| crate::write::ObjectId::parse(i).ok())
                    .collect())
            }
            Lookup::ProfileNamed(n) => {
                return Ok(self
                    .profiles
                    .keys()
                    .filter(|k| self.names.get(*k).map(String::as_str) == Some(n.as_str()))
                    .filter_map(|i| crate::write::ObjectId::parse(i).ok())
                    .collect())
            }
            Lookup::PoolNamed(n) => return Ok(self.find("/ip/pool", "name", n.as_str())),
            Lookup::AddressOn(n) => return Ok(self.find("/ip/address", "interface", n.as_str())),
            Lookup::DhcpNetwork(c) => {
                return Ok(self.find("/ip/dhcp-server/network", "address", &c.to_string()))
            }
            Lookup::DhcpServerOn(n) => {
                return Ok(self.find("/ip/dhcp-server", "interface", n.as_str()))
            }
            Lookup::HotspotServerNamed(n) => {
                return Ok(self.find("/ip/hotspot", "name", n.as_str()))
            }
            Lookup::HotspotNat => {
                return Ok(self.find("/ip/firewall/nat", "comment", crate::hotspot_plan::NAT_TAG))
            }
            _ => {}
        }
        let (ids, name): (Vec<&String>, &str) = match what {
            Lookup::HotspotUser(n) => (self.users.keys().collect(), n.as_str()),
            Lookup::SessionsOf(n) => (self.sessions.iter().collect(), n.as_str()),
            Lookup::Queue(n) => (self.queues.keys().collect(), n.as_str()),
            Lookup::WifiInterface(n) => (self.wifi.keys().collect(), n.as_str()),
            _ => return Ok(Vec::new()),
        };
        Ok(ids
            .into_iter()
            .filter(|id| self.names.get(*id).map(String::as_str) == Some(name))
            .filter_map(|id| crate::write::ObjectId::parse(id).ok())
            .collect())
    }
    fn target(&self) -> Target {
        self.target
    }
    fn hotspot_pool(
        &mut self,
        server: &crate::write::Name,
    ) -> Result<Option<crate::write::Name>, crate::executor::LinkError> {
        if self.reads_fail {
            return Err(crate::executor::LinkError);
        }
        Ok(self
            .servers
            .get(server.as_str())
            .and_then(|p| crate::write::Name::parse(p).ok()))
    }
    fn observe(
        &mut self,
        command: &crate::write::WriteCommand,
    ) -> Result<crate::executor::Observed, crate::executor::LinkError> {
        use crate::executor::Observed;
        use crate::write::WriteCommand as W;
        if self.reads_fail {
            return Err(crate::executor::LinkError);
        }
        Ok(match command {
            W::DisconnectSession { id } => Observed::Session(self.sessions.contains(id.as_str())),
            W::SetHotspotUserDisabled { id, .. } => {
                Observed::UserDisabled(self.users.get(id.as_str()).copied())
            }
            W::SetQueueLimit { id, .. } => Observed::Queue(self.queues.get(id.as_str()).copied()),
            W::SetSsid { id, .. } => Observed::Ssid(self.wifi.get(id.as_str()).cloned()),
            W::SetHideSsid { id, .. } => Observed::Hidden(
                self.wifi
                    .contains_key(id.as_str())
                    .then(|| self.hidden.get(id.as_str()).copied().unwrap_or(false)),
            ),
            W::Hotspot(op) => {
                let spec = op.spec();
                match &spec.id {
                    None => {
                        let base = spec.path.strip_suffix("/add").unwrap_or(spec.path);
                        let value =
                            |k: &str| spec.attrs.iter().find(|a| a.0 == k).map(|a| a.1.clone());
                        if base == "/ip/hotspot/user/profile" {
                            let name = value("name");
                            Observed::Exists(
                                self.profiles
                                    .keys()
                                    .any(|k| self.names.get(k) == name.as_ref()),
                            )
                        } else {
                            Observed::Exists(self.objs.iter().any(|o| {
                                o.base == base
                                    && spec
                                        .identity
                                        .iter()
                                        .all(|k| o.attrs.get(*k) == value(k).as_ref())
                            }))
                        }
                    }
                    Some(id) => {
                        let base = spec.path.strip_suffix("/set").unwrap_or(spec.path);
                        Observed::Fields(
                            self.objs
                                .iter()
                                .find(|o| o.base == base && o.id == id.as_str())
                                .map(|o| {
                                    let have: Vec<(&str, String)> = spec
                                        .attrs
                                        .iter()
                                        .map(|(k, _)| {
                                            (*k, o.attrs.get(*k).cloned().unwrap_or_default())
                                        })
                                        .collect();
                                    crate::hotspot_ops::canonical(&have)
                                }),
                        )
                    }
                }
            }
            W::SetProfilePool { id, .. } => {
                Observed::ProfilePool(self.profiles.get(id.as_str()).cloned())
            }
            W::AddAntiHotspotRule { .. } | W::RemoveAntiHotspotRule { .. } => {
                Observed::AntiHotspot(!self.anti_hotspot.is_empty())
            }
        })
    }
    fn send(&mut self, write: &AddressedWrite) -> Result<Outcome, WriteError> {
        self.apply(write)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::capabilities::WifiStack;
    use crate::write::{ObjectId, Rate, Ssid, WriteCommand};

    fn target() -> Target {
        Target {
            tenant: [1; 16],
            router: [2; 16],
        }
    }
    fn id(v: &str) -> ObjectId {
        ObjectId::parse(v).unwrap()
    }
    fn send(router: &mut MockRouter, command: WriteCommand) -> Outcome {
        router
            .apply(&AddressedWrite::new(router.target(), command))
            .unwrap()
    }
    fn router() -> MockRouter {
        let mut r = MockRouter::new(target());
        r.add_session("*1");
        r.add_user("*2", false);
        r.add_queue("*3", 1_000_000, 5_000_000);
        r.add_wifi("*4", "Old");
        r
    }

    #[test]
    fn every_typed_change_lands_and_is_logged_without_values() {
        let mut r = router();
        assert_eq!(
            send(&mut r, WriteCommand::DisconnectSession { id: id("*1") }),
            Outcome::Applied
        );
        assert!(!r.session_exists("*1"));
        send(
            &mut r,
            WriteCommand::SetHotspotUserDisabled {
                id: id("*2"),
                disabled: true,
            },
        );
        assert_eq!(r.user_disabled("*2"), Some(true));
        send(
            &mut r,
            WriteCommand::SetQueueLimit {
                id: id("*3"),
                upload: Rate::bits_per_second(2_000_000).unwrap(),
                download: Rate::bits_per_second(8_000_000).unwrap(),
            },
        );
        assert_eq!(r.queue_limit("*3"), Some((2_000_000, 8_000_000)));
        for stack in [WifiStack::Legacy, WifiStack::Wifi] {
            send(
                &mut r,
                WriteCommand::SetSsid {
                    id: id("*4"),
                    stack,
                    ssid: Ssid::parse("New Name").unwrap(),
                },
            );
            assert_eq!(r.ssid("*4"), Some("New Name"));
            r.add_wifi("*4", "Old");
        }
        assert_eq!(r.log().len(), 5);
        assert!(r
            .log()
            .iter()
            .all(|e| e.changed && e.outcome == Outcome::Applied));
        assert!(!format!("{:?}", r.log()).contains("New Name"));
    }

    #[test]
    fn unknown_objects_are_refused_without_changing_anything() {
        let mut r = router();
        let out = send(&mut r, WriteCommand::DisconnectSession { id: id("*99") });
        assert_eq!(out, Outcome::Trap("no such item".into()));
        assert!(r.session_exists("*1"));
        assert!(!r.log()[0].changed);
    }

    #[test]
    fn faults_cover_refusal_silence_and_change_without_an_answer() {
        let mut r = router();
        r.fail_next(Fault::Trap("failure: not allowed"));
        assert!(matches!(
            send(&mut r, WriteCommand::DisconnectSession { id: id("*1") }),
            Outcome::Trap(_)
        ));
        assert!(r.session_exists("*1"));

        r.fail_next(Fault::TimeoutNothingApplied);
        assert_eq!(
            send(&mut r, WriteCommand::DisconnectSession { id: id("*1") }),
            Outcome::TimedOut
        );
        assert!(r.session_exists("*1"));

        // The dangerous one: the caller saw a timeout, yet the change happened. Only a fresh read tells.
        r.fail_next(Fault::TimeoutAfterApplying);
        assert_eq!(
            send(&mut r, WriteCommand::DisconnectSession { id: id("*1") }),
            Outcome::TimedOut
        );
        assert!(!r.session_exists("*1"));
        assert!(r.log().last().unwrap().changed);

        // Faults apply once; the next command is normal.
        r.add_session("*1");
        assert_eq!(
            send(&mut r, WriteCommand::DisconnectSession { id: id("*1") }),
            Outcome::Applied
        );
    }

    #[test]
    fn a_batch_can_fail_part_way() {
        let mut r = router();
        r.add_session("*5");
        r.add_session("*6");
        r.fail_after(1, Fault::Trap("failure: busy"));
        let outcomes: Vec<_> = ["*1", "*5", "*6"]
            .into_iter()
            .map(|s| send(&mut r, WriteCommand::DisconnectSession { id: id(s) }))
            .collect();
        assert_eq!(outcomes[0], Outcome::Applied);
        assert!(matches!(outcomes[1], Outcome::Trap(_)));
        assert_eq!(outcomes[2], Outcome::Applied);
        assert!(r.session_exists("*5") && !r.session_exists("*1") && !r.session_exists("*6"));
    }

    #[test]
    fn a_change_for_another_router_never_reaches_this_one() {
        let mut r = router();
        let other = Target {
            tenant: [1; 16],
            router: [7; 16],
        };
        let write = AddressedWrite::new(other, WriteCommand::DisconnectSession { id: id("*1") });
        assert_eq!(r.apply(&write).err(), Some(WriteError::WrongTarget));
        assert!(r.session_exists("*1"));
        assert!(r.log().is_empty());
    }
}
