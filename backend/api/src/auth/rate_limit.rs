//! Bounded per-process authentication rate limits; only the TCP peer is trusted.
use crate::error::{ApiError, ApiResult};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);
const GLOBAL_LIMIT: u32 = 1200;
const IP_LIMIT: u32 = 120;
const MAX_IPS: usize = 4096;

struct Window {
    start: Instant,
    total: u32,
    ips: HashMap<String, u32>,
}

pub struct AuthRateLimiter {
    window: Mutex<Window>,
}

impl Default for AuthRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthRateLimiter {
    pub fn new() -> Self {
        Self {
            window: Mutex::new(Window {
                start: Instant::now(),
                total: 0,
                ips: HashMap::new(),
            }),
        }
    }

    pub fn check(&self, ip: Option<&str>) -> ApiResult<()> {
        self.check_at(ip, Instant::now())
    }

    fn check_at(&self, ip: Option<&str>, now: Instant) -> ApiResult<()> {
        let mut window = self.window.lock().map_err(|_| ApiError::RateLimited)?;
        if now.saturating_duration_since(window.start) >= WINDOW {
            window.start = now;
            window.total = 0;
            window.ips.clear();
        }
        if window.total >= GLOBAL_LIMIT {
            return Err(ApiError::RateLimited);
        }
        let ip = ip.unwrap_or("unknown-peer");
        if window.ips.len() >= MAX_IPS && !window.ips.contains_key(ip) {
            return Err(ApiError::RateLimited);
        }
        if let Some(count) = window.ips.get_mut(ip) {
            if *count >= IP_LIMIT {
                return Err(ApiError::RateLimited);
            }
            *count += 1;
        } else {
            window.ips.insert(ip.to_owned(), 1);
        }
        window.total += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_a_peer_and_recovers_after_window() {
        let limiter = AuthRateLimiter::new();
        let now = Instant::now();
        for _ in 0..IP_LIMIT {
            assert!(limiter.check_at(Some("127.0.0.1"), now).is_ok());
        }
        assert!(matches!(
            limiter.check_at(Some("127.0.0.1"), now),
            Err(ApiError::RateLimited)
        ));
        assert!(limiter.check_at(Some("127.0.0.2"), now).is_ok());
        assert!(limiter.check_at(Some("127.0.0.1"), now + WINDOW).is_ok());
    }

    #[test]
    fn global_limit_caps_many_peers() {
        let limiter = AuthRateLimiter::new();
        let now = Instant::now();
        for i in 0..GLOBAL_LIMIT {
            assert!(limiter.check_at(Some(&i.to_string()), now).is_ok());
        }
        assert!(matches!(
            limiter.check_at(Some("extra"), now),
            Err(ApiError::RateLimited)
        ));
    }
}
