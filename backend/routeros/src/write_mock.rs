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

#[derive(Debug)]
pub struct MockRouter {
    target: Target,
    sessions: BTreeSet<String>,
    users: BTreeMap<String, bool>,
    queues: BTreeMap<String, (u64, u64)>,
    wifi: BTreeMap<String, String>,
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
        let id = attrs.get(".id").copied().ok_or("missing .id")?;
        let missing = || "no such item".to_string();
        match words[0].as_str() {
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

impl crate::executor::RouterLink for MockRouter {
    fn resolve(
        &mut self,
        what: &crate::executor::Lookup,
    ) -> Result<Vec<crate::write::ObjectId>, crate::executor::LinkError> {
        use crate::executor::Lookup;
        if self.reads_fail {
            return Err(crate::executor::LinkError);
        }
        let (ids, name): (Vec<&String>, &str) = match what {
            Lookup::HotspotUser(n) => (self.users.keys().collect(), n.as_str()),
            Lookup::SessionsOf(n) => (self.sessions.iter().collect(), n.as_str()),
            Lookup::Queue(n) => (self.queues.keys().collect(), n.as_str()),
            Lookup::WifiInterface(n) => (self.wifi.keys().collect(), n.as_str()),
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
