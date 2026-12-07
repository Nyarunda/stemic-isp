//! Argon2id password hashing.
//!
//! Hashing is deliberately expensive (about 19 MiB and two passes, the OWASP
//! baseline), so it runs on Tokio's blocking pool behind a semaphore: a burst
//! of sign-ins cannot exhaust CPU or memory, and async workers never block.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use std::sync::{Arc, OnceLock};
use tokio::sync::Semaphore;

use crate::error::{ApiError, ApiResult};

const MEMORY_KIB: u32 = 19_456;
const ITERATIONS: u32 = 2;
const PARALLELISM: u32 = 1;
pub const MIN_PASSWORD_LEN: usize = 12;
pub const MAX_PASSWORD_LEN: usize = 256;

fn hasher() -> ApiResult<Argon2<'static>> {
    let params = Params::new(MEMORY_KIB, ITERATIONS, PARALLELISM, None)
        .map_err(|e| ApiError::Internal(format!("argon2 params: {e}")))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// A real hash of a random value, verified against when an email is unknown so
/// that response time does not reveal whether an account exists.
fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| hash_blocking("timing-equaliser-not-a-real-password").unwrap_or_default())
}

pub fn validate_new_password(password: &str) -> ApiResult<()> {
    let length = password.chars().count();
    if length < MIN_PASSWORD_LEN {
        return Err(ApiError::BadRequest(format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        )));
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err(ApiError::BadRequest(format!(
            "password must be at most {MAX_PASSWORD_LEN} bytes"
        )));
    }
    Ok(())
}

pub fn hash_blocking(password: &str) -> ApiResult<String> {
    let salt = SaltString::generate(&mut rand_core::OsRng);
    hasher()?
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| ApiError::Internal(format!("argon2 hash: {e}")))
}

fn verify_blocking(stored_hash: &str, password: &str) -> bool {
    match PasswordHash::new(stored_hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// Bounds concurrent hashing work across the process.
#[derive(Clone)]
pub struct PasswordHasherPool {
    permits: Arc<Semaphore>,
}

impl PasswordHasherPool {
    pub fn new(concurrency: usize) -> Self {
        let _ = dummy_hash();
        Self {
            permits: Arc::new(Semaphore::new(concurrency.max(1))),
        }
    }

    async fn run_blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> ApiResult<T> {
        let permit = self
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::RateLimited)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            job()
        })
        .await
        .map_err(|e| ApiError::Internal(format!("hash task: {e}")))
    }

    pub async fn hash(&self, password: String) -> ApiResult<String> {
        self.run_blocking(move || hash_blocking(&password)).await?
    }

    /// Verifies `password` against `stored_hash`, or against a dummy hash when
    /// the account does not exist, taking similar time either way.
    pub async fn verify(&self, stored_hash: Option<String>, password: String) -> ApiResult<bool> {
        self.run_blocking(move || match stored_hash {
            Some(hash) => verify_blocking(&hash, &password),
            None => {
                let _ = verify_blocking(dummy_hash(), &password);
                false
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_does_not_release_active_blocking_permit() {
        let pool = PasswordHasherPool::new(1);
        let worker = pool.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(async move {
            worker
                .run_blocking(move || {
                    let _ = started_tx.send(());
                    let _ = finish_rx.recv();
                })
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), started_rx)
            .await
            .unwrap()
            .unwrap();
        task.abort();
        let _ = task.await;
        let rejected = matches!(pool.run_blocking(|| ()).await, Err(ApiError::RateLimited));
        finish_tx.send(()).unwrap();
        assert!(rejected);
        let permit = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            pool.permits.clone().acquire_owned(),
        )
        .await
        .unwrap()
        .unwrap();
        drop(permit);
    }

    #[test]
    fn hashes_are_argon2id_and_verify() {
        let hash = hash_blocking("correct horse battery staple").unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(verify_blocking(&hash, "correct horse battery staple"));
        assert!(!verify_blocking(&hash, "wrong password entirely"));
    }

    #[test]
    fn salts_differ() {
        assert_ne!(
            hash_blocking("same password here").unwrap(),
            hash_blocking("same password here").unwrap()
        );
    }

    #[test]
    fn password_policy() {
        assert!(validate_new_password("short").is_err());
        assert!(validate_new_password("long enough password").is_ok());
        assert!(validate_new_password(&"x".repeat(300)).is_err());
    }

    #[test]
    fn garbage_hash_never_verifies() {
        assert!(!verify_blocking("not-a-hash", "anything"));
    }
}
