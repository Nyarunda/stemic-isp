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
use zeroize::Zeroizing;

use crate::AgentError;

struct Profile {
    variable: &'static str,
    path: &'static str,
    file: &'static str,
    service: &'static str,
    role: &'static str,
    application: &'static str,
}

const AGENT: Profile = Profile {
    variable: "WG_AGENT_DATABASE_URL_FILE",
    path: "/run/credentials/isp-wg-agent.service/database-url",
    file: "database-url",
    service: "isp-wg-agent.service",
    role: "isp_wg_agent",
    application: "isp-wg-agent",
};

const VERIFIER: Profile = Profile {
    variable: "WG_VERIFIER_DATABASE_URL_FILE",
    path: "/run/credentials/isp-wg-helper-lab.service/database-url",
    file: "database-url",
    service: "isp-wg-helper-lab.service",
    role: "isp_wg_verifier",
    application: "isp-wg-helper-lab",
};
/// Read-only login that can run only the desired-state functions. Same service directory and CA as
/// the lock login, a different file and role.
const READER: Profile = Profile {
    variable: "WG_READER_DATABASE_URL_FILE",
    path: "/run/credentials/isp-wg-agent.service/reader-database-url",
    file: "reader-database-url",
    service: "isp-wg-agent.service",
    role: "isp_wg_reader",
    application: "isp-wg-agent-reader",
};
const MAX_BYTES: u64 = 4096;
const MAX_CA_BYTES: u64 = 128 * 1024;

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
    load_profile(&AGENT)
}

pub(super) fn load_reader() -> Result<PgConnectOptions, AgentError> {
    load_profile(&READER)
}

pub(super) fn load_verifier() -> Result<PgConnectOptions, AgentError> {
    load_profile(&VERIFIER)
}

fn load_profile(profile: &Profile) -> Result<PgConnectOptions, AgentError> {
    let path = std::env::var_os(profile.variable).ok_or(AgentError::InvalidCredentials)?;
    if path != std::ffi::OsStr::new(profile.path) {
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
    let service = directory(&credentials, profile.service, uid, true)?;
    let mut text = Zeroizing::new(String::new());
    protected_file(&service, profile.file, uid, MAX_BYTES)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| AgentError::InvalidCredentials)?;
    if text.len() as u64 > MAX_BYTES {
        return invalid();
    }
    let mut ca = Vec::new();
    protected_file(&service, "ca.pem", uid, MAX_CA_BYTES)?
        .take(MAX_CA_BYTES + 1)
        .read_to_end(&mut ca)
        .map_err(|_| AgentError::InvalidCredentials)?;
    validate_ca(&ca)?;
    // Use bytes read from the verified descriptor, not a path reopened by SQLx.
    Ok(parse_profile(text.trim_end_matches(['\r', '\n']), profile)?.ssl_root_cert_from_pem(ca))
}

fn protected_file(directory: &File, name: &str, uid: u32, limit: u64) -> Result<File, AgentError> {
    let file = File::from(
        openat(
            directory,
            name,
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
        || metadata.len() == 0
        || metadata.len() > limit
    {
        return invalid();
    }
    Ok(file)
}

fn validate_ca(bytes: &[u8]) -> Result<(), AgentError> {
    if bytes.len() as u64 > MAX_CA_BYTES {
        return invalid();
    }
    let pem = std::str::from_utf8(bytes).map_err(|_| AgentError::InvalidCredentials)?;
    let pem = pem.trim();
    if !pem.starts_with("-----BEGIN CERTIFICATE-----")
        || !pem.ends_with("-----END CERTIFICATE-----")
        || pem.contains("PRIVATE KEY")
    {
        return invalid();
    }
    // Rustls performs actual certificate parsing and trust verification.
    Ok(())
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

fn parse_profile(text: &str, profile: &Profile) -> Result<PgConnectOptions, AgentError> {
    if text.chars().any(char::is_control) || text.len() as u64 > MAX_BYTES {
        return invalid();
    }
    let (scheme, remainder) = text
        .split_once("://")
        .ok_or(AgentError::InvalidCredentials)?;
    if !matches!(scheme, "postgres" | "postgresql") {
        return invalid();
    }
    let (userinfo, location) = remainder
        .split_once('@')
        .ok_or(AgentError::InvalidCredentials)?;
    let (user, encoded_password) = userinfo
        .split_once(':')
        .ok_or(AgentError::InvalidCredentials)?;
    if user != profile.role
        || location.contains('@')
        || encoded_password.contains('/')
        || encoded_password.contains('?')
        || encoded_password.contains('#')
        || encoded_password.contains(':')
    {
        return invalid();
    }
    // Parse only the non-secret location with Url, so it does not allocate
    // a second full URL containing the password.
    let url = Url::parse(&format!("{scheme}://{location}"))
        .map_err(|_| AgentError::InvalidCredentials)?;
    if url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() {
        return invalid();
    }
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or(AgentError::InvalidCredentials)?;
    let password = Zeroizing::new(decode(encoded_password)?);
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
        .username(profile.role)
        .password(password.as_str())
        .database(&database)
        .ssl_mode(PgSslMode::VerifyFull)
        .application_name(profile.application)
        .disable_statement_logging())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<PgConnectOptions, AgentError> {
        parse_profile(text, &AGENT)
    }

    #[test]
    fn ca_input_is_bounded_and_requires_certificate_pem() {
        assert!(validate_ca(b"").is_err());
        assert!(validate_ca(b"-----BEGIN PRIVATE KEY-----\nx\n-----END PRIVATE KEY-----").is_err());
        assert!(validate_ca(&vec![b'x'; MAX_CA_BYTES as usize + 1]).is_err());
        // Structural validation only; actual DER/trust validation is Rustls.
        assert!(validate_ca(b"-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----").is_ok());
    }

    #[test]
    fn verifier_profile_cannot_use_agent_credentials_or_override_tls() {
        let verifier = "postgres://isp_wg_verifier:fake@db.example.test/lab";
        let agent = "postgres://isp_wg_agent:fake@db.example.test/lab";
        assert!(parse_profile(verifier, &VERIFIER).is_ok());
        assert!(parse_profile(agent, &VERIFIER).is_err());
        assert!(parse_profile(verifier, &AGENT).is_err());
        assert!(parse_profile(
            "postgres://isp_wg_verifier:fake@db.example.test/lab?sslmode=disable",
            &VERIFIER
        )
        .is_err());
    }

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

    #[test]
    fn each_login_accepts_only_its_own_role() {
        let reader = "postgres://isp_wg_reader:fake@db.example.test/lab";
        let agent = "postgres://isp_wg_agent:fake@db.example.test/lab";
        assert!(parse_profile(reader, &READER).is_ok());
        assert!(parse_profile(agent, &READER).is_err());
        assert!(parse_profile(reader, &AGENT).is_err());
        assert_ne!(READER.path, AGENT.path);
        assert_ne!(READER.variable, AGENT.variable);
    }
}
