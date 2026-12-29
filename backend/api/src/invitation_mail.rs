//! Submit invitation messages to an administrator-configured local mail relay.
//! The relay owns SMTP transport, TLS, retries and bounce handling. No shell,
//! credentials or token arguments; only a short bounded message on stdin.
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::state::AppState;

/// Longest an invitation waits for one of the relay submission slots.
const MAX_SLOT_WAIT: Duration = Duration::from_secs(5);

pub fn valid_mailbox(value: &str) -> bool {
    if value.len() > 254 || !value.is_ascii() {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub fn valid_https_origin(value: &str) -> bool {
    let Some(authority) = value.strip_prefix("https://") else {
        return false;
    };
    // An optional explicit port, e.g. https://isp.example.com:8443.
    let host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            if port.is_empty()
                || !port.bytes().all(|b| b.is_ascii_digit())
                || !port.parse::<u16>().is_ok_and(|p| p != 0)
            {
                return false;
            }
            host
        }
        None => authority,
    };
    !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
}

pub fn valid_local_origin(value: &str) -> bool {
    let Some(host) = value.strip_prefix("http://") else {
        return false;
    };
    let (host, port) = if let Some((host, port)) = host.rsplit_once(':') {
        (host, Some(port))
    } else {
        (host, None)
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
}

fn message(from: &str, to: &str, origin: &str, token: &str) -> Option<String> {
    if !valid_mailbox(from)
        || !valid_mailbox(to)
        || !valid_https_origin(origin)
        || token.len() != 43
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return None;
    }
    Some(format!(
        "From: {from}\r\nTo: {to}\r\nSubject: Stemic ISP invitation\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n\
         You have been invited to join an ISP on Stemic ISP.\r\n\
         Open the secure link below to review and accept the invitation.\r\n\
         {origin}/invite#{token}\r\n\
         If you did not expect this invitation, ignore it.\r\n"
    ))
}

fn submit(path: &str, from: &str, body: String) -> bool {
    // A fixed absolute executable path configured by the operator. -t reads
    // the sole validated recipient from the message; -i disables dot handling.
    let Ok(mut child) = Command::new(path)
        .args(["-i", "-t", "-f", from])
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut input| input.write_all(body.as_bytes()).is_ok());
    if written {
        let deadline = Instant::now() + Duration::from_secs(10);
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

/// True means the local relay accepted the message, not inbox delivery.
/// The permit stays with the blocking task if the HTTP request is cancelled.
pub async fn deliver(state: &AppState, email: &str, token: &str, isp_origin: Option<&str>) -> bool {
    let Some(from) = state.config.invitation_mail_from.as_ref() else {
        return false;
    };
    let Some(body) = message(
        from,
        email,
        isp_origin.unwrap_or(&state.config.app_origin),
        token,
    ) else {
        return false;
    };
    // A short burst waits for a submission slot instead of being marked failed.
    let slot = state.invitation_mail_slots.clone().acquire_owned();
    let Ok(Ok(permit)) = tokio::time::timeout(MAX_SLOT_WAIT, slot).await else {
        return false;
    };
    let path = state.config.invitation_sendmail_path.clone();
    let from = from.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        submit(&path, &from, body)
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn rejects_header_injection_and_non_https_origins() {
        assert!(!valid_mailbox("a@example.com\r\nBcc: b@example.com"));
        assert!(!valid_mailbox("a@example.com,b@example.com"));
        assert!(!valid_mailbox("a@-example.com"));
        assert!(valid_mailbox("owner+isp@example.co.ke"));
        assert!(!valid_https_origin("http://isp.example.com"));
        assert!(!valid_https_origin("https://isp.example.com/path"));
        assert!(!valid_https_origin(
            "https://isp.example.com@attacker.example"
        ));
        assert!(valid_https_origin("https://isp.example.com"));
        assert!(valid_https_origin("https://isp.example.com:8443"));
        assert!(!valid_https_origin("https://isp.example.com:"));
        assert!(!valid_https_origin("https://isp.example.com:0"));
        assert!(!valid_https_origin("https://isp.example.com:99999"));
        assert!(!valid_https_origin("https://isp.example.com:84/x"));
        assert!(valid_local_origin("http://127.0.0.1:5173"));
        assert!(!valid_local_origin("http://localhost.evil.example:5173"));
        assert!(!valid_local_origin("http://127.0.0.1:5173/path"));
    }

    #[test]
    fn message_uses_fragment_not_query_and_one_recipient() {
        let body = message(
            "no-reply@example.com",
            "owner@example.com",
            "https://isp.example.com",
            &"a".repeat(43),
        )
        .unwrap();
        assert!(body.contains("To: owner@example.com\r\n"));
        assert!(body.contains("https://isp.example.com/invite#"));
        assert!(!body.contains("Bcc:"));
        assert!(!body.contains("?token="));
    }

    #[cfg(unix)]
    #[test]
    fn relay_exit_status_is_respected() {
        assert!(submit("/bin/true", "no-reply@example.com", String::new()));
        assert!(!submit("/bin/false", "no-reply@example.com", String::new()));
        assert!(!submit(
            "/missing/sendmail",
            "no-reply@example.com",
            String::new()
        ));
    }
}
