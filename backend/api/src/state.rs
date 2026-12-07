use sqlx::PgPool;
use std::sync::Arc;

use crate::auth::password::PasswordHasherPool;
use crate::auth::rate_limit::AuthRateLimiter;
use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub hasher: PasswordHasherPool,
    pub auth_limit: Arc<AuthRateLimiter>,
    pub invitation_mail_slots: Arc<tokio::sync::Semaphore>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        let hasher = PasswordHasherPool::new(config.password_hash_concurrency);
        Self {
            pool,
            config: Arc::new(config),
            hasher,
            auth_limit: Arc::new(AuthRateLimiter::new()),
            invitation_mail_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }
}
