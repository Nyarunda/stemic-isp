//! Runtime configuration from environment variables. Secrets (database
//! passwords, master keys) are read here and never logged.

use crate::client_ip::TrustedProxies;
use isp_secrets::Keyring;
use std::env;
use std::fmt;
use std::sync::Arc;
use time::Duration;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub bind: String,
    /// Origin the browser app is served from; state-changing requests from any
    /// other origin are refused (CSRF protection alongside SameSite cookies).
    pub app_origin: String,
    pub cookie_secure: bool,
    pub session_idle: Duration,
    pub session_absolute: Duration,
    pub max_failed_logins: i32,
    pub lockout_minutes: i32,
    /// Upper bound on concurrent Argon2 computations (CPU and memory guard).
    pub password_hash_concurrency: usize,
    /// Reverse proxies whose `X-Forwarded-For` entries are believed.
    pub trusted_proxies: Arc<TrustedProxies>,
    pub keyring: Arc<Keyring>,
    pub invitation_ttl_hours: i32,
    pub invitation_manual_delivery: bool,
    pub invitation_mail_from: Option<String>,
    pub invitation_sendmail_path: String,
    /// SMS sending; off unless `SMS_ENABLED=true`.
    pub sms: crate::sms::SmsConfig,
    /// The platform's own SMS provider login, for ISPs that buy texts from the platform:
    /// `SMS_PLATFORM_USERNAME` and `SMS_PLATFORM_API_KEY`, both or neither.
    pub sms_platform: Option<crate::sms::ProviderCredentials>,
    /// Hotspot portal mock payment, for development only: `PORTAL_MOCK_PAYMENTS=true`.
    pub portal_mock_payments: bool,
    /// Server-wide switch for writing changes to routers: `ROUTER_WRITES_ENABLED=true`. Off unless exactly `true`.
    /// Nothing writes to a router yet; every future write path must check this and the router's own switch.
    pub router_writes_enabled: bool,
    /// SHA-256 of the token FreeRADIUS must present. Unset: no RADIUS authorization endpoint.
    pub radius_token_sha256: Option<[u8; 32]>,
    /// Whether a RADIUS request must come from its router's tunnel address: off, warn (default) or enforce.
    pub radius_source_check: crate::routes::radius::SourceCheck,
    /// Whether a plan may be sold and used only where it is assigned to a router: off, warn (default) or enforce.
    pub plan_router_check: crate::routes::radius::SourceCheck,
    /// File the backup script writes after each verified backup (`BACKUP_STATUS_FILE`, absolute path). Unset: the
    /// platform health page says backup status is not set up.
    pub backup_status_file: Option<std::path::PathBuf>,
    /// Separate addresses for platform admin, platform support and each ISP. Off unless set.
    pub hosts: crate::host::HostPlan,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("bind", &self.bind)
            .field("app_origin", &self.app_origin)
            .field("cookie_secure", &self.cookie_secure)
            .field("session_idle", &self.session_idle)
            .field("session_absolute", &self.session_absolute)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("keyring", &self.keyring)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("missing environment variable {0}")]
    Missing(&'static str),
    #[error("invalid value for {0}")]
    Invalid(&'static str),
    #[error("TRUSTED_PROXIES: {0}")]
    TrustedProxies(String),
    #[error("master keys: {0}")]
    Keys(#[from] isp_secrets::SecretsError),
}

fn required(name: &'static str) -> Result<String, ConfigError> {
    env::var(name).map_err(|_| ConfigError::Missing(name))
}

fn optional_number<T: std::str::FromStr>(name: &'static str, default: T) -> Result<T, ConfigError> {
    match env::var(name) {
        Ok(value) => value.parse().map_err(|_| ConfigError::Invalid(name)),
        Err(_) => Ok(default),
    }
}

/// The mock hotspot payment marks an order paid with no money moving, through a
/// public address. It is allowed only for local development: loopback bind and
/// insecure cookies. Production (secure cookies, or a non-loopback bind) refuses
/// to start with it on.
/// Unset or `false` is off, exactly `true` is on. Anything else (`TRUE`, `1`,
/// `yes`, a typo) is ambiguous and refuses to start rather than guessing.
fn parse_mock_flag(value: Option<&str>) -> Option<bool> {
    match value {
        None | Some("false") => Some(false),
        Some("true") => Some(true),
        Some(_) => None,
    }
}

fn mock_payments_allowed(mock: bool, cookie_secure: bool, loopback_bind: bool) -> bool {
    !mock || (!cookie_secure && loopback_bind)
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let keyring = Keyring::parse(
            &required("ISP_MASTER_KEYS")?,
            &required("ISP_ACTIVE_MASTER_KEY")?,
        )?;
        let invitation_ttl_hours = optional_number("INVITATION_TTL_HOURS", 24_i32)?;
        if !(1..=168).contains(&invitation_ttl_hours) {
            return Err(ConfigError::Invalid("INVITATION_TTL_HOURS"));
        }
        let invitation_manual_delivery =
            env::var("INVITATION_MANUAL_DELIVERY").as_deref() == Ok("true");
        let cookie_secure = env::var("COOKIE_SECURE")
            .map(|v| v != "false")
            .unwrap_or(true);
        let app_origin = env::var("APP_ORIGIN").unwrap_or_else(|_| "http://127.0.0.1:5173".into());
        let invitation_mail_from = env::var("INVITATION_MAIL_FROM")
            .ok()
            .filter(|value| !value.is_empty());
        let invitation_sendmail_path =
            env::var("INVITATION_SENDMAIL_PATH").unwrap_or_else(|_| "/usr/sbin/sendmail".into());
        let sms = crate::sms::SmsConfig::from_env().map_err(ConfigError::Invalid)?;
        let bind = env::var("API_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
        let loopback_bind = bind
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|address| address.ip().is_loopback());
        let portal_mock_payments =
            parse_mock_flag(env::var("PORTAL_MOCK_PAYMENTS").ok().as_deref())
                .ok_or(ConfigError::Invalid("PORTAL_MOCK_PAYMENTS"))?;
        let router_writes_enabled =
            parse_mock_flag(env::var("ROUTER_WRITES_ENABLED").ok().as_deref())
                .ok_or(ConfigError::Invalid("ROUTER_WRITES_ENABLED"))?;
        if !mock_payments_allowed(portal_mock_payments, cookie_secure, loopback_bind) {
            return Err(ConfigError::Invalid("PORTAL_MOCK_PAYMENTS"));
        }
        if invitation_manual_delivery
            && (cookie_secure
                || invitation_mail_from.is_some()
                || !loopback_bind
                || !crate::invitation_mail::valid_local_origin(&app_origin))
        {
            return Err(ConfigError::Invalid("INVITATION_MANUAL_DELIVERY"));
        }
        if let Some(from) = &invitation_mail_from {
            if !crate::invitation_mail::valid_mailbox(from)
                || !crate::invitation_mail::valid_https_origin(&app_origin)
                || !cookie_secure
                || !std::path::Path::new(&invitation_sendmail_path).is_absolute()
            {
                return Err(ConfigError::Invalid("INVITATION_MAIL_FROM"));
            }
        }
        let radius_token_sha256 = match env::var("RADIUS_AUTH_TOKEN") {
            Ok(token) if token.len() >= 32 => Some(<[u8; 32]>::from(
                <sha2::Sha256 as sha2::Digest>::digest(token.as_bytes()),
            )),
            Ok(token) if token.is_empty() => None,
            Ok(_) => return Err(ConfigError::Invalid("RADIUS_AUTH_TOKEN")),
            Err(_) => None,
        };
        let radius_source_check = match env::var("RADIUS_SOURCE_CHECK") {
            Ok(v) if v.is_empty() => crate::routes::radius::SourceCheck::Warn,
            Ok(v) => crate::routes::radius::SourceCheck::parse(&v)
                .ok_or(ConfigError::Invalid("RADIUS_SOURCE_CHECK"))?,
            Err(_) => crate::routes::radius::SourceCheck::Warn,
        };
        let plan_router_check = match env::var("PLAN_ROUTER_CHECK") {
            Ok(v) if v.is_empty() => crate::routes::radius::SourceCheck::Warn,
            Ok(v) => crate::routes::radius::SourceCheck::parse(&v)
                .ok_or(ConfigError::Invalid("PLAN_ROUTER_CHECK"))?,
            Err(_) => crate::routes::radius::SourceCheck::Warn,
        };
        let backup_status_file = match env::var("BACKUP_STATUS_FILE") {
            Ok(path) if path.is_empty() => None,
            Ok(path) if std::path::Path::new(&path).is_absolute() => Some(path.into()),
            Ok(_) => return Err(ConfigError::Invalid("BACKUP_STATUS_FILE")),
            Err(_) => None,
        };
        Ok(Self {
            database_url: required("DATABASE_URL")?,
            bind,
            app_origin,
            cookie_secure,
            invitation_ttl_hours,
            invitation_manual_delivery,
            invitation_mail_from,
            invitation_sendmail_path,
            sms,
            sms_platform: crate::sms::ProviderCredentials::from_env()
                .map_err(ConfigError::Invalid)?,
            portal_mock_payments,
            router_writes_enabled,
            radius_token_sha256,
            radius_source_check,
            plan_router_check,
            backup_status_file,
            hosts: crate::host::HostPlan::from_env().map_err(ConfigError::Invalid)?,
            session_idle: Duration::minutes(optional_number("SESSION_IDLE_MINUTES", 30_i64)?),
            session_absolute: Duration::hours(optional_number("SESSION_ABSOLUTE_HOURS", 12_i64)?),
            max_failed_logins: optional_number("MAX_FAILED_LOGINS", 5)?,
            lockout_minutes: optional_number("LOCKOUT_MINUTES", 15)?,
            password_hash_concurrency: optional_number("PASSWORD_HASH_CONCURRENCY", 4_usize)?
                .max(1),
            trusted_proxies: Arc::new(
                TrustedProxies::parse(&env::var("TRUSTED_PROXIES").unwrap_or_default())
                    .map_err(ConfigError::TrustedProxies)?,
            ),
            keyring: Arc::new(keyring),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{mock_payments_allowed, parse_mock_flag};

    #[test]
    fn the_mock_flag_is_parsed_strictly() {
        // Missing configuration is off.
        assert_eq!(parse_mock_flag(None), Some(false));
        assert_eq!(parse_mock_flag(Some("false")), Some(false));
        assert_eq!(parse_mock_flag(Some("true")), Some(true));
        // Invalid or ambiguous values fail closed (startup refused).
        for bad in [
            "", "TRUE", "True", "1", "0", "yes", "no", " true", "true ", "on",
        ] {
            assert_eq!(parse_mock_flag(Some(bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn production_shape_never_enables_the_mock() {
        // Production: secure cookies (the default) on any bind.
        for loopback in [true, false] {
            assert!(!mock_payments_allowed(true, true, loopback));
            assert!(mock_payments_allowed(false, true, loopback));
        }
        // Development and automated tests keep it: insecure cookies on loopback.
        assert!(mock_payments_allowed(true, false, true));
    }

    #[test]
    fn mock_payments_are_refused_outside_local_development() {
        // Off is always fine.
        for (secure, loopback) in [(true, true), (true, false), (false, true), (false, false)] {
            assert!(mock_payments_allowed(false, secure, loopback));
        }
        // On: only insecure cookies on a loopback bind (the e2e setup).
        assert!(mock_payments_allowed(true, false, true));
        assert!(!mock_payments_allowed(true, true, true));
        assert!(!mock_payments_allowed(true, true, false));
        assert!(!mock_payments_allowed(true, false, false));
    }
}
