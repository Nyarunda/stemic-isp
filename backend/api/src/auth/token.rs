//! Session tokens: 256 random bits, sent to the browser once in an HttpOnly
//! cookie. Only their SHA-256 hash is stored, so a database leak does not
//! yield usable sessions.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

pub const TOKEN_BYTES: usize = 32;

pub struct NewToken {
    /// Value for the cookie. Never logged or stored.
    pub cookie_value: String,
    pub hash: Vec<u8>,
}

pub fn generate() -> NewToken {
    let mut bytes = [0_u8; TOKEN_BYTES];
    OsRng.fill_bytes(&mut bytes);
    let cookie_value = URL_SAFE_NO_PAD.encode(bytes);
    let hash = Sha256::digest(bytes).to_vec();
    bytes.iter_mut().for_each(|b| *b = 0);
    NewToken { cookie_value, hash }
}

/// Hash of a cookie value, or `None` if it is not a well-formed token.
pub fn hash_cookie_value(value: &str) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(value.as_bytes()).ok()?;
    if bytes.len() != TOKEN_BYTES {
        return None;
    }
    Some(Sha256::digest(&bytes).to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_token_hash_matches_cookie_hash() {
        let token = generate();
        assert_eq!(token.hash.len(), 32);
        assert_eq!(hash_cookie_value(&token.cookie_value), Some(token.hash));
    }

    #[test]
    fn malformed_cookies_are_rejected() {
        assert_eq!(hash_cookie_value("not base64 !!"), None);
        assert_eq!(hash_cookie_value("c2hvcnQ"), None);
    }

    #[test]
    fn tokens_are_unique() {
        assert_ne!(generate().cookie_value, generate().cookie_value);
    }
}
