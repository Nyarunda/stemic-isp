//! Public intake of M-Pesa payment confirmations (Phase 6C, slice 2, part B1).
//!
//! A confirmation is only a claim. It is stored as a `pending` receipt and can
//! credit nothing until it is verified (Transaction Status or a person, part
//! B2). This module never contacts Safaricom and never creates a payment.
//!
//! Everything that depends on Safaricom's wire format lives in [`contract`]
//! and nowhere else. It is written from general knowledge and is NOT yet
//! checked against the official Daraja text: the owner must do that, and fix
//! only that module and its tests if anything differs.

use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::mpesa_receipts::NewReceipt;

/// Secret names. All under `mpesa.`, so only the owner-only M-Pesa routes can
/// touch them. The values are never returned or logged after creation.
pub fn callback_secret_name(environment: &str) -> String {
    format!("mpesa.callback.{environment}")
}
pub const ALLOWED_IPS_SECRET: &str = "mpesa.callback_ips";

/// Length of a callback token in characters: 32 random bytes, lowercase hex.
pub const TOKEN_CHARS: usize = 64;

pub fn token_shaped(token: &str) -> bool {
    token.len() == TOKEN_CHARS
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The most a confirmation body may be. Real ones are a few hundred bytes.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    NotAnObject,
    Missing(&'static str),
    Invalid(&'static str),
}

impl ParseError {
    /// A short code for the audit trail. Never contains payload content.
    pub fn code(&self) -> String {
        match self {
            Self::NotAnObject => "not_an_object".into(),
            Self::Missing(field) => format!("missing_{}", field.to_ascii_lowercase()),
            Self::Invalid(field) => format!("invalid_{}", field.to_ascii_lowercase()),
        }
    }
}

/// Safaricom's wire format, in one place.
pub mod contract {
    use super::*;

    // Field names of a confirmation (UNVERIFIED: owner to check).
    pub const F_TRANS_ID: &str = "TransID";
    pub const F_TRANS_TIME: &str = "TransTime";
    pub const F_AMOUNT: &str = "TransAmount";
    pub const F_SHORTCODE: &str = "BusinessShortCode";
    pub const F_BILL_REF: &str = "BillRefNumber";

    /// TransTime is `yyyyMMddHHmmss` in local (East Africa) time, UTC+3
    /// (UNVERIFIED). It is informational only: matching never uses it.
    pub const TRANS_TIME_UTC_OFFSET_HOURS: i8 = 3;

    /// The body to answer with once a confirmation is stored (UNVERIFIED).
    pub fn acknowledgement() -> Value {
        serde_json::json!({ "ResultCode": 0, "ResultDesc": "Accepted" })
    }

    fn text(object: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
        match object.get(name)? {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    /// Money as written by Safaricom ("100", "100.00" or a JSON number) in
    /// minor units, or nothing. More than two decimals is refused, never rounded.
    pub fn amount_minor(text: &str) -> Option<i64> {
        let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty() || !digits(whole) || !digits(frac) || whole.len() > 12 {
            return None;
        }
        let frac = frac.trim_end_matches('0');
        if frac.len() > 2 {
            return None;
        }
        let whole: i64 = whole.parse().ok()?;
        let frac: i64 = format!("{frac:0<2}").parse().ok()?;
        let total = whole.checked_mul(100)?.checked_add(frac)?;
        (total > 0).then_some(total)
    }

    pub fn trans_time(text: &str) -> Option<OffsetDateTime> {
        if text.len() != 14 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n = |range: std::ops::Range<usize>| text[range].parse::<i32>().ok();
        let date = time::Date::from_calendar_date(
            n(0..4)?,
            time::Month::try_from(u8::try_from(n(4..6)?).ok()?).ok()?,
            u8::try_from(n(6..8)?).ok()?,
        )
        .ok()?;
        let clock = time::Time::from_hms(
            u8::try_from(n(8..10)?).ok()?,
            u8::try_from(n(10..12)?).ok()?,
            u8::try_from(n(12..14)?).ok()?,
        )
        .ok()?;
        let offset = time::UtcOffset::from_hms(TRANS_TIME_UTC_OFFSET_HOURS, 0, 0).ok()?;
        Some(time::PrimitiveDateTime::new(date, clock).assume_offset(offset))
    }

    pub fn parse_confirmation(body: &[u8]) -> Result<Parsed, ParseError> {
        let value: Value = serde_json::from_slice(body).map_err(|_| ParseError::NotAnObject)?;
        let object = value.as_object().ok_or(ParseError::NotAnObject)?;
        let trans_id = text(object, F_TRANS_ID).ok_or(ParseError::Missing(F_TRANS_ID))?;
        let raw_time = text(object, F_TRANS_TIME).ok_or(ParseError::Missing(F_TRANS_TIME))?;
        let raw_amount = text(object, F_AMOUNT).ok_or(ParseError::Missing(F_AMOUNT))?;
        let shortcode = text(object, F_SHORTCODE).ok_or(ParseError::Missing(F_SHORTCODE))?;
        let bill_ref = text(object, F_BILL_REF).filter(|s| !s.is_empty());
        let amount = amount_minor(&raw_amount).ok_or(ParseError::Invalid(F_AMOUNT))?;
        let trans_time = trans_time(&raw_time).ok_or(ParseError::Invalid(F_TRANS_TIME))?;
        // What identifies this receipt, in a fixed form. The raw body is never
        // kept, and a retry with different spacing must not look like a conflict.
        let canonical = format!(
            "{trans_id}|{shortcode}|{amount}|{}|{raw_time}",
            bill_ref.as_deref().unwrap_or("")
        );
        let digest: [u8; 32] = Sha256::digest(canonical.as_bytes()).into();
        Ok(Parsed {
            shortcode,
            trans_id,
            trans_time,
            amount_minor: amount,
            bill_ref,
            payload_sha256: digest,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Parsed {
    pub shortcode: String,
    pub trans_id: String,
    pub trans_time: OffsetDateTime,
    pub amount_minor: i64,
    pub bill_ref: Option<String>,
    pub payload_sha256: [u8; 32],
}

impl Parsed {
    /// The payer's phone number is deliberately not kept: matching uses the
    /// account number, and a phone number adds nothing but personal data.
    pub fn into_receipt(self, environment: &str) -> NewReceipt {
        NewReceipt {
            environment: environment.into(),
            shortcode: self.shortcode,
            trans_id: self.trans_id,
            trans_time: self.trans_time,
            amount_minor: self.amount_minor,
            bill_ref: self.bill_ref,
            msisdn_hint: None,
            payload_sha256: self.payload_sha256,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::contract::*;
    use super::*;

    fn body(extra: &str) -> Vec<u8> {
        format!(
            r#"{{"TransID":"SGL1234ABC","TransTime":"20260101123000","TransAmount":"1500.50","BusinessShortCode":"123456","BillRefNumber":"1042"{extra}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn a_good_confirmation_is_read_in_minor_units() {
        let parsed = parse_confirmation(&body("")).unwrap();
        assert_eq!(parsed.amount_minor, 150_050);
        assert_eq!(parsed.trans_id, "SGL1234ABC");
        assert_eq!(parsed.bill_ref.as_deref(), Some("1042"));
        assert_eq!(parsed.trans_time.unix_timestamp(), 1_767_259_800);
    }

    #[test]
    fn extra_fields_including_a_phone_number_are_ignored_and_not_kept() {
        let with =
            parse_confirmation(&body(r#","MSISDN":"254700000000","FirstName":"A""#)).unwrap();
        let without = parse_confirmation(&body("")).unwrap();
        assert_eq!(with.payload_sha256, without.payload_sha256);
        assert_eq!(with.into_receipt("sandbox").msisdn_hint, None);
    }

    #[test]
    fn amounts_are_exact_or_refused() {
        assert_eq!(amount_minor("100"), Some(10_000));
        assert_eq!(amount_minor("100.0"), Some(10_000));
        assert_eq!(amount_minor("100.10"), Some(10_010));
        assert_eq!(amount_minor("100.100"), Some(10_010));
        assert_eq!(amount_minor("100.001"), None);
        assert_eq!(amount_minor("0"), None);
        assert_eq!(amount_minor("-1"), None);
        assert_eq!(amount_minor("1e3"), None);
        assert_eq!(amount_minor(""), None);
    }

    #[test]
    fn a_json_number_amount_is_accepted() {
        let raw = br#"{"TransID":"SGL1234ABC","TransTime":"20260101123000","TransAmount":100,"BusinessShortCode":123456}"#;
        let parsed = parse_confirmation(raw).unwrap();
        assert_eq!(parsed.amount_minor, 10_000);
        assert_eq!(parsed.shortcode, "123456");
    }

    #[test]
    fn malformed_confirmations_are_refused_with_a_code_and_no_content() {
        assert_eq!(
            parse_confirmation(b"[]").unwrap_err(),
            ParseError::NotAnObject
        );
        assert_eq!(
            parse_confirmation(b"nope").unwrap_err(),
            ParseError::NotAnObject
        );
        assert_eq!(
            parse_confirmation(br#"{"TransID":"X"}"#)
                .unwrap_err()
                .code(),
            "missing_transtime"
        );
        let bad_time = br#"{"TransID":"SGL1234ABC","TransTime":"2026-01-01","TransAmount":"1","BusinessShortCode":"123456"}"#;
        assert_eq!(
            parse_confirmation(bad_time).unwrap_err().code(),
            "invalid_transtime"
        );
    }

    #[test]
    fn tokens_must_have_the_expected_shape() {
        assert!(token_shaped(&"a1".repeat(32)));
        assert!(!token_shaped(&"A1".repeat(32)));
        assert!(!token_shaped("short"));
        assert!(!token_shaped(&"g".repeat(64)));
    }
}
