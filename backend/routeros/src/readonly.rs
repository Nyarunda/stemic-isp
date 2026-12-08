//! Bounded API-SSL read slice. The only entry point accepts a numeric
//! loopback address for a disposable mock; no production dial path.

use std::net::SocketAddr;
use std::time::Duration;

use crate::codec::Limits;
use crate::{connect, Command, Connection, Error, Password, RouterConfig, TlsTrust, Version};

const OPERATION: Duration = Duration::from_secs(5);
const TOTAL: Duration = Duration::from_secs(30);
const ROWS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFailure {
    Blocked,
    Tls,
    Authentication,
    Timeout,
    InvalidReply,
    Unavailable,
}

impl ReadFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Tls => "tls",
            Self::Authentication => "authentication",
            Self::Timeout => "timeout",
            Self::InvalidReply => "invalid_reply",
            Self::Unavailable => "unavailable",
        }
    }
}

fn classify(error: Error) -> ReadFailure {
    match error {
        Error::Tls(_) => ReadFailure::Tls,
        Error::AuthenticationFailed | Error::LegacyLoginRefused => ReadFailure::Authentication,
        Error::Timeout(_) => ReadFailure::Timeout,
        Error::Io(_) | Error::Closed | Error::Backoff(_) => ReadFailure::Unavailable,
        _ => ReadFailure::InvalidReply,
    }
}

/// Only numeric, bounded fields derived from allowlisted properties.
/// Never retain strings supplied by the peer, including model, serial,
/// interface names, trap messages or raw replies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadObservation {
    pub cpu_percent: i16,
    pub memory_percent: i16,
    pub version_major: i32,
    pub version_minor: i32,
    pub version_patch: i32,
    pub interface_count: i32,
    pub package_count: i32,
}

#[derive(Clone, Copy)]
enum ReadCommand {
    Resource,
    Package,
    Interface,
}

impl ReadCommand {
    fn command(self) -> Result<Command, ReadFailure> {
        let (path, fields): (&str, &[&str]) = match self {
            Self::Resource => (
                "/system/resource/print",
                &["version", "cpu-load", "total-memory", "free-memory"],
            ),
            Self::Package => ("/system/package/print", &["disabled"]),
            Self::Interface => ("/interface/print", &["running"]),
        };
        Command::new(path)
            .and_then(|cmd| cmd.proplist(fields))
            .map_err(|_| ReadFailure::InvalidReply)
    }

    async fn read(self, connection: &Connection) -> Result<Vec<crate::Row>, ReadFailure> {
        let command = self.command()?;
        let response = connection.execute(&command).await.map_err(classify)?;
        Ok(response.rows)
    }
}

fn number<T: std::str::FromStr>(row: &crate::Row, key: &str) -> Result<T, ReadFailure> {
    row.get(key)
        .and_then(|value| value.parse().ok())
        .ok_or(ReadFailure::InvalidReply)
}

async fn collect(connection: &Connection) -> Result<ReadObservation, ReadFailure> {
    let resources = ReadCommand::Resource.read(connection).await?;
    let [resource] = resources.as_slice() else {
        return Err(ReadFailure::InvalidReply);
    };
    let cpu: i16 = number(resource, "cpu-load")?;
    let total: u64 = number(resource, "total-memory")?;
    let free: u64 = number(resource, "free-memory")?;
    if !(0..=100).contains(&cpu) || total == 0 || free > total {
        return Err(ReadFailure::InvalidReply);
    }
    let version = resource
        .get("version")
        .and_then(Version::parse)
        .ok_or(ReadFailure::InvalidReply)?;
    let packages = ReadCommand::Package.read(connection).await?;
    let interfaces = ReadCommand::Interface.read(connection).await?;
    if packages
        .iter()
        .any(|row| !matches!(row.get("disabled"), Some("true" | "false")))
        || interfaces
            .iter()
            .any(|row| !matches!(row.get("running"), Some("true" | "false")))
    {
        return Err(ReadFailure::InvalidReply);
    }
    let used = (u128::from(total - free) * 100) / u128::from(total);
    Ok(ReadObservation {
        cpu_percent: cpu,
        memory_percent: used as i16,
        version_major: i32::from(version.major),
        version_minor: i32::from(version.minor),
        version_patch: i32::from(version.patch),
        interface_count: interfaces.len() as i32,
        package_count: packages.len() as i32,
    })
}

/// This function is deliberately restricted to an injected mock socket,
/// never a registered router address or a hostname resolved by DNS.
/// API-SSL is the only constructor; connection and login share 5 s.
pub async fn read_mock(
    address: SocketAddr,
    trust: TlsTrust,
    server_name: Option<String>,
    username: String,
    password: Password,
) -> Result<ReadObservation, ReadFailure> {
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(ReadFailure::Blocked);
    }
    let mut config = RouterConfig::new(address.to_string(), username, password, trust);
    config.server_name = server_name;
    config.connect_timeout = OPERATION;
    config.login_timeout = OPERATION;
    config.connection.command_timeout = OPERATION;
    config.connection.max_in_flight = 1;
    config.connection.max_rows = ROWS;
    config.connection.reply_buffer = 8;
    config.connection.limits = Limits {
        max_word: 1024,
        max_words: 32,
        max_sentence: 4096,
    };
    // Row and sentence limits bound collected response memory to about
    // 1 MiB per command, plus a small bounded reply queue.
    tokio::time::timeout(TOTAL, async {
        let connection = tokio::time::timeout(OPERATION, connect(&config))
            .await
            .map_err(|_| ReadFailure::Timeout)?
            .map_err(classify)?;
        collect(&connection).await
    })
    .await
    .map_err(|_| ReadFailure::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_commands_are_a_closed_allowlist() {
        for (kind, expected) in [
            (ReadCommand::Resource, "/system/resource/print"),
            (ReadCommand::Package, "/system/package/print"),
            (ReadCommand::Interface, "/interface/print"),
        ] {
            let command = kind.command().expect("fixed command");
            assert_eq!(command.path(), expected);
            assert_eq!(command.words().len(), 2);
        }
    }
}
