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
    /// Separate budget for the public hotspot portal, so a busy portal can never
    /// use up sign-in attempts (or the other way round).
    pub portal_limit: Arc<AuthRateLimiter>,
    /// Separate budget for the public support pages.
    pub support_limit: Arc<AuthRateLimiter>,
    /// Counts failed payment-callback attempts per source address.
    pub callback_limit: Arc<AuthRateLimiter>,
    /// The only way out to Safaricom. Not wired unless the deployment configures it.
    pub daraja: Arc<dyn crate::mpesa_status::DarajaTransport>,
    pub invitation_mail_slots: Arc<tokio::sync::Semaphore>,
    pub sms: Arc<crate::sms::Sms>,
    pub router_mock: Option<crate::router_manager::MockTarget>,
    pub router_read_slots: Arc<tokio::sync::Semaphore>,
    /// Reads a router's hotspot setup. Not connected to any real router.
    pub hotspot_reader: Arc<dyn crate::hotspot_reader::HotspotReader>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        let hasher = PasswordHasherPool::new(config.password_hash_concurrency);
        let sms = Arc::new(crate::sms::Sms::new(config.sms.clone()));
        Self {
            pool,
            config: Arc::new(config),
            hasher,
            auth_limit: Arc::new(AuthRateLimiter::new()),
            portal_limit: Arc::new(AuthRateLimiter::new()),
            support_limit: Arc::new(AuthRateLimiter::new()),
            callback_limit: Arc::new(AuthRateLimiter::new()),
            daraja: Arc::new(crate::mpesa_status::NotWired),
            invitation_mail_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            sms,
            router_mock: None,
            router_read_slots: Arc::new(tokio::sync::Semaphore::new(8)),
            hotspot_reader: Arc::new(crate::hotspot_reader::NotConnected),
        }
    }
}
