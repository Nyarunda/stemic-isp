//! Envelope encryption for stored credentials.
//!
//! * A [`Keyring`] holds the master key-encryption keys (KEKs), loaded from
//!   configuration (later a KMS). Each KEK has a version; one is active.
//! * Each ISP has data-encryption keys (DEKs), stored in the database only in
//!   wrapped (encrypted) form.
//! * Values are sealed with AES-256-GCM. Every seal binds caller-supplied
//!   associated data (for example tenant id, secret id and name), so a
//!   ciphertext copied to another row fails to open.
//!
//! Sealed format: `[format version: 1 byte][nonce: 12 bytes][ciphertext + tag]`.
#![forbid(unsafe_code)]

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rand_core::{OsRng, RngCore};
use std::collections::BTreeMap;
use std::fmt;

/// Length of every key, in bytes (AES-256).
pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const FORMAT_V1: u8 = 1;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SecretsError {
    #[error("invalid key configuration: {0}")]
    Config(String),
    #[error("unknown key version {0}")]
    UnknownKeyVersion(u32),
    #[error("sealed value is malformed")]
    Malformed,
    #[error("decryption failed")]
    Decrypt,
    #[error("encryption failed")]
    Encrypt,
}

/// A 256-bit symmetric key. Its bytes never appear in `Debug` output and are
/// overwritten when the key is dropped.
pub struct Key([u8; KEY_LEN]);

impl Key {
    /// A new random key from the operating system's CSPRNG.
    pub fn generate() -> Self {
        let mut bytes = [0_u8; KEY_LEN];
        OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SecretsError> {
        let array: [u8; KEY_LEN] = bytes
            .try_into()
            .map_err(|_| SecretsError::Config(format!("key must be {KEY_LEN} bytes")))?;
        Ok(Self(array))
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new(aes_gcm::Key::<Aes256Gcm>::from_slice(&self.0))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // Best effort; a dedicated zeroize crate can replace this later.
        for byte in self.0.iter_mut() {
            *byte = 0;
        }
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(<redacted>)")
    }
}

/// Encrypts `plaintext` under `key`, binding `aad`.
pub fn seal(key: &Key, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
    let mut nonce = [0_u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let ciphertext = key
        .cipher()
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| SecretsError::Encrypt)?;
    let mut sealed = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
    sealed.push(FORMAT_V1);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
}

/// Decrypts a value produced by [`seal`] with the same key and `aad`.
pub fn open(key: &Key, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
    if sealed.len() < 1 + NONCE_LEN + 16 || sealed[0] != FORMAT_V1 {
        return Err(SecretsError::Malformed);
    }
    let (nonce, ciphertext) = sealed[1..].split_at(NONCE_LEN);
    key.cipher()
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| SecretsError::Decrypt)
}

/// The master key-encryption keys, by version.
pub struct Keyring {
    keys: BTreeMap<u32, Key>,
    active: u32,
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keyring")
            .field("versions", &self.keys.keys().collect::<Vec<_>>())
            .field("active", &self.active)
            .finish()
    }
}

impl Keyring {
    pub fn new(keys: BTreeMap<u32, Key>, active: u32) -> Result<Self, SecretsError> {
        if !keys.contains_key(&active) {
            return Err(SecretsError::Config(format!(
                "active key version {active} is not in the keyring"
            )));
        }
        Ok(Self { keys, active })
    }

    /// Parses `"1:<base64>,2:<base64>"` and the active version number.
    pub fn parse(spec: &str, active: &str) -> Result<Self, SecretsError> {
        let mut keys = BTreeMap::new();
        for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let (version, encoded) = entry
                .split_once(':')
                .ok_or_else(|| SecretsError::Config("expected <version>:<base64>".into()))?;
            let version: u32 = version
                .trim()
                .parse()
                .map_err(|_| SecretsError::Config("key version must be a number".into()))?;
            if version == 0 {
                return Err(SecretsError::Config("key versions start at 1".into()));
            }
            let bytes = STANDARD
                .decode(encoded.trim())
                .map_err(|_| SecretsError::Config(format!("key {version} is not valid base64")))?;
            if keys.insert(version, Key::from_bytes(&bytes)?).is_some() {
                return Err(SecretsError::Config(format!(
                    "key version {version} appears twice"
                )));
            }
        }
        let active: u32 = active
            .trim()
            .parse()
            .map_err(|_| SecretsError::Config("active key version must be a number".into()))?;
        Self::new(keys, active)
    }

    pub fn active_version(&self) -> u32 {
        self.active
    }

    fn key(&self, version: u32) -> Result<&Key, SecretsError> {
        self.keys
            .get(&version)
            .ok_or(SecretsError::UnknownKeyVersion(version))
    }

    /// Seals with the active master key; returns the version used.
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Result<(u32, Vec<u8>), SecretsError> {
        Ok((self.active, seal(self.key(self.active)?, plaintext, aad)?))
    }

    pub fn open(&self, version: u32, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, SecretsError> {
        open(self.key(version)?, sealed, aad)
    }

    /// Wraps a data key with the active master key.
    pub fn wrap(&self, dek: &Key, aad: &[u8]) -> Result<(u32, Vec<u8>), SecretsError> {
        self.seal(dek.as_bytes(), aad)
    }

    /// Unwraps a data key wrapped by master key `version`.
    pub fn unwrap_key(
        &self,
        version: u32,
        wrapped: &[u8],
        aad: &[u8],
    ) -> Result<Key, SecretsError> {
        let mut bytes = self.open(version, wrapped, aad)?;
        let key = Key::from_bytes(&bytes);
        bytes.iter_mut().for_each(|b| *b = 0);
        key
    }

    /// Re-wraps a data key under the active master key (KEK rotation).
    pub fn rewrap(
        &self,
        version: u32,
        wrapped: &[u8],
        aad: &[u8],
    ) -> Result<(u32, Vec<u8>), SecretsError> {
        let dek = self.unwrap_key(version, wrapped, aad)?;
        self.wrap(&dek, aad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(active: u32) -> Keyring {
        let spec = format!(
            "1:{},2:{}",
            STANDARD.encode([1_u8; KEY_LEN]),
            STANDARD.encode([2_u8; KEY_LEN])
        );
        Keyring::parse(&spec, &active.to_string()).unwrap()
    }

    #[test]
    fn seal_and_open_round_trip() {
        let key = Key::generate();
        let sealed = seal(&key, b"router-password", b"tenant:a").unwrap();
        assert_eq!(
            open(&key, &sealed, b"tenant:a").unwrap(),
            b"router-password"
        );
    }

    #[test]
    fn same_plaintext_seals_differently() {
        let key = Key::generate();
        assert_ne!(
            seal(&key, b"x", b"").unwrap(),
            seal(&key, b"x", b"").unwrap()
        );
    }

    #[test]
    fn wrong_associated_data_fails() {
        let key = Key::generate();
        let sealed = seal(&key, b"secret", b"tenant:a").unwrap();
        assert_eq!(open(&key, &sealed, b"tenant:b"), Err(SecretsError::Decrypt));
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let key = Key::generate();
        let mut sealed = seal(&key, b"secret", b"").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(open(&key, &sealed, b""), Err(SecretsError::Decrypt));
    }

    #[test]
    fn malformed_input_is_rejected() {
        let key = Key::generate();
        assert_eq!(open(&key, b"short", b""), Err(SecretsError::Malformed));
    }

    #[test]
    fn kek_rotation_rewraps_without_changing_the_data_key() {
        let old = ring(1);
        let dek = Key::generate();
        let (v1, wrapped) = old.wrap(&dek, b"tenant:a").unwrap();
        assert_eq!(v1, 1);

        let new = ring(2);
        let (v2, rewrapped) = new.rewrap(v1, &wrapped, b"tenant:a").unwrap();
        assert_eq!(v2, 2);
        let recovered = new.unwrap_key(v2, &rewrapped, b"tenant:a").unwrap();
        assert_eq!(recovered.as_bytes(), dek.as_bytes());
    }

    #[test]
    fn keyring_parsing_errors() {
        assert!(Keyring::parse("1:not-base64!", "1").is_err());
        assert!(Keyring::parse(&format!("1:{}", STANDARD.encode([0_u8; 8])), "1").is_err());
        assert!(Keyring::parse(&format!("1:{}", STANDARD.encode([0_u8; 32])), "2").is_err());
        assert!(Keyring::parse(&format!("0:{}", STANDARD.encode([0_u8; 32])), "0").is_err());
    }

    #[test]
    fn debug_output_never_shows_key_bytes() {
        let shown = format!(
            "{:?} {:?}",
            Key::from_bytes(&[7; KEY_LEN]).unwrap(),
            ring(1)
        );
        assert!(shown.contains("redacted"));
        assert!(!shown.contains("7, 7"));
    }
}
