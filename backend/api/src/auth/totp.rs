//! Time-based one-time passwords (RFC 6238: HMAC-SHA1, 6 digits, 30 s),
//! compatible with Google Authenticator, Microsoft Authenticator and Authy.

use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use sha1::Sha1;
use subtle::ConstantTimeEq;

pub const SECRET_BYTES: usize = 20;
const STEP_SECONDS: u64 = 30;
const DIGITS: u32 = 6;
/// Accept the previous and next 30-second window to allow for clock drift.
const WINDOW: i64 = 1;

pub fn generate_secret() -> Vec<u8> {
    let mut secret = vec![0_u8; SECRET_BYTES];
    OsRng.fill_bytes(&mut secret);
    secret
}

fn code_at(secret: &[u8], counter: u64) -> Option<u32> {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).ok()?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let slice: [u8; 4] = digest.get(offset..offset + 4)?.try_into().ok()?;
    let binary = u32::from_be_bytes(slice) & 0x7fff_ffff;
    Some(binary % 10_u32.pow(DIGITS))
}

/// The 6-digit code for `unix_seconds` (used by tests and enrolment checks).
pub fn code_for(secret: &[u8], unix_seconds: u64) -> Option<String> {
    code_at(secret, unix_seconds / STEP_SECONDS).map(|c| format!("{c:06}"))
}

/// Checks `code` against the current window and its neighbours, in constant
/// time per comparison.
pub fn verify(secret: &[u8], code: &str, unix_seconds: u64) -> bool {
    matching_step(secret, code, unix_seconds).is_some()
}

pub fn matching_step(secret: &[u8], code: &str, unix_seconds: u64) -> Option<i64> {
    let code = code.trim();
    if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let counter = i64::try_from(unix_seconds / STEP_SECONDS).ok()?;
    let mut matched = None;
    for delta in -WINDOW..=WINDOW {
        let Ok(step) = u64::try_from(counter + delta) else {
            continue;
        };
        if let Some(expected) = code_at(secret, step) {
            if format!("{expected:06}")
                .as_bytes()
                .ct_eq(code.as_bytes())
                .unwrap_u8()
                == 1
            {
                matched = i64::try_from(step).ok();
            }
        }
    }
    matched
}

/// RFC 4648 base32 without padding, as authenticator apps expect.
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// `otpauth://` URI for QR codes. The issuer and account are percent-encoded.
pub fn otpauth_uri(issuer: &str, account: &str, secret: &[u8]) -> String {
    fn encode(value: &str) -> String {
        value
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    char::from(b).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
    format!(
        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits=6&period=30",
        encode(issuer),
        encode(account),
        base32(secret),
        encode(issuer)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238 appendix B, SHA-1 secret "12345678901234567890".
    const RFC_SECRET: &[u8] = b"12345678901234567890";

    #[test]
    fn rfc6238_vectors() {
        // RFC lists 8-digit codes; the last 6 digits are the 6-digit codes.
        assert_eq!(code_for(RFC_SECRET, 59).as_deref(), Some("287082"));
        assert_eq!(
            code_for(RFC_SECRET, 1_111_111_109).as_deref(),
            Some("081804")
        );
        assert_eq!(
            code_for(RFC_SECRET, 1_234_567_890).as_deref(),
            Some("005924")
        );
        assert_eq!(
            code_for(RFC_SECRET, 2_000_000_000).as_deref(),
            Some("279037")
        );
    }

    #[test]
    fn verify_accepts_neighbouring_windows_only() {
        let now = 1_700_000_000;
        let code = code_for(RFC_SECRET, now).unwrap();
        assert!(verify(RFC_SECRET, &code, now));
        assert!(verify(RFC_SECRET, &code, now + 30));
        assert!(!verify(RFC_SECRET, &code, now + 120));
        assert!(!verify(RFC_SECRET, "12345", now));
        assert!(!verify(RFC_SECRET, "abcdef", now));
    }

    #[test]
    fn base32_matches_rfc4648() {
        assert_eq!(base32(b""), "");
        assert_eq!(base32(b"f"), "MY");
        assert_eq!(base32(b"fo"), "MZXQ");
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
    }

    #[test]
    fn uri_is_encoded() {
        let uri = otpauth_uri("Stemic ISP", "a@b.co", b"12345678901234567890");
        assert!(uri.starts_with(
            "otpauth://totp/Stemic%20ISP:a%40b.co?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        ));
    }
}
