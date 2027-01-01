//! Agent configuration from environment-style pairs. Pure: it reads nothing itself.
//!
//! The default is dry run. Live mode needs `WG_AGENT_LIVE` set to the exact activation phrase, which
//! exists only for use after the independent review and the owner's written authorisation; any other
//! value is a configuration error, never a silent fallback. The struct has no `Debug` so the expected
//! public key cannot end up in a log line by accident.

use std::path::PathBuf;
use std::time::Duration;

use crate::reconciliation::{Activation, ApplyMode};
use crate::wg_host::{decode_key, Ownership, WgHost};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    Invalid(&'static str),
    LiveRefused,
}

pub struct AgentConfig {
    pub program: PathBuf,
    pub iface: String,
    pub ownership: Ownership,
    pub mode: ApplyMode,
    pub interval: Duration,
}

impl AgentConfig {
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, ConfigError> {
        let pairs: Vec<(&str, &str)> = pairs.into_iter().collect();
        let get = |name: &'static str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
        let need = |name: &'static str| get(name).ok_or(ConfigError::Missing(name));
        let program = PathBuf::from(need("WG_AGENT_PROGRAM")?);
        let iface = need("WG_AGENT_IFACE")?.to_string();
        let key = decode_key(need("WG_AGENT_KEY")?).ok_or(ConfigError::Invalid("WG_AGENT_KEY"))?;
        let index: u32 = need("WG_AGENT_IFINDEX")?
            .parse()
            .map_err(|_| ConfigError::Invalid("WG_AGENT_IFINDEX"))?;
        let netns = need("WG_AGENT_NETNS")?;
        let mode = match get("WG_AGENT_LIVE") {
            None => ApplyMode::DryRun,
            Some(text) => {
                ApplyMode::Live(Activation::confirm(text).ok_or(ConfigError::LiveRefused)?)
            }
        };
        let interval = match get("WG_AGENT_INTERVAL_SECS") {
            None => Duration::from_secs(15),
            Some(text) => text
                .parse::<u64>()
                .ok()
                .filter(|secs| (5..=3600).contains(secs))
                .map(Duration::from_secs)
                .ok_or(ConfigError::Invalid("WG_AGENT_INTERVAL_SECS"))?,
        };
        let config = Self {
            program,
            iface,
            ownership: Ownership::system(key, index, netns),
            mode,
            interval,
        };
        // Reject anything the adapter itself would refuse, before any work starts.
        config.host().map(|_| ())?;
        Ok(config)
    }

    pub fn is_live(&self) -> bool {
        matches!(self.mode, ApplyMode::Live(_))
    }

    pub fn host(&self) -> Result<WgHost, ConfigError> {
        let o = &self.ownership;
        let again = Ownership::system(o.expected_key, o.expected_index, &o.expected_netns);
        WgHost::new(&self.program, &self.iface, Duration::from_secs(5), again)
            .map_err(|_| ConfigError::Invalid("program or interface"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wg_host::encode_key;

    fn base(key: &str) -> Vec<(&'static str, String)> {
        vec![
            ("WG_AGENT_PROGRAM", "/usr/bin/wg".into()),
            ("WG_AGENT_IFACE", "wg-stemic".into()),
            ("WG_AGENT_KEY", key.into()),
            ("WG_AGENT_IFINDEX", "7".into()),
            ("WG_AGENT_NETNS", "net:[4026532000]".into()),
        ]
    }

    fn parse(pairs: &[(&'static str, String)]) -> Result<AgentConfig, ConfigError> {
        AgentConfig::from_pairs(pairs.iter().map(|(k, v)| (*k, v.as_str())))
    }

    #[test]
    fn without_the_live_setting_the_agent_is_always_dry_run() {
        let key = encode_key(&[5; 32]);
        let Ok(config) = parse(&base(&key)) else {
            panic!("valid config refused");
        };
        assert!(!config.is_live());
        assert!(matches!(config.mode, ApplyMode::DryRun));
    }

    #[test]
    fn live_needs_the_exact_phrase_and_anything_else_is_an_error() {
        let key = encode_key(&[5; 32]);
        for bad in [
            "1",
            "true",
            "yes",
            "",
            "live-after-review-and-owner-authorisation",
        ] {
            let mut pairs = base(&key);
            pairs.push(("WG_AGENT_LIVE", bad.into()));
            assert_eq!(parse(&pairs).err(), Some(ConfigError::LiveRefused), "{bad}");
        }
        let mut pairs = base(&key);
        pairs.push(("WG_AGENT_LIVE", Activation::PHRASE.into()));
        assert!(parse(&pairs).is_ok_and(|c| c.is_live()));
    }

    #[test]
    fn missing_or_bad_values_refuse_to_start() {
        let key = encode_key(&[5; 32]);
        for name in [
            "WG_AGENT_PROGRAM",
            "WG_AGENT_IFACE",
            "WG_AGENT_KEY",
            "WG_AGENT_IFINDEX",
            "WG_AGENT_NETNS",
        ] {
            let pairs: Vec<_> = base(&key).into_iter().filter(|(k, _)| *k != name).collect();
            assert_eq!(parse(&pairs).err(), Some(ConfigError::Missing(name)));
        }
        for (name, value) in [
            ("WG_AGENT_KEY", "not-a-key"),
            ("WG_AGENT_IFINDEX", "0"),
            ("WG_AGENT_IFINDEX", "seven"),
            ("WG_AGENT_PROGRAM", "wg"),
            ("WG_AGENT_IFACE", "wg0; reboot"),
            ("WG_AGENT_INTERVAL_SECS", "1"),
            ("WG_AGENT_INTERVAL_SECS", "soon"),
        ] {
            let mut pairs = base(&key);
            pairs.retain(|(k, _)| *k != name);
            pairs.push((name, value.into()));
            assert!(parse(&pairs).is_err(), "{name}={value}");
        }
    }
}
