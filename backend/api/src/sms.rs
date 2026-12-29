//! SMS sending, off unless an operator turns it on.
//!
//! `SMS_ENABLED=true` plus `SMS_SENDER_COMMAND=/absolute/path/to/sender`
//! switches it on. The platform never talks to an SMS provider itself: it
//! runs the operator's sender program, the same trust model as the
//! invitation mail relay:
//!
//! * the program is a fixed absolute path, started directly (no shell) with
//!   a cleared environment and the arguments `--to <E.164 number>` and, if
//!   configured, `--sender <sender id>`;
//! * the message text arrives on standard input; the exit status says
//!   whether the provider accepted it (0 means accepted);
//! * it has a hard time limit and is killed if it hangs;
//! * at most [`MAX_CONCURRENT`] run at once, and a daily cap protects the
//!   operator's SMS budget.
//!
//! `infrastructure/sms/africastalking-send.sh` is a ready sender for
//! Africa's Talking. Any other provider only needs a program with the same
//! contract.
//!
//! When disabled, nothing is sent and nothing is spawned. Phone numbers are
//! masked in logs and message text is never logged.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// Longest message accepted: one standard SMS.
pub const MAX_TEXT: usize = 160;
/// Sender programs running at the same time.
pub const MAX_CONCURRENT: usize = 4;
/// How long a message waits for a free slot before it is refused.
const SLOT_WAIT: Duration = Duration::from_secs(5);
/// Public verification senders running at the same time, apart from the
/// slots above so a flood of public requests cannot starve staff messages.
pub const PUBLIC_MAX_CONCURRENT: usize = 2;
/// Public requests wait less: an anonymous caller must not hold a request open.
const PUBLIC_SLOT_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmsConfig {
    pub enabled: bool,
    /// Absolute path of the sender program; set when enabled.
    pub command: String,
    /// Alphanumeric sender name (at most 11 characters), if the provider
    /// supports one.
    pub sender_id: Option<String>,
    pub timeout: Duration,
    /// Messages per UTC day across the platform.
    pub daily_limit: u32,
    /// Public support verification messages per UTC day across the platform.
    /// Separate from `daily_limit`; 0 (the default) means none may be sent.
    pub public_daily_limit: u32,
}

impl Default for SmsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            command: String::new(),
            sender_id: None,
            timeout: Duration::from_secs(15),
            daily_limit: 500,
            public_daily_limit: 0,
        }
    }
}

fn number(name: &'static str, default: u64, min: u64, max: u64) -> Result<u64, &'static str> {
    match std::env::var(name) {
        Err(_) => Ok(default),
        Ok(value) if value.is_empty() => Ok(default),
        Ok(value) => value
            .parse::<u64>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or(name),
    }
}

impl SmsConfig {
    /// Reads `SMS_ENABLED`, `SMS_SENDER_COMMAND`, `SMS_SENDER_ID`,
    /// `SMS_TIMEOUT_SECONDS` and `SMS_DAILY_LIMIT`. The error names the
    /// invalid variable.
    pub fn from_env() -> Result<Self, &'static str> {
        let enabled = match std::env::var("SMS_ENABLED").as_deref() {
            Err(_) | Ok("") | Ok("false") => false,
            Ok("true") => true,
            Ok(_) => return Err("SMS_ENABLED"),
        };
        let command = std::env::var("SMS_SENDER_COMMAND").unwrap_or_default();
        let sender_id = std::env::var("SMS_SENDER_ID")
            .ok()
            .filter(|value| !value.is_empty());
        let config = Self {
            enabled,
            command,
            sender_id,
            timeout: Duration::from_secs(number("SMS_TIMEOUT_SECONDS", 15, 1, 60)?),
            daily_limit: u32::try_from(number("SMS_DAILY_LIMIT", 500, 1, 1_000_000)?)
                .map_err(|_| "SMS_DAILY_LIMIT")?,
            public_daily_limit: u32::try_from(number(
                "PUBLIC_SUPPORT_SMS_DAILY_LIMIT",
                0,
                0,
                100_000,
            )?)
            .map_err(|_| "PUBLIC_SUPPORT_SMS_DAILY_LIMIT")?,
        };
        config.validate()?;
        Ok(config)
    }

    /// When enabled, the sender must be an absolute path and the sender id
    /// plain alphanumeric.
    pub fn validate(&self) -> Result<(), &'static str> {
        if let Some(id) = &self.sender_id {
            if id.is_empty() || id.len() > 11 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err("SMS_SENDER_ID");
            }
        }
        if self.enabled && !std::path::Path::new(&self.command).is_absolute() {
            return Err("SMS_SENDER_COMMAND");
        }
        Ok(())
    }
}

/// A mobile number in international form: `+` and 8 to 15 digits, not
/// starting with 0.
pub fn valid_phone(phone: &str) -> bool {
    let Some(digits) = phone.strip_prefix('+') else {
        return false;
    };
    (8..=15).contains(&digits.len())
        && !digits.starts_with('0')
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Printable ASCII only (plus newline), so the text is one plain-GSM
/// message and cannot smuggle control characters into the sender.
pub fn valid_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_TEXT
        && text
            .bytes()
            .all(|b| (0x20..=0x7e).contains(&b) || b == b'\n')
}

/// `+254712345678` becomes `+254***678` for logs.
pub fn mask(phone: &str) -> String {
    if phone.len() < 8 {
        return "***".into();
    }
    format!("{}***{}", &phone[..4], &phone[phone.len() - 3..])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The sender program accepted the message (not proof of delivery).
    Sent,
    /// SMS is switched off; nothing was sent.
    Disabled,
    /// Today's limit is used up.
    DailyLimit,
    /// Invalid number or text, no free slot, the sender failed or timed out.
    Failed,
}

/// What happened to a public verification message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicSend {
    /// Nothing was started: SMS is off, the number or text was invalid, or no
    /// public slot was free. The reserved allowance may be given back.
    NotAttempted,
    /// The sender program accepted the message.
    Sent,
    /// The sender ran but did not accept in time, or failed. The message may
    /// have reached the provider, so the allowance stays spent.
    Uncertain,
}

pub struct Sms {
    config: SmsConfig,
    slots: Arc<Semaphore>,
    public_slots: Arc<Semaphore>,
    day: Mutex<(time::Date, u32)>,
}

impl std::fmt::Debug for Sms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sms")
            .field("enabled", &self.config.enabled)
            .finish_non_exhaustive()
    }
}

impl Sms {
    pub fn new(config: SmsConfig) -> Self {
        Self {
            config,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT)),
            public_slots: Arc::new(Semaphore::new(PUBLIC_MAX_CONCURRENT)),
            day: Mutex::new((time::OffsetDateTime::now_utc().date(), 0)),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// The platform's public support allowance per UTC day (0 = none).
    pub fn public_daily_limit(&self) -> u32 {
        self.config.public_daily_limit
    }

    /// Sends a public support verification code through the platform's own
    /// account. It uses its own concurrency slots and never touches the shared
    /// daily counter: the caller reserves allowance in the database first and
    /// decides what to do with it from the result.
    pub async fn send_public(&self, to: &str, text: &str) -> PublicSend {
        if !self.config.enabled || !valid_phone(to) || !valid_text(text) {
            return PublicSend::NotAttempted;
        }
        let slot = self.public_slots.clone().acquire_owned();
        let Ok(Ok(permit)) = tokio::time::timeout(PUBLIC_SLOT_WAIT, slot).await else {
            return PublicSend::NotAttempted;
        };
        let command = self.config.command.clone();
        let sender = self.config.sender_id.clone();
        let timeout = self.config.timeout;
        let phone = to.to_string();
        let text = text.to_string();
        let accepted = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            run_sender(&command, sender.as_deref(), None, &phone, &text, timeout)
        })
        .await
        .unwrap_or(false);
        if accepted {
            PublicSend::Sent
        } else {
            tracing::warn!(to = %mask(to), "public support SMS sender failed");
            PublicSend::Uncertain
        }
    }

    /// Counts a message against today's limit.
    fn reserve(&self) -> bool {
        let today = time::OffsetDateTime::now_utc().date();
        let mut day = self.day.lock().unwrap_or_else(PoisonError::into_inner);
        if day.0 != today {
            *day = (today, 0);
        }
        if day.1 >= self.config.daily_limit {
            return false;
        }
        day.1 += 1;
        true
    }

    /// Sends `text` to `to` through the platform's own account. Does nothing
    /// unless SMS is enabled.
    pub async fn send(&self, to: &str, text: &str) -> Outcome {
        self.send_inner(None, self.config.sender_id.clone(), to, text)
            .await
    }

    /// Sends through an ISP's own provider account. The credentials reach the
    /// sender program only on its standard input (`--stdin-credentials`).
    pub async fn send_with_credentials(
        &self,
        credentials: &ProviderCredentials,
        sender_id: Option<&str>,
        to: &str,
        text: &str,
    ) -> Outcome {
        self.send_inner(
            Some(credentials.stdin_block()),
            sender_id.map(str::to_string),
            to,
            text,
        )
        .await
    }

    async fn send_inner(
        &self,
        credentials: Option<String>,
        sender_id: Option<String>,
        to: &str,
        text: &str,
    ) -> Outcome {
        if !self.config.enabled {
            return Outcome::Disabled;
        }
        if !valid_phone(to) || !valid_text(text) {
            return Outcome::Failed;
        }
        let slot = self.slots.clone().acquire_owned();
        let Ok(Ok(permit)) = tokio::time::timeout(SLOT_WAIT, slot).await else {
            return Outcome::Failed;
        };
        if !self.reserve() {
            tracing::warn!("SMS daily limit reached");
            return Outcome::DailyLimit;
        }
        let command = self.config.command.clone();
        let sender = sender_id;
        let timeout = self.config.timeout;
        let phone = to.to_string();
        let text = text.to_string();
        let accepted = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            run_sender(
                &command,
                sender.as_deref(),
                credentials.as_deref(),
                &phone,
                &text,
                timeout,
            )
        })
        .await
        .unwrap_or(false);
        if accepted {
            Outcome::Sent
        } else {
            tracing::warn!(to = %mask(to), "SMS sender failed");
            Outcome::Failed
        }
    }
}

/// An ISP's own provider login. Never logged, audited or shown.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderCredentials {
    pub username: String,
    pub api_key: String,
}

impl ProviderCredentials {
    /// The platform's login from `SMS_PLATFORM_USERNAME` and `SMS_PLATFORM_API_KEY`: none when
    /// both are unset, an error naming the variables when only one is set or the pair is invalid.
    pub fn from_env() -> Result<Option<Self>, &'static str> {
        let username = std::env::var("SMS_PLATFORM_USERNAME").unwrap_or_default();
        let api_key = std::env::var("SMS_PLATFORM_API_KEY").unwrap_or_default();
        if username.is_empty() && api_key.is_empty() {
            return Ok(None);
        }
        let credentials = Self { username, api_key };
        if credentials.valid() {
            Ok(Some(credentials))
        } else {
            Err("SMS_PLATFORM_USERNAME / SMS_PLATFORM_API_KEY")
        }
    }
}

impl std::fmt::Debug for ProviderCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderCredentials(..)")
    }
}

impl ProviderCredentials {
    /// Printable ASCII without spaces, so a value can never carry a new line.
    pub fn valid(&self) -> bool {
        let ok = |v: &str| (1..=100).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_graphic());
        ok(&self.username) && ok(&self.api_key)
    }

    fn stdin_block(&self) -> String {
        format!(
            "AT_USERNAME={}\nAT_API_KEY={}\n\n",
            self.username, self.api_key
        )
    }
}

fn run_sender(
    command: &str,
    sender_id: Option<&str>,
    credentials: Option<&str>,
    to: &str,
    text: &str,
    timeout: Duration,
) -> bool {
    let mut process = Command::new(command);
    process.args(["--to", to]);
    if let Some(id) = sender_id {
        process.args(["--sender", id]);
    }
    if credentials.is_some() {
        process.arg("--stdin-credentials");
    }
    let Ok(mut child) = process
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let written = child.stdin.take().is_some_and(|mut input| {
        // Dropping the handle closes stdin so the program sees end of input.
        credentials.is_none_or(|block| input.write_all(block.as_bytes()).is_ok())
            && input.write_all(text.as_bytes()).is_ok()
    });
    if written {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(_) => break,
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("sms-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("send");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (path, dir)
    }

    fn config(command: &std::path::Path) -> SmsConfig {
        SmsConfig {
            enabled: true,
            command: command.to_string_lossy().into_owned(),
            sender_id: Some("STEMIC".into()),
            timeout: Duration::from_secs(5),
            daily_limit: 100,
            public_daily_limit: 0,
        }
    }

    #[test]
    fn numbers_text_and_masking() {
        assert!(valid_phone("+254712345678"));
        assert!(!valid_phone("0712345678"));
        assert!(!valid_phone("+0712345678"));
        assert!(!valid_phone("+2547123"));
        assert!(!valid_phone("+2547123456789012345"));
        assert!(!valid_phone("+254712345678\n--to +1"));
        assert!(valid_text("Your code is 123456."));
        assert!(!valid_text(""));
        assert!(!valid_text(&"x".repeat(161)));
        assert!(!valid_text("bell\u{7}"));
        assert!(!valid_text("café"));
        assert_eq!(mask("+254712345678"), "+254***678");
        assert_eq!(mask("+1"), "***");
    }

    #[test]
    fn configuration_is_validated() {
        let mut config = SmsConfig::default();
        assert_eq!(config.validate(), Ok(()), "disabled needs no sender");
        config.enabled = true;
        assert_eq!(config.validate(), Err("SMS_SENDER_COMMAND"));
        config.command = "relative/send".into();
        assert_eq!(config.validate(), Err("SMS_SENDER_COMMAND"));
        config.command = "/usr/local/bin/send-sms".into();
        assert_eq!(config.validate(), Ok(()));
        for bad in ["", "has space", "waytoolongsender", "a;b"] {
            config.sender_id = Some(bad.into());
            assert_eq!(config.validate(), Err("SMS_SENDER_ID"), "{bad:?}");
        }
        config.sender_id = Some("STEMIC".into());
        assert_eq!(config.validate(), Ok(()));
    }

    #[tokio::test]
    async fn disabled_sends_nothing_and_spawns_nothing() {
        let sms = Sms::new(SmsConfig {
            command: "/definitely/missing".into(),
            ..SmsConfig::default()
        });
        assert!(!sms.enabled());
        assert_eq!(sms.send("+254712345678", "hello").await, Outcome::Disabled);
    }

    #[tokio::test]
    async fn sender_receives_number_sender_id_and_text() {
        let (path, dir) = script(
            "printf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args\"\ncat > \"$(dirname \"$0\")/text\"",
        );
        let sms = Sms::new(config(&path));
        assert_eq!(
            sms.send("+254712345678", "Your code is 123456.").await,
            Outcome::Sent
        );
        let args = std::fs::read_to_string(dir.join("args")).unwrap();
        assert_eq!(args, "--to\n+254712345678\n--sender\nSTEMIC\n");
        assert_eq!(
            std::fs::read_to_string(dir.join("text")).unwrap(),
            "Your code is 123456."
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failures_and_invalid_input_are_not_sent() {
        let (path, dir) = script("exit 3");
        let sms = Sms::new(config(&path));
        assert_eq!(sms.send("+254712345678", "hi").await, Outcome::Failed);
        assert_eq!(sms.send("0712345678", "hi").await, Outcome::Failed);
        assert_eq!(sms.send("+254712345678", "").await, Outcome::Failed);

        let missing = Sms::new(SmsConfig {
            command: "/definitely/missing".into(),
            ..config(&path)
        });
        assert_eq!(missing.send("+254712345678", "hi").await, Outcome::Failed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_hanging_sender_is_killed_at_the_time_limit() {
        let (path, dir) = script("sleep 30");
        let sms = Sms::new(SmsConfig {
            timeout: Duration::from_millis(300),
            ..config(&path)
        });
        let started = Instant::now();
        assert_eq!(sms.send("+254712345678", "hi").await, Outcome::Failed);
        assert!(started.elapsed() < Duration::from_secs(5));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_daily_limit_stops_sending() {
        let (path, dir) = script("cat > /dev/null");
        let sms = Sms::new(SmsConfig {
            daily_limit: 2,
            public_daily_limit: 0,
            ..config(&path)
        });
        assert_eq!(sms.send("+254712345678", "1").await, Outcome::Sent);
        assert_eq!(sms.send("+254712345678", "2").await, Outcome::Sent);
        assert_eq!(sms.send("+254712345678", "3").await, Outcome::DailyLimit);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn the_public_path_has_its_own_limit_and_never_uses_the_shared_one() {
        let (path, dir) = script("cat > /dev/null");
        let sms = Sms::new(SmsConfig {
            daily_limit: 1,
            ..config(&path)
        });
        assert_eq!(sms.send("+254712345678", "1").await, Outcome::Sent);
        assert_eq!(sms.send("+254712345678", "2").await, Outcome::DailyLimit);
        // The shared allowance is spent, yet the public path still works,
        // and its own sends never move the shared counter.
        for _ in 0..3 {
            assert_eq!(
                sms.send_public("+254712345678", "code 123456").await,
                PublicSend::Sent
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_public_path_reports_not_attempted_or_uncertain() {
        let (fail, dir) = script("cat > /dev/null; exit 3");
        let sms = Sms::new(config(&fail));
        assert_eq!(
            sms.send_public("+254712345678", "x").await,
            PublicSend::Uncertain
        );
        assert_eq!(
            sms.send_public("0712345678", "x").await,
            PublicSend::NotAttempted
        );
        assert_eq!(
            sms.send_public("+254712345678", "caf\u{e9}").await,
            PublicSend::NotAttempted
        );
        let off = Sms::new(SmsConfig::default());
        assert_eq!(
            off.send_public("+254712345678", "x").await,
            PublicSend::NotAttempted
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
