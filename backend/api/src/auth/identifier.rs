//! Sign-in identifiers: an email address, a mobile number or a username.
//!
//! * Contains `@`: an email address (lower-cased).
//! * Starts with a letter: a username (lower-cased), 3-32 of `a-z 0-9 . _ -`.
//! * Otherwise a mobile number, normalised to E.164. Local Kenyan forms are
//!   accepted: `0712 345 678`, `712345678`, `254712345678`, `+254 712-345-678`
//!   all become `+254712345678`.

/// Country calling code applied to local numbers.
pub const DEFAULT_COUNTRY_CODE: &str = "254";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identifier {
    Email(String),
    Phone(String),
    Username(String),
}

impl Identifier {
    pub fn parse(input: &str) -> Option<Self> {
        let value = input.trim();
        if value.is_empty() || value.len() > 254 {
            return None;
        }
        if value.contains('@') {
            return Some(Self::Email(value.to_lowercase()));
        }
        if value.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return normalise_username(value).map(Self::Username);
        }
        normalise_phone(value).map(Self::Phone)
    }

    /// The `p_kind` argument of `isp.auth_credentials_by`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Email(_) => "email",
            Self::Phone(_) => "phone",
            Self::Username(_) => "username",
        }
    }

    pub fn value(&self) -> &str {
        match self {
            Self::Email(v) | Self::Phone(v) | Self::Username(v) => v,
        }
    }
}

pub fn normalise_username(input: &str) -> Option<String> {
    let value = input.trim().to_lowercase();
    let mut bytes = value.bytes();
    let valid = (3..=32).contains(&value.len())
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    valid.then_some(value)
}

/// A mobile number in E.164 form (`+` and 8-15 digits).
pub fn normalise_phone(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let international = trimmed.starts_with('+');
    let mut digits = String::with_capacity(16);
    for (i, c) in trimmed.chars().enumerate() {
        match c {
            '0'..='9' => digits.push(c),
            '+' if i == 0 => {}
            ' ' | '-' | '(' | ')' | '.' => {}
            _ => return None,
        }
    }
    let e164 = if international {
        digits
    } else if let Some(local) = digits.strip_prefix('0') {
        // 0712345678 -> 254712345678
        if local.len() != 9 {
            return None;
        }
        format!("{DEFAULT_COUNTRY_CODE}{local}")
    } else if digits.len() == 9 {
        // 712345678
        format!("{DEFAULT_COUNTRY_CODE}{digits}")
    } else {
        // 254712345678 or another country code without '+'
        digits
    };
    let valid = (8..=15).contains(&e164.len()) && !e164.starts_with('0');
    valid.then(|| format!("+{e164}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kenyan_numbers_in_every_common_form() {
        for input in [
            "0712345678",
            "0712 345 678",
            "712345678",
            "254712345678",
            "+254712345678",
            "+254 712-345-678",
            "(0712) 345678",
        ] {
            assert_eq!(
                normalise_phone(input).as_deref(),
                Some("+254712345678"),
                "{input}"
            );
        }
        assert_eq!(
            normalise_phone("0112345678").as_deref(),
            Some("+254112345678")
        );
        assert_eq!(
            normalise_phone("+256772123456").as_deref(),
            Some("+256772123456")
        );
    }

    #[test]
    fn invalid_numbers_are_rejected() {
        for input in [
            "",
            "07123",
            "071234567890",
            "+0712345678",
            "07a2345678",
            "++254712345678",
            "1234",
        ] {
            assert_eq!(normalise_phone(input), None, "{input}");
        }
    }

    #[test]
    fn identifiers_are_classified() {
        assert_eq!(
            Identifier::parse(" Owner@ISP.co.ke "),
            Some(Identifier::Email("owner@isp.co.ke".into()))
        );
        assert_eq!(
            Identifier::parse("0712 345 678"),
            Some(Identifier::Phone("+254712345678".into()))
        );
        assert_eq!(
            Identifier::parse("Support.Jane"),
            Some(Identifier::Username("support.jane".into()))
        );
        assert_eq!(Identifier::parse("jo"), None);
        assert_eq!(Identifier::parse("bad name"), None);
        assert_eq!(Identifier::parse(""), None);
        assert_eq!(
            Identifier::parse("Support.Jane").unwrap().kind(),
            "username"
        );
    }

    #[test]
    fn usernames() {
        assert_eq!(normalise_username("Ops_1").as_deref(), Some("ops_1"));
        assert_eq!(normalise_username("1ops"), None);
        assert_eq!(normalise_username(&"a".repeat(33)), None);
    }
}
