//! API login.
//!
//! RouterOS 6.43 and later (all of v7) accept `/login =name= =password=`.
//! Older routers answer that with `!done =ret=<challenge>` and expect an MD5
//! challenge response instead. That scheme is obsolete and weak, so it is
//! refused unless explicitly allowed for a router that cannot be upgraded.
//!
//! The password travels in clear on the plain API port (8728); production
//! connections must use API-SSL (8729) once the TLS transport is in place.

use crate::command::Command;
use crate::connection::Connection;
use crate::error::{Error, Result};
use md5::{Digest, Md5};
use std::fmt;

/// A router password. Never printed by `Debug`.
#[derive(Clone)]
pub struct Password(String);

impl Password {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// Logs in on a fresh connection.
pub async fn login(
    connection: &Connection,
    username: &str,
    password: &Password,
    allow_legacy: bool,
) -> Result<()> {
    let command = Command::new("/login")?
        .attr("name", username)?
        .attr("password", password.expose())?;
    let response = match connection.execute(&command).await {
        Ok(response) => response,
        Err(Error::Trap(trap)) => {
            tracing::info!(category = ?trap.category, "router refused login");
            return Err(Error::AuthenticationFailed);
        }
        Err(error) => return Err(error),
    };
    let Some(challenge) = response.done.get("ret") else {
        return Ok(());
    };
    if !allow_legacy {
        return Err(Error::LegacyLoginRefused);
    }
    let challenge =
        decode_hex(challenge).ok_or_else(|| Error::Protocol("invalid login challenge".into()))?;
    let command = Command::new("/login")?
        .attr("name", username)?
        .attr("response", legacy_response(password.expose(), &challenge))?;
    match connection.execute(&command).await {
        Ok(_) => Ok(()),
        Err(Error::Trap(_)) => Err(Error::AuthenticationFailed),
        Err(error) => Err(error),
    }
}

/// `00` followed by hex MD5 of `0x00 || password || challenge`.
fn legacy_response(password: &str, challenge: &[u8]) -> String {
    let mut md5 = Md5::new();
    md5.update([0_u8]);
    md5.update(password.as_bytes());
    md5.update(challenge);
    let digest = md5.finalize();
    let mut out = String::with_capacity(34);
    out.push_str("00");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || text.len() > 256 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn legacy_response_matches_reference_implementation() {
        // MD5(0x00 || "" || 16 zero bytes), as computed by RouterOS clients.
        let challenge = [0_u8; 16];
        let mut md5 = Md5::new();
        md5.update([0_u8; 17]);
        let expected: String = md5.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(legacy_response("", &challenge), format!("00{expected}"));
        assert_eq!(legacy_response("pw", &challenge).len(), 34);
    }

    #[test]
    fn hex_decoding() {
        assert_eq!(decode_hex("00ff10"), Some(vec![0, 255, 16]));
        assert_eq!(decode_hex("0"), None);
        assert_eq!(decode_hex("zz"), None);
    }

    #[test]
    fn password_debug_is_redacted() {
        assert_eq!(
            format!("{:?}", Password::new("hunter2")),
            "Password(<redacted>)"
        );
    }
}
