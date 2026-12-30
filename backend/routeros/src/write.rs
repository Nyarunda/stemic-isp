//! The only router changes Stemic may ever ask for, as typed values.
//!
//! Nothing here connects to a router. A [`WriteCommand`] holds validated fields and renders to a fixed
//! [`Command`]: the path comes from a fixed list, the router object is an id the router itself reported, and every
//! other field is a number, a flag or a checked name. There is no way to supply a path, a second command, a query
//! or an attribute name. An [`AddressedWrite`] is tied to one tenant and one router and refuses to render for any other.
//!
//! The exact attribute names are written from the RouterOS documentation and have not been checked against a real
//! router. They are verified in the lab before any write is switched on.

use crate::capabilities::WifiStack;
use crate::command::Command;
use crate::error::CommandError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WriteError {
    #[error("not a router object id")]
    BadId,
    #[error("not a valid router object name")]
    BadName,
    #[error("rate must be between 64 kbit/s and 1 Gbit/s")]
    BadRate,
    #[error("the Wi-Fi name must be 1 to 32 plain characters")]
    BadSsid,
    #[error("this router has no Wi-Fi stack Stemic can change")]
    NoWifi,
    #[error("this change is addressed to a different router")]
    WrongTarget,
    #[error(transparent)]
    Command(#[from] CommandError),
}

/// An object id as RouterOS reports it: `*` then 1 to 8 upper-case hex digits (`*1A`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectId(String);

impl ObjectId {
    pub fn parse(value: &str) -> Result<Self, WriteError> {
        let digits = value.strip_prefix('*').ok_or(WriteError::BadId)?;
        let ok = (1..=8).contains(&digits.len())
            && digits
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b));
        if ok {
            Ok(Self(value.to_string()))
        } else {
            Err(WriteError::BadId)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A name the router knows an object by (a hotspot user, a queue, a Wi-Fi interface): 1 to 64 of letters, digits
/// and `. _ - @ :`. Used only to look an object up; never sent as a command word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name(String);

impl Name {
    pub fn parse(value: &str) -> Result<Self, WriteError> {
        let ok = (1..=64).contains(&value.len())
            && value.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@' | b':')
            });
        if ok {
            Ok(Self(value.to_string()))
        } else {
            Err(WriteError::BadName)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A speed in bits per second, within what a customer plan can sensibly be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate(u64);

impl Rate {
    pub const MIN: u64 = 64_000;
    pub const MAX: u64 = 1_000_000_000;
    pub fn get(self) -> u64 {
        self.0
    }
    pub fn bits_per_second(value: u64) -> Result<Self, WriteError> {
        if (Self::MIN..=Self::MAX).contains(&value) {
            Ok(Self(value))
        } else {
            Err(WriteError::BadRate)
        }
    }
}

/// A Wi-Fi network name: 1 to 32 printable ASCII characters, no quotes, slashes, `=` or control characters.
#[derive(Clone, PartialEq, Eq)]
pub struct Ssid(String);

impl Ssid {
    pub fn parse(value: &str) -> Result<Self, WriteError> {
        let ok = (1..=32).contains(&value.len())
            && value.trim() == value
            && value.bytes().all(|b| {
                (0x20..0x7f).contains(&b) && !matches!(b, b'"' | b'\'' | b'\\' | b'/' | b'=' | b'`')
            });
        if ok {
            Ok(Self(value.to_string()))
        } else {
            Err(WriteError::BadSsid)
        }
    }
}

impl Ssid {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Ssid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ssid(..)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteCommand {
    /// End one live hotspot session.
    DisconnectSession { id: ObjectId },
    /// Stop or allow one hotspot user.
    SetHotspotUserDisabled { id: ObjectId, disabled: bool },
    /// Set one simple queue's speed limit.
    SetQueueLimit {
        id: ObjectId,
        upload: Rate,
        download: Rate,
    },
    /// Rename one Wi-Fi network.
    SetSsid {
        id: ObjectId,
        stack: WifiStack,
        ssid: Ssid,
    },
    /// Hide or show one Wi-Fi network's name.
    SetHideSsid {
        id: ObjectId,
        stack: WifiStack,
        hidden: bool,
    },
    /// Point one hotspot user profile at an address pool.
    SetProfilePool { id: ObjectId, pool: Name },
    /// Anti-hotspotting: set the TTL of packets leaving towards customers to 1, so a second router that re-shares
    /// the connection cannot forward them. One fixed rule, tagged so Stemic can find it again.
    AddAntiHotspotRule { lan_list: Name },
    /// Remove one anti-hotspotting rule that Stemic added.
    RemoveAntiHotspotRule { id: ObjectId },
    /// Build or repair a piece of the hotspot.
    Hotspot(crate::hotspot_ops::HotspotOp),
}

/// The tag on every rule Stemic adds, so it never touches a rule it did not make.
pub const ANTI_HOTSPOT_TAG: &str = "stemic-anti-hotspot";

impl WriteCommand {
    /// A fixed name for logs and the audit trail. Never contains a field value.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::DisconnectSession { .. } => "disconnect_session",
            Self::SetHotspotUserDisabled { .. } => "set_hotspot_user_disabled",
            Self::SetQueueLimit { .. } => "set_queue_limit",
            Self::SetSsid { .. } => "set_ssid",
            Self::SetHideSsid { .. } => "set_hide_ssid",
            Self::SetProfilePool { .. } => "set_profile_pool",
            Self::AddAntiHotspotRule { .. } => "add_anti_hotspot_rule",
            Self::RemoveAntiHotspotRule { .. } => "remove_anti_hotspot_rule",
            Self::Hotspot(op) => op.kind(),
        }
    }

    pub fn render(&self) -> Result<Command, WriteError> {
        let command = match self {
            Self::DisconnectSession { id } => {
                Command::new("/ip/hotspot/active/remove")?.attr(".id", id.as_str())?
            }
            Self::SetHotspotUserDisabled { id, disabled } => Command::new("/ip/hotspot/user/set")?
                .attr(".id", id.as_str())?
                .attr("disabled", if *disabled { "yes" } else { "no" })?,
            Self::SetQueueLimit {
                id,
                upload,
                download,
            } => Command::new("/queue/simple/set")?
                .attr(".id", id.as_str())?
                .attr("max-limit", format!("{}/{}", upload.0, download.0))?,
            Self::SetSsid { id, stack, ssid } => match stack {
                WifiStack::Legacy => Command::new("/interface/wireless/set")?
                    .attr(".id", id.as_str())?
                    .attr("ssid", &ssid.0)?,
                WifiStack::WifiWave2 | WifiStack::Wifi => Command::new("/interface/wifi/set")?
                    .attr(".id", id.as_str())?
                    .attr("configuration.ssid", &ssid.0)?,
                WifiStack::None => return Err(WriteError::NoWifi),
            },
            Self::SetHideSsid { id, stack, hidden } => {
                let value = if *hidden { "yes" } else { "no" };
                match stack {
                    WifiStack::Legacy => Command::new("/interface/wireless/set")?
                        .attr(".id", id.as_str())?
                        .attr("hide-ssid", value)?,
                    WifiStack::WifiWave2 | WifiStack::Wifi => Command::new("/interface/wifi/set")?
                        .attr(".id", id.as_str())?
                        .attr("configuration.hide-ssid", value)?,
                    WifiStack::None => return Err(WriteError::NoWifi),
                }
            }
            Self::SetProfilePool { id, pool } => Command::new("/ip/hotspot/user/profile/set")?
                .attr(".id", id.as_str())?
                .attr("address-pool", pool.as_str())?,
            Self::AddAntiHotspotRule { lan_list } => Command::new("/ip/firewall/mangle/add")?
                .attr("chain", "postrouting")?
                .attr("action", "change-ttl")?
                .attr("new-ttl", "set:1")?
                .attr("passthrough", "yes")?
                .attr("out-interface-list", lan_list.as_str())?
                .attr("comment", ANTI_HOTSPOT_TAG)?,
            Self::RemoveAntiHotspotRule { id } => {
                Command::new("/ip/firewall/mangle/remove")?.attr(".id", id.as_str())?
            }
            Self::Hotspot(op) => op.render()?,
        };
        Ok(command)
    }
}

/// Who a change is for: one ISP and one of its routers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub tenant: [u8; 16],
    pub router: [u8; 16],
}

/// A change tied to one router. It renders only for that router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressedWrite {
    target: Target,
    command: WriteCommand,
}

impl AddressedWrite {
    pub fn new(target: Target, command: WriteCommand) -> Self {
        Self { target, command }
    }
    pub fn kind(&self) -> &'static str {
        self.command.kind()
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn command(&self) -> &WriteCommand {
        &self.command
    }
    /// Render for the router you are about to talk to. A different tenant or router is refused.
    pub fn render_for(&self, connected: &Target) -> Result<Command, WriteError> {
        if &self.target != connected {
            return Err(WriteError::WrongTarget);
        }
        self.command.render()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn words(c: &Command) -> Vec<String> {
        c.words()
            .iter()
            .map(|w| String::from_utf8_lossy(w).into_owned())
            .collect()
    }
    fn id(v: &str) -> ObjectId {
        ObjectId::parse(v).unwrap()
    }

    #[test]
    fn each_command_renders_exactly_one_fixed_path() {
        let cases = [
            (
                WriteCommand::DisconnectSession { id: id("*1A") },
                vec!["/ip/hotspot/active/remove", "=.id=*1A"],
            ),
            (
                WriteCommand::SetHotspotUserDisabled {
                    id: id("*2"),
                    disabled: true,
                },
                vec!["/ip/hotspot/user/set", "=.id=*2", "=disabled=yes"],
            ),
            (
                WriteCommand::SetHotspotUserDisabled {
                    id: id("*2"),
                    disabled: false,
                },
                vec!["/ip/hotspot/user/set", "=.id=*2", "=disabled=no"],
            ),
            (
                WriteCommand::SetQueueLimit {
                    id: id("*FF"),
                    upload: Rate::bits_per_second(2_000_000).unwrap(),
                    download: Rate::bits_per_second(10_000_000).unwrap(),
                },
                vec![
                    "/queue/simple/set",
                    "=.id=*FF",
                    "=max-limit=2000000/10000000",
                ],
            ),
            (
                WriteCommand::SetSsid {
                    id: id("*3"),
                    stack: WifiStack::Legacy,
                    ssid: Ssid::parse("Oxy Guest").unwrap(),
                },
                vec!["/interface/wireless/set", "=.id=*3", "=ssid=Oxy Guest"],
            ),
            (
                WriteCommand::SetSsid {
                    id: id("*3"),
                    stack: WifiStack::Wifi,
                    ssid: Ssid::parse("Oxy").unwrap(),
                },
                vec!["/interface/wifi/set", "=.id=*3", "=configuration.ssid=Oxy"],
            ),
        ];
        for (command, expected) in cases {
            assert_eq!(
                words(&command.render().unwrap()),
                expected,
                "{}",
                command.kind()
            );
        }
        let none = WriteCommand::SetSsid {
            id: id("*3"),
            stack: WifiStack::None,
            ssid: Ssid::parse("x").unwrap(),
        };
        assert_eq!(none.render().err(), Some(WriteError::NoWifi));
    }

    #[test]
    fn pool_hide_and_anti_hotspot_commands_render_fixed_words() {
        let n = |v: &str| Name::parse(v).unwrap();
        let cases = [
            (
                WriteCommand::SetProfilePool {
                    id: id("*1"),
                    pool: n("hs-pool-12"),
                },
                vec![
                    "/ip/hotspot/user/profile/set",
                    "=.id=*1",
                    "=address-pool=hs-pool-12",
                ],
            ),
            (
                WriteCommand::SetHideSsid {
                    id: id("*2"),
                    stack: WifiStack::Legacy,
                    hidden: true,
                },
                vec!["/interface/wireless/set", "=.id=*2", "=hide-ssid=yes"],
            ),
            (
                WriteCommand::SetHideSsid {
                    id: id("*2"),
                    stack: WifiStack::Wifi,
                    hidden: false,
                },
                vec![
                    "/interface/wifi/set",
                    "=.id=*2",
                    "=configuration.hide-ssid=no",
                ],
            ),
            (
                WriteCommand::AddAntiHotspotRule { lan_list: n("LAN") },
                vec![
                    "/ip/firewall/mangle/add",
                    "=chain=postrouting",
                    "=action=change-ttl",
                    "=new-ttl=set:1",
                    "=passthrough=yes",
                    "=out-interface-list=LAN",
                    "=comment=stemic-anti-hotspot",
                ],
            ),
            (
                WriteCommand::RemoveAntiHotspotRule { id: id("*3") },
                vec!["/ip/firewall/mangle/remove", "=.id=*3"],
            ),
        ];
        for (command, expected) in cases {
            assert_eq!(
                words(&command.render().unwrap()),
                expected,
                "{}",
                command.kind()
            );
        }
        let none = WriteCommand::SetHideSsid {
            id: id("*2"),
            stack: WifiStack::None,
            hidden: true,
        };
        assert_eq!(none.render().err(), Some(WriteError::NoWifi));
    }

    #[test]
    fn ids_rates_and_names_cannot_smuggle_anything() {
        for bad in [
            "",
            "*",
            "1A",
            "*1a",
            "*123456789",
            "*1A\n",
            "*1A,*2",
            "*1 =x=y",
            "=.id=*1",
            "/ip/x",
            "*G",
        ] {
            assert_eq!(
                ObjectId::parse(bad).err(),
                Some(WriteError::BadId),
                "{bad:?}"
            );
        }
        for bad in [0, 63_999, 1_000_000_001, u64::MAX] {
            assert_eq!(Rate::bits_per_second(bad).err(), Some(WriteError::BadRate));
        }
        for bad in [
            "",
            " lead",
            "trail ",
            "a=b",
            "a\"b",
            "a'b",
            "a\\b",
            "a/b",
            "a`b",
            "tab\there",
            "line\nbreak",
            "é",
            &"x".repeat(33),
            "\0",
        ] {
            assert_eq!(Ssid::parse(bad).err(), Some(WriteError::BadSsid), "{bad:?}");
        }
        assert!(Ssid::parse(&"x".repeat(32)).is_ok());
        // A hostile value can only ever end up inside one value word, never as a new word.
        let ssid = Ssid::parse("a b-c_d.e").unwrap();
        let command = WriteCommand::SetSsid {
            id: id("*1"),
            stack: WifiStack::Legacy,
            ssid,
        };
        assert_eq!(command.render().unwrap().words().len(), 3);
    }

    #[test]
    fn a_change_renders_only_for_its_own_router() {
        let mine = Target {
            tenant: [1; 16],
            router: [2; 16],
        };
        let write = AddressedWrite::new(mine, WriteCommand::DisconnectSession { id: id("*1") });
        assert!(write.render_for(&mine).is_ok());
        assert_eq!(write.kind(), "disconnect_session");
        for other in [
            Target {
                tenant: [9; 16],
                router: [2; 16],
            },
            Target {
                tenant: [1; 16],
                router: [9; 16],
            },
        ] {
            assert_eq!(
                write.render_for(&other).err(),
                Some(WriteError::WrongTarget)
            );
        }
    }

    #[test]
    fn debug_never_shows_the_wifi_name() {
        let ssid = Ssid::parse("Secret Name").unwrap();
        assert!(!format!("{ssid:?}").contains("Secret"));
    }
}
