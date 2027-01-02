//! Seals the initiator's password for Safaricom status questions.
//!
//! Safaricom wants the password encrypted (RSA, PKCS#1 v1.5) with the public key in its own
//! certificate, then base64 encoded. The owner uploads the certificate for each environment
//! (sandbox and production certificates differ); the initiator login is stored sealed by the
//! owner. Nothing here is logged: errors carry only a short fixed code, never a value.

use std::sync::Arc;

use base64::Engine as _;
use isp_secrets::Keyring;
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::daraja::CredentialSealer;
use crate::db::{begin_scoped, Scope};
use crate::mpesa_status::{BoxFuture, TransportError};
use crate::secrets_store;

pub fn initiator_secret_name(environment: &str) -> String {
    crate::routes::mpesa::initiator_secret_name(environment)
}

pub fn certificate_secret_name(environment: &str) -> String {
    format!("mpesa.certificate.{environment}")
}

// --- a small reader for the few DER pieces needed to find the public key in a certificate ---

/// Reads one DER element at the start of `data`; returns (tag, content, rest).
fn element(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *data.first()?;
    let first = *data.get(1)?;
    let (len, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 3 {
            return None;
        }
        let mut len = 0usize;
        for byte in data.get(2..2 + count)? {
            len = (len << 8) | usize::from(*byte);
        }
        (len, 2 + count)
    };
    let end = header.checked_add(len)?;
    Some((tag, data.get(header..end)?, data.get(end..)?))
}

/// Finds the SubjectPublicKeyInfo (as full DER) inside an X.509 certificate.
fn public_key_info(certificate: &[u8]) -> Option<Vec<u8>> {
    let (tag, cert, _) = element(certificate)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, tbs, _) = element(cert)?;
    if tag != 0x30 {
        return None;
    }
    let mut rest = tbs;
    // Optional [0] version.
    let (tag, _, after) = element(rest)?;
    if tag == 0xa0 {
        rest = after;
    }
    // serial, signature algorithm, issuer, validity, subject
    for _ in 0..5 {
        let (_, _, after) = element(rest)?;
        rest = after;
    }
    let (tag, _, after) = element(rest)?;
    if tag != 0x30 {
        return None;
    }
    // The element together with its header, sliced from the original bytes.
    Some(rest[..rest.len() - after.len()].to_vec())
}

fn pem_to_der(pem: &str) -> Option<Vec<u8>> {
    let mut body = String::new();
    let mut inside = false;
    for line in pem.lines() {
        let line = line.trim();
        if line == "-----BEGIN CERTIFICATE-----" {
            inside = true;
        } else if line == "-----END CERTIFICATE-----" {
            return base64::engine::general_purpose::STANDARD
                .decode(body.as_bytes())
                .ok();
        } else if inside {
            body.push_str(line);
        }
    }
    None
}

/// Parses a certificate in PEM form and returns its RSA public key.
pub fn public_key_from_pem(pem: &str) -> Result<RsaPublicKey, &'static str> {
    if pem.len() > 16 * 1024 {
        return Err("certificate_too_large");
    }
    let der = pem_to_der(pem).ok_or("certificate_not_pem")?;
    let info = public_key_info(&der).ok_or("certificate_unreadable")?;
    RsaPublicKey::from_public_key_der(&info).map_err(|_| "certificate_not_rsa")
}

/// Encrypts `password` with the certificate's key and base64 encodes the result.
pub fn seal_password(pem: &str, password: &str) -> Result<String, &'static str> {
    let key = public_key_from_pem(pem)?;
    let mut rng = rand_core::OsRng;
    let sealed = key
        .encrypt(&mut rng, Pkcs1v15Encrypt, password.as_bytes())
        .map_err(|_| "seal_failed")?;
    Ok(base64::engine::general_purpose::STANDARD.encode(sealed))
}

#[derive(Deserialize)]
struct Initiator {
    initiator_name: String,
    initiator_password: String,
}

/// Reads the stored initiator login and certificate for one ISP and seals fresh each time.
pub struct StoredSealer {
    pool: PgPool,
    keyring: Arc<Keyring>,
}

impl StoredSealer {
    pub fn new(pool: PgPool, keyring: Arc<Keyring>) -> Self {
        Self { pool, keyring }
    }
}

fn failed(code: &str) -> TransportError {
    TransportError::Failed(code.to_string())
}

impl CredentialSealer for StoredSealer {
    fn seal<'a>(
        &'a self,
        tenant_id: Uuid,
        environment: &'a str,
    ) -> BoxFuture<'a, Result<(String, String), TransportError>> {
        Box::pin(async move {
            let scope = Scope {
                tenant_id: Some(tenant_id),
                system_worker: true,
                ..Scope::default()
            };
            let mut tx = begin_scoped(&self.pool, &scope)
                .await
                .map_err(|_| failed("database"))?;
            let login = secrets_store::get(
                &mut tx,
                &self.keyring,
                tenant_id,
                &initiator_secret_name(environment),
            )
            .await
            .map_err(|_| failed("database"))?;
            let certificate = secrets_store::get(
                &mut tx,
                &self.keyring,
                tenant_id,
                &certificate_secret_name(environment),
            )
            .await
            .map_err(|_| failed("database"))?;
            tx.rollback().await.map_err(|_| failed("database"))?;
            let login = login.ok_or_else(|| failed("initiator_credentials_not_configured"))?;
            let login: Initiator =
                serde_json::from_slice(&login).map_err(|_| failed("initiator_unreadable"))?;
            let certificate = certificate
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| failed("certificate_not_configured"))?;
            let sealed = seal_password(&certificate, &login.initiator_password).map_err(failed)?;
            Ok((login.initiator_name, sealed))
        })
    }
}
