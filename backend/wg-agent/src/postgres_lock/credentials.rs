//! Strict systemd-delivered credential copy. No environment URL fallback.
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;

use percent_encoding::percent_decode_str;
use rustix::fs::{open, openat, Mode, OFlags};
use rustix::process::geteuid;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::ConnectOptions;
use url::Url;

use crate::AgentError;

const VARIABLE: &str = "WG_AGENT_DATABASE_URL_FILE";
const CREDENTIAL_PATH: &str = "/run/credentials/isp-wg-agent.service/database-url";
const MAX_BYTES: u64 = 4096;

fn invalid<T>() -> Result<T, AgentError> {
    Err(AgentError::InvalidCredentials)
}

fn directory(
    parent: &File,
    name: &str,
    service_uid: u32,
    final_dir: bool,
) -> Result<File, AgentError> {
    let fd = openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| AgentError::InvalidCredentials)?;
    let file = File::from(fd);
    let metadata = file
        .metadata()
        .map_err(|_| AgentError::InvalidCredentials)?;
    if !metadata.is_dir()
        || metadata.mode() & 0o022 != 0
        || (metadata.uid() != 0 && (!final_dir || metadata.uid() != service_uid))
    {
        return invalid();
    }
    Ok(file)
}

pub(super) fn load() -> Result<PgConnectOptions, AgentError> {
    let path = std::env::var_os(VARIABLE).ok_or(AgentError::InvalidCredentials)?;
    if path != std::ffi::OsStr::new(CREDENTIAL_PATH) {
        return invalid();
    }
    // SQLx defaults can read PG* variables. Reject them instead of allowing
    // credentials, TLS, hosts or startup parameters to come from the environment.
    if std::env::vars_os().any(|(key, _)| key.as_encoded_bytes().starts_with(b"PG")) {
        return invalid();
    }
    let uid = geteuid().as_raw();
    if uid == 0 {
        return invalid();
    }
    let root = File::from(
        open(
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| AgentError::InvalidCredentials)?,
    );
    let root_metadata = root
        .metadata()
        .map_err(|_| AgentError::InvalidCredentials)?;
    if root_metadata.uid() != 0 || root_metadata.mode() & 0o022 != 0 {
        return invalid();
    }
    let run = directory(&root, "run", uid, false)?;
    let credentials = directory(&run, "credentials", uid, false)?;
    let service = directory(&credentials, "isp-wg-agent.service", uid, true)?;
    let file = File::from(
        openat(
            &service,
            "database-url",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|_| AgentError::InvalidCredentials)?,
    );
    let metadata = file
        .metadata()
        .map_err(|_| AgentError::InvalidCredentials)?;
    if !metadata.is_file()
        || (metadata.uid() != 0 && metadata.uid() != uid)
        || metadata.mode() & 0o7777 != 0o400
        || metadata.nlink() != 1
        || metadata.len() > MAX_BYTES
    {
        return invalid();
    }
    let mut text = String::new();
    file.take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| AgentError::InvalidCredentials)?;
    if text.len() as u64 > MAX_BYTES {
        return invalid();
    }
    parse(text.trim_end_matches(['\r', '\n']))
}

fn decode(value: &str) -> Result<String, AgentError> {
    let decoded = percent_decode_str(value)
        .decode_utf8()
        .map_err(|_| AgentError::InvalidCredentials)?;
    if decoded.is_empty() || decoded.chars().any(char::is_control) {
        return invalid();
    }
    Ok(decoded.into_owned())
}

fn parse(text: &str) -> Result<PgConnectOptions, AgentError> {
    if text.chars().any(char::is_control) || text.len() as u64 > MAX_BYTES {
        return invalid();
    }
    let url = Url::parse(text).map_err(|_| AgentError::InvalidCredentials)?;
    if !matches!(url.scheme(), "postgres" | "postgresql")
        || url.query().is_some()
        || url.fragment().is_some()
        || url.username() != "isp_wg_agent"
    {
        return invalid();
    }
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or(AgentError::InvalidCredentials)?;
    let password = decode(url.password().ok_or(AgentError::InvalidCredentials)?)?;
    let database = decode(
        url.path()
            .strip_prefix('/')
            .ok_or(AgentError::InvalidCredentials)?,
    )?;
    if database.contains('/') || host.contains('%') || host.contains(',') || url.port() == Some(0) {
        return invalid();
    }
    // All authority fields are explicit. No URL query overrides, no pgpass,
    // no TLS downgrade, no SQLx logging of connection options.
    Ok(PgConnectOptions::new_without_pgpass()
        .host(host)
        .port(url.port().unwrap_or(5432))
        .username("isp_wg_agent")
        .password(&password)
        .database(&database)
        .ssl_mode(PgSslMode::VerifyFull)
        .application_name("isp-wg-agent")
        .disable_statement_logging())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_urls_refuse_missing_credentials_and_overrides() {
        for text in [
            "postgres://other:fake@db.example.test/lab",
            "postgres://isp_wg_agent@db.example.test/lab",
            "postgres://isp_wg_agent:fake@db.example.test/",
            "postgres://isp_wg_agent:fake@db.example.test/lab?sslmode=disable",
            "postgres://isp_wg_agent:fake@db.example.test/lab?host=elsewhere",
            "postgres://isp_wg_agent:fake@db.example.test/lab#fragment",
            "postgres://isp_wg_agent:fake@db.example.test:0/lab",
        ] {
            assert!(matches!(parse(text), Err(AgentError::InvalidCredentials)));
        }
        // This only constructs options; it never connects.
        assert!(parse("postgres://isp_wg_agent:fake%21@db.example.test:5432/lab").is_ok());
    }
}
