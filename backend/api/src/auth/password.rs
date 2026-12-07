//! Argon2id password hashing.
//!
//! Hashing is deliberately expensive (about 19 MiB and two passes, the OWASP
//! baseline), so it runs on a fixed set of dedicated threads behind a bounded
//! queue: a burst of sign-ins cannot exhaust CPU or memory, and async workers
//! never block.
//!
//! Dedicated threads rather than Tokio's blocking pool: the allocator keeps
//! freed Argon2 buffers in per-thread arenas, and blocking-pool threads come
//! and go, so retained memory grew with the number of arenas (up to 8 per
//! core with glibc). A fixed pool caps it at `workers` x 19 MiB.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{oneshot, Semaphore};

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

/// Pending hashing requests allowed per worker (running plus waiting).
const QUEUE_PER_WORKER: usize = 8;
/// Longest a request waits for a hashing worker before being refused.
const MAX_QUEUE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

type Job = Box<dyn FnOnce() + Send>;

/// Bounds concurrent hashing work across the process.
///
/// `workers` dedicated threads run Argon2 (CPU and memory bound). `queue`
/// caps how many requests may be running or waiting; beyond that, requests
/// are refused at once instead of piling up. A short burst of sign-ins waits
/// briefly instead of failing. Both permits move into the job, so a
/// cancelled HTTP request cannot free a slot while its hash is still
/// computing. Worker threads exit when the last pool handle is dropped.
#[derive(Clone)]
pub struct PasswordHasherPool {
    permits: Arc<Semaphore>,
    queue: Arc<Semaphore>,
    jobs: mpsc::Sender<Job>,
}

fn worker_loop(jobs: &Mutex<mpsc::Receiver<Job>>) {
    loop {
        // The guard is released at the end of this statement, before the job runs.
        let next = match jobs.lock() {
            Ok(receiver) => receiver.recv(),
            Err(poisoned) => poisoned.into_inner().recv(),
        };
        let Ok(job) = next else {
            return;
        };
        // A panicking job drops its permits while unwinding; keep the thread.
        let _ = catch_unwind(AssertUnwindSafe(job));
    }
}

impl PasswordHasherPool {
    pub fn new(concurrency: usize) -> Self {
        // Compute the dummy hash before serving requests, not on the first
        // unknown-account login.
        let _ = dummy_hash();
        let workers = concurrency.max(1);
        let (jobs, receiver) = mpsc::channel::<Job>();
        let receiver = Arc::new(Mutex::new(receiver));
        for index in 0..workers {
            let receiver = receiver.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("argon2-{index}"))
                .stack_size(256 * 1024)
                .spawn(move || worker_loop(&receiver));
            if let Err(error) = spawned {
                tracing::error!(%error, "could not start password hashing thread");
            }
        }
        Self {
            permits: Arc::new(Semaphore::new(workers)),
            queue: Arc::new(Semaphore::new(workers * QUEUE_PER_WORKER)),
            jobs,
        }
    }

    async fn run_blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> ApiResult<T> {
        let queued = self
            .queue
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::RateLimited)?;
        let permit = tokio::time::timeout(MAX_QUEUE_WAIT, self.permits.clone().acquire_owned())
            .await
            .map_err(|_| ApiError::RateLimited)?
            .map_err(|_| ApiError::Internal("hasher closed".into()))?;
        let (done, result) = oneshot::channel();
        // Holding a worker permit means a worker thread is free, so the job
        // starts at once; the permits are released only when it finishes.
        self.jobs
            .send(Box::new(move || {
                let _permit = permit;
                let _queued = queued;
                let _ = done.send(job());
            }))
            .map_err(|_| ApiError::Internal("hasher closed".into()))?;
        result
            .await
            .map_err(|_| ApiError::Internal("hash task failed".into()))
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
        let (finish_tx, finish_rx) = std::sync::mpsc::channel::<()>();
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
        // Cancel the HTTP-side future while the blocking job is still running.
        task.abort();
        let _ = task.await;
        // The worker slot must still be taken: a new job waits instead of starting.
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            pool.run_blocking(|| ()),
        )
        .await;
        assert!(
            waited.is_err(),
            "a cancelled request released its worker slot early"
        );
        finish_tx.send(()).unwrap();
        // Once the job really finishes, work proceeds again.
        tokio::time::timeout(std::time::Duration::from_secs(5), pool.run_blocking(|| ()))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn work_runs_only_on_the_fixed_worker_threads() {
        let pool = PasswordHasherPool::new(2);
        let mut names = std::collections::HashSet::new();
        for _ in 0..20 {
            let name = pool
                .run_blocking(|| std::thread::current().name().map(str::to_string))
                .await
                .unwrap();
            names.insert(name.unwrap_or_default());
        }
        assert!(names.iter().all(|n| n.starts_with("argon2-")), "{names:?}");
        assert!(names.len() <= 2, "{names:?}");
    }

    #[tokio::test]
    async fn a_panicking_job_frees_its_slot() {
        let pool = PasswordHasherPool::new(1);
        let failed = pool.run_blocking(|| -> u8 { panic!("boom") }).await;
        assert!(matches!(failed, Err(ApiError::Internal(_))));
        let ok = tokio::time::timeout(std::time::Duration::from_secs(5), pool.run_blocking(|| 7))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ok, 7);
    }

    #[tokio::test]
    async fn full_queue_is_refused_immediately() {
        let pool = PasswordHasherPool::new(1);
        let (finish_tx, finish_rx) = std::sync::mpsc::channel::<()>();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let running = {
            let pool = pool.clone();
            tokio::spawn(async move {
                pool.run_blocking(move || {
                    let _ = started_tx.send(());
                    let _ = finish_rx.recv();
                })
                .await
            })
        };
        started_rx.await.unwrap();
        // Fill the rest of the queue with waiters.
        let mut waiters = Vec::new();
        for _ in 1..QUEUE_PER_WORKER {
            let pool = pool.clone();
            waiters.push(tokio::spawn(async move { pool.run_blocking(|| ()).await }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let started = std::time::Instant::now();
        let refused = pool.run_blocking(|| ()).await;
        assert!(matches!(refused, Err(ApiError::RateLimited)));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(100),
            "refusal must not wait"
        );
        finish_tx.send(()).unwrap();
        running.await.unwrap().unwrap();
        for waiter in waiters {
            waiter.await.unwrap().unwrap();
        }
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
