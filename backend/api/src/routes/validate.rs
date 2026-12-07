//! Input validation shared by routes. The database repeats these rules as
//! CHECK constraints; validating here gives clear messages.

use crate::error::{ApiError, ApiResult};

pub fn normalise_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let valid = email.len() <= 254
        && match email.split_once('@') {
            Some((local, domain)) => {
                !local.is_empty()
                    && domain.contains('.')
                    && !domain.starts_with('.')
                    && !domain.ends_with('.')
                    && !email.chars().any(char::is_whitespace)
                    && !domain.contains('@')
            }
            None => false,
        };
    if valid {
        Ok(email)
    } else {
        Err(ApiError::BadRequest("enter a valid email address".into()))
    }
}

pub fn validate_display_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(ApiError::BadRequest(
            "name must be 1 to 200 characters".into(),
        ));
    }
    Ok(name.to_string())
}

pub fn validate_slug(slug: &str) -> ApiResult<String> {
    let slug = slug.trim().to_lowercase();
    let bytes = slug.as_bytes();
    let ok_char = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-';
    let valid = (3..=63).contains(&bytes.len())
        && bytes.iter().all(ok_char)
        && bytes.first().is_some_and(|b| *b != b'-')
        && bytes.last().is_some_and(|b| *b != b'-');
    if valid {
        Ok(slug)
    } else {
        Err(ApiError::BadRequest(
            "slug must be 3 to 63 lowercase letters, digits or hyphens, not starting or ending with a hyphen".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails() {
        assert_eq!(
            normalise_email("  Grace@Example.CO.ke ").unwrap(),
            "grace@example.co.ke"
        );
        assert!(normalise_email("no-at-sign").is_err());
        assert!(normalise_email("a@b").is_err());
        assert!(normalise_email("a b@c.co").is_err());
        assert!(normalise_email("a@b@c.co").is_err());
    }

    #[test]
    fn slugs() {
        assert_eq!(validate_slug("OxyWiFi").unwrap(), "oxywifi");
        assert!(validate_slug("ab").is_err());
        assert!(validate_slug("-bad").is_err());
        assert!(validate_slug("bad_slug").is_err());
    }
}
