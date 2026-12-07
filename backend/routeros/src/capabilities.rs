//! Hardware and software capability discovery (Phase 2H).
//!
//! Four read-only commands, each asking only for the properties it needs:
//! `/system/resource/print`, `/system/routerboard/print`,
//! `/system/package/print` and `/interface/print`. The result tells the
//! platform what a router is and what it can do (RouterOS major version,
//! Wi-Fi driver family, REST availability, storage for logs, ...), so later
//! features can choose the right commands per model.

use crate::command::Command;
use crate::connection::Connection;
use crate::error::{Error, Result};
use crate::response::Row;
use std::collections::BTreeMap;
use std::fmt;

/// A RouterOS version such as `7.16.2 (stable)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl Version {
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parses `7.16.2`, `7.16`, `6.49.10 (long-term)`, `7.17beta2`, `7.15rc1`.
    pub fn parse(text: &str) -> Option<Self> {
        let number = text.split_whitespace().next()?;
        let mut parts = number.split('.').map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u16>().ok()
        });
        let major = parts.next()??;
        let minor = parts.next().flatten().unwrap_or(0);
        let patch = parts.next().flatten().unwrap_or(0);
        Some(Self::new(major, minor, patch))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Which Wi-Fi stack the router runs, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiStack {
    None,
    /// The `wireless` package (RouterOS 6 and older 7 devices).
    Legacy,
    /// `wifiwave2` (early RouterOS 7 802.11ac/ax devices).
    WifiWave2,
    /// `wifi-qcom` / `wifi-qcom-ac` (current RouterOS 7 driver).
    Wifi,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub board_name: String,
    /// RouterBOARD model, `None` on CHR and x86.
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub firmware: Option<String>,
    pub architecture: String,
    pub version: Version,
    /// `stable`, `long-term`, `testing`, `development`, if reported.
    pub channel: Option<String>,
    pub cpu: Option<String>,
    pub cpu_count: u32,
    pub cpu_frequency_mhz: Option<u32>,
    pub total_memory: u64,
    pub free_memory: u64,
    pub total_storage: Option<u64>,
    pub free_storage: Option<u64>,
    pub uptime: Option<String>,
    /// Installed and enabled packages (name to version).
    pub packages: BTreeMap<String, String>,
    pub wifi: WifiStack,
    /// Interface counts by type (`ether`, `wlan`, `bridge`, `pppoe-in`, ...).
    pub interfaces: BTreeMap<String, u32>,
}

impl Capabilities {
    /// The REST API (`/rest`) exists from RouterOS 7.1.
    pub fn has_rest_api(&self) -> bool {
        self.version >= Version::new(7, 1, 0)
    }

    /// Routers before 6.43 only offer the legacy challenge login.
    pub fn needs_legacy_login(&self) -> bool {
        self.version < Version::new(6, 43, 0)
    }

    pub fn has_package(&self, name: &str) -> bool {
        self.packages.contains_key(name)
    }

    /// Containers (RouterOS 7.4+ with the `container` package).
    pub fn has_containers(&self) -> bool {
        self.version >= Version::new(7, 4, 0) && self.has_package("container")
    }

    /// A RouterBOARD (as opposed to CHR or x86).
    pub fn is_routerboard(&self) -> bool {
        self.model.is_some()
    }

    /// Memory in use, as a percentage.
    pub fn memory_used_percent(&self) -> u8 {
        if self.total_memory == 0 {
            return 0;
        }
        let used = self.total_memory.saturating_sub(self.free_memory);
        u8::try_from(used.saturating_mul(100) / self.total_memory).unwrap_or(100)
    }
}

fn text(row: &Row, name: &str) -> Option<String> {
    row.get_lossy(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn number<T: std::str::FromStr>(row: &Row, name: &str) -> Option<T> {
    // RouterOS reports e.g. "cpu-frequency=880" (MHz) and sizes in bytes.
    row.get(name).and_then(|v| v.trim().parse().ok())
}

/// Builds capabilities from the replies of the four discovery commands.
pub fn from_rows(
    resource: &Row,
    routerboard: Option<&Row>,
    packages: &[Row],
    interfaces: &[Row],
) -> Result<Capabilities> {
    let version_text = text(resource, "version")
        .ok_or_else(|| Error::Protocol("resource reply has no version".into()))?;
    let version = Version::parse(&version_text).ok_or_else(|| {
        Error::Protocol(format!("unrecognised RouterOS version {version_text:?}"))
    })?;
    let channel = version_text
        .split_once('(')
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(c, _)| c.trim().to_string());

    let mut installed = BTreeMap::new();
    for package in packages {
        let disabled = package.get("disabled") == Some("true");
        if let (Some(name), false) = (text(package, "name"), disabled) {
            installed.insert(name, text(package, "version").unwrap_or_default());
        }
    }
    let wifi = if installed.keys().any(|n| n.starts_with("wifi-qcom")) {
        WifiStack::Wifi
    } else if installed.contains_key("wifiwave2") {
        WifiStack::WifiWave2
    } else if installed.contains_key("wireless") {
        WifiStack::Legacy
    } else {
        WifiStack::None
    };

    let mut counts = BTreeMap::new();
    for interface in interfaces {
        if let Some(kind) = text(interface, "type") {
            *counts.entry(kind).or_insert(0) += 1;
        }
    }

    let routerboard = routerboard.filter(|rb| rb.get("routerboard") != Some("false"));
    Ok(Capabilities {
        board_name: text(resource, "board-name").unwrap_or_default(),
        model: routerboard.and_then(|rb| text(rb, "model")),
        serial_number: routerboard.and_then(|rb| text(rb, "serial-number")),
        firmware: routerboard.and_then(|rb| text(rb, "current-firmware")),
        architecture: text(resource, "architecture-name").unwrap_or_default(),
        version,
        channel,
        cpu: text(resource, "cpu"),
        cpu_count: number(resource, "cpu-count").unwrap_or(1),
        cpu_frequency_mhz: number(resource, "cpu-frequency"),
        total_memory: number(resource, "total-memory").unwrap_or(0),
        free_memory: number(resource, "free-memory").unwrap_or(0),
        total_storage: number(resource, "total-hdd-space"),
        free_storage: number(resource, "free-hdd-space"),
        uptime: text(resource, "uptime"),
        packages: installed,
        wifi,
        interfaces: counts,
    })
}

/// Properties requested by discovery, shared by the binary and REST paths.
pub(crate) const RESOURCE_PROPERTIES: &[&str] = &[
    "board-name",
    "version",
    "architecture-name",
    "cpu",
    "cpu-count",
    "cpu-frequency",
    "total-memory",
    "free-memory",
    "total-hdd-space",
    "free-hdd-space",
    "uptime",
];
pub(crate) const ROUTERBOARD_PROPERTIES: &[&str] =
    &["routerboard", "model", "serial-number", "current-firmware"];
pub(crate) const PACKAGE_PROPERTIES: &[&str] = &["name", "version", "disabled"];
pub(crate) const INTERFACE_PROPERTIES: &[&str] = &["type"];

/// Runs the four read-only discovery commands on `connection`.
pub async fn discover(connection: &Connection) -> Result<Capabilities> {
    let resource_cmd = Command::new("/system/resource/print")?.proplist(RESOURCE_PROPERTIES)?;
    let routerboard_cmd =
        Command::new("/system/routerboard/print")?.proplist(ROUTERBOARD_PROPERTIES)?;
    let packages_cmd = Command::new("/system/package/print")?.proplist(PACKAGE_PROPERTIES)?;
    let interfaces_cmd = Command::new("/interface/print")?.proplist(INTERFACE_PROPERTIES)?;

    // Independent read-only commands run concurrently over the one session.
    let (resource, routerboard, packages, interfaces) = tokio::join!(
        connection.execute(&resource_cmd),
        connection.execute(&routerboard_cmd),
        connection.execute(&packages_cmd),
        connection.execute(&interfaces_cmd),
    );
    let resource = resource?;
    let resource = resource
        .rows
        .first()
        .ok_or_else(|| Error::Protocol("empty /system/resource reply".into()))?;
    // CHR and x86 have no RouterBOARD menu; that is not an error.
    let routerboard = match routerboard {
        Ok(response) => response.rows.into_iter().next(),
        Err(Error::Trap(_)) => None,
        Err(error) => return Err(error),
    };
    from_rows(
        resource,
        routerboard.as_ref(),
        &packages?.rows,
        &interfaces?.rows,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, &str)]) -> Row {
        Row::from_pairs(pairs.iter().map(|(k, v)| (*k, v.as_bytes().to_vec())))
    }

    #[test]
    fn versions() {
        assert_eq!(
            Version::parse("7.16.2 (stable)"),
            Some(Version::new(7, 16, 2))
        );
        assert_eq!(
            Version::parse("6.49.10 (long-term)"),
            Some(Version::new(6, 49, 10))
        );
        assert_eq!(Version::parse("7.16"), Some(Version::new(7, 16, 0)));
        assert_eq!(
            Version::parse("7.17beta2 (testing)"),
            Some(Version::new(7, 17, 0))
        );
        assert_eq!(Version::parse("7.15rc1"), Some(Version::new(7, 15, 0)));
        assert_eq!(Version::parse("garbage"), None);
        assert!(Version::new(6, 43, 0) > Version::new(6, 42, 9));
    }

    #[test]
    fn routerboard_with_wifi_and_storage() {
        let caps = from_rows(
            &row(&[
                ("board-name", "hAP ax^2"),
                ("version", "7.16.2 (stable)"),
                ("architecture-name", "arm64"),
                ("cpu", "ARM64"),
                ("cpu-count", "4"),
                ("cpu-frequency", "864"),
                ("total-memory", "1073741824"),
                ("free-memory", "805306368"),
                ("total-hdd-space", "134217728"),
                ("free-hdd-space", "100000000"),
                ("uptime", "1w2d"),
            ]),
            Some(&row(&[
                ("routerboard", "true"),
                ("model", "C52iG-5HaxD2HaxD"),
                ("serial-number", "HE0123ABC"),
                ("current-firmware", "7.16.2"),
            ])),
            &[
                row(&[
                    ("name", "routeros"),
                    ("version", "7.16.2"),
                    ("disabled", "false"),
                ]),
                row(&[
                    ("name", "wifi-qcom"),
                    ("version", "7.16.2"),
                    ("disabled", "false"),
                ]),
                row(&[
                    ("name", "container"),
                    ("version", "7.16.2"),
                    ("disabled", "true"),
                ]),
            ],
            &[
                row(&[("type", "ether")]),
                row(&[("type", "ether")]),
                row(&[("type", "wifi")]),
                row(&[("type", "bridge")]),
            ],
        )
        .unwrap();
        assert_eq!(caps.model.as_deref(), Some("C52iG-5HaxD2HaxD"));
        assert_eq!(caps.channel.as_deref(), Some("stable"));
        assert_eq!(caps.cpu_frequency_mhz, Some(864));
        assert_eq!(caps.wifi, WifiStack::Wifi);
        assert!(caps.has_rest_api());
        assert!(!caps.needs_legacy_login());
        assert!(!caps.has_containers(), "disabled package does not count");
        assert_eq!(caps.interfaces.get("ether"), Some(&2));
        assert_eq!(caps.memory_used_percent(), 25);
        assert!(caps.is_routerboard());
    }

    #[test]
    fn chr_without_routerboard_and_old_router() {
        let chr = from_rows(
            &row(&[
                ("board-name", "CHR"),
                ("version", "7.12"),
                ("architecture-name", "x86_64"),
            ]),
            Some(&row(&[("routerboard", "false")])),
            &[],
            &[],
        )
        .unwrap();
        assert!(!chr.is_routerboard());
        assert_eq!(chr.wifi, WifiStack::None);

        let old = from_rows(
            &row(&[
                ("board-name", "RB951Ui-2HnD"),
                ("version", "6.40.5 (bugfix)"),
            ]),
            None,
            &[row(&[("name", "wireless"), ("version", "6.40.5")])],
            &[],
        )
        .unwrap();
        assert!(old.needs_legacy_login());
        assert!(!old.has_rest_api());
        assert_eq!(old.wifi, WifiStack::Legacy);
        assert_eq!(old.channel.as_deref(), Some("bugfix"));

        assert!(from_rows(&row(&[("board-name", "x")]), None, &[], &[]).is_err());
    }
}
