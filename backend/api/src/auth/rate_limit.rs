//! Bounded per-process authentication rate limits; only the TCP peer is trusted.
//!
//! * Per source: IPv4 addresses individually, IPv6 by /64 (one subscriber
//!   or host usually controls a whole /64, so per-address limits would be
//!   trivially bypassed).
//! * Global: a high ceiling that bounds memory and database work. CPU is
//!   already bounded by the password hasher pool, so the global ceiling is set
//!   well above normal sign-in peaks; a low global limit would let a
//!   distributed attacker block every legitimate sign-in.
use crate::error::{ApiError, ApiResult};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);
const GLOBAL_LIMIT: u32 = 6000;
const IP_LIMIT: u32 = 120;
const MAX_IPS: usize = 4096;

/// The rate-limit key for a peer address: IPv4 as is, IPv6 truncated to /64.
fn source_key(ip: Option<&str>) -> String {
    match ip.and_then(|value| value.parse::<IpAddr>().ok()) {
        Some(IpAddr::V4(v4)) => v4.to_string(),
        Some(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
        None => "unknown-peer".to_string(),
    }
}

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
        let key = source_key(ip);
        if window.ips.len() >= MAX_IPS && !window.ips.contains_key(&key) {
            return Err(ApiError::RateLimited);
        }
        if let Some(count) = window.ips.get_mut(&key) {
            if *count >= IP_LIMIT {
                return Err(ApiError::RateLimited);
            }
            *count += 1;
        } else {
            window.ips.insert(key, 1);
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
    fn ipv6_is_limited_per_64_and_mapped_ipv4_per_address() {
        let limiter = AuthRateLimiter::new();
        let now = Instant::now();
        for i in 0..IP_LIMIT {
            let addr = format!("2001:db8:1:2::{:x}", i + 1);
            assert!(limiter.check_at(Some(&addr), now).is_ok());
        }
        // Another address in the same /64 shares the budget.
        assert!(matches!(
            limiter.check_at(Some("2001:db8:1:2:ffff::1"), now),
            Err(ApiError::RateLimited)
        ));
        // A different /64 does not.
        assert!(limiter.check_at(Some("2001:db8:1:3::1"), now).is_ok());
        assert_eq!(source_key(Some("::ffff:192.0.2.7")), "192.0.2.7");
        assert_eq!(source_key(Some("not an ip")), "unknown-peer");
    }

    #[test]
    fn global_limit_caps_many_peers() {
        let limiter = AuthRateLimiter::new();
        let now = Instant::now();
        // Spread over GLOBAL_LIMIT / IP_LIMIT sources, each exactly at its own limit.
        let sources = GLOBAL_LIMIT / IP_LIMIT;
        for i in 0..GLOBAL_LIMIT {
            let addr = format!("10.0.{}.1", i % sources);
            assert!(limiter.check_at(Some(&addr), now).is_ok());
        }
        assert!(matches!(
            limiter.check_at(Some("extra"), now),
            Err(ApiError::RateLimited)
        ));
    }
}
