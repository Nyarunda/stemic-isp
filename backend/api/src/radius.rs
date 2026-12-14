//! RADIUS authorization decisions for hotspot passes (roadmap 20).
//!
//! FreeRADIUS asks the API whether a hotspot login may proceed; the API answers
//! with the most time the router may give this session. The rules live here as
//! plain functions so they can be tested without a database, a router or a
//! RADIUS server. Nothing in this module opens a network connection.
//!
//! Rules (see docs/radius-integration.md):
//! * time starts at the first accepted login and ends once, at start plus the
//!   purchased duration; a reconnect only ever gets what is left;
//! * a pass belongs to the first device that used it;
//! * a pass must be used within 24 hours of being created;
//! * the timeout is cut by a safety margin so the router always stops first.

use time::{Duration, OffsetDateTime};

/// Seconds shaved off every timeout, covering authorization delay and clock
/// difference between this server and the router.
pub const SAFETY_SECONDS: i64 = 30;
/// A pass not used within this long after it was created is lost.
pub const REDEEM_WINDOW_HOURS: i64 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub device_key: Vec<u8>,
    pub end_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// First login: record a grant that ends at `end_at`.
    Start {
        end_at: OffsetDateTime,
        timeout_seconds: i64,
    },
    /// A later login by the same device: only the time that is left.
    Resume {
        timeout_seconds: i64,
    },
    Reject(Reason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    TooLateToStart,
    WrongDevice,
    TimeUsedUp,
}

/// Decides one login. `created_at` is when the pass was created and
/// `duration_minutes` what was bought.
pub fn decide(
    now: OffsetDateTime,
    created_at: OffsetDateTime,
    duration_minutes: i64,
    grant: Option<&Grant>,
    device_key: &[u8],
) -> Verdict {
    match grant {
        Some(g) => {
            if g.device_key != device_key {
                return Verdict::Reject(Reason::WrongDevice);
            }
            let left = (g.end_at - now).whole_seconds() - SAFETY_SECONDS;
            if left <= 0 {
                Verdict::Reject(Reason::TimeUsedUp)
            } else {
                Verdict::Resume {
                    timeout_seconds: left,
                }
            }
        }
        None => {
            if now >= created_at + Duration::hours(REDEEM_WINDOW_HOURS) {
                return Verdict::Reject(Reason::TooLateToStart);
            }
            let total = duration_minutes * 60;
            let end_at = now + Duration::seconds(total);
            let timeout = total - SAFETY_SECONDS;
            if timeout <= 0 {
                Verdict::Reject(Reason::TimeUsedUp)
            } else {
                Verdict::Start {
                    end_at,
                    timeout_seconds: timeout,
                }
            }
        }
    }
}

/// The tenant a router belongs to, from its RADIUS NAS-Identifier, which is
/// configured on the router as `stemic-<tenant id>`.
pub fn tenant_from_nas(nas_identifier: &str) -> Option<uuid::Uuid> {
    nas_identifier
        .strip_prefix("stemic-")
        .and_then(|rest| uuid::Uuid::parse_str(rest).ok())
}

/// A device address in one fixed form (lower case, colon separated), or None.
pub fn normalise_mac(input: &str) -> Option<String> {
    let hex: String = input
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.len() != 12 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let parts: Vec<&str> = (0..6).map(|i| &hex[i * 2..i * 2 + 2]).collect();
    Some(parts.join(":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;

    fn grant(device: u8, end_at: OffsetDateTime) -> Grant {
        Grant {
            device_key: vec![device; 32],
            end_at,
        }
    }

    #[test]
    fn the_first_login_starts_the_clock_with_a_margin() {
        let v = decide(T0 + Duration::hours(1), T0, 60, None, &[1; 32]);
        assert_eq!(
            v,
            Verdict::Start {
                end_at: T0 + Duration::hours(2),
                timeout_seconds: 3600 - SAFETY_SECONDS
            }
        );
    }

    #[test]
    fn a_pass_not_started_within_a_day_is_lost() {
        let v = decide(T0 + Duration::hours(24), T0, 60, None, &[1; 32]);
        assert_eq!(v, Verdict::Reject(Reason::TooLateToStart));
        let ok = decide(T0 + Duration::hours(23), T0, 60, None, &[1; 32]);
        assert!(matches!(ok, Verdict::Start { .. }));
    }

    #[test]
    fn a_reconnect_gets_only_what_is_left_and_never_more() {
        let g = grant(1, T0 + Duration::minutes(60));
        let v = decide(T0 + Duration::minutes(20), T0, 60, Some(&g), &[1; 32]);
        assert_eq!(
            v,
            Verdict::Resume {
                timeout_seconds: 40 * 60 - SAFETY_SECONDS
            }
        );
        // Whatever the purchased duration says, the stored end wins.
        let again = decide(T0 + Duration::minutes(20), T0, 999, Some(&g), &[1; 32]);
        assert_eq!(v, again);
    }

    #[test]
    fn time_used_up_or_nearly_so_is_refused() {
        let g = grant(1, T0 + Duration::minutes(60));
        for at in [
            T0 + Duration::minutes(60),
            T0 + Duration::minutes(61),
            T0 + Duration::minutes(60) - Duration::seconds(SAFETY_SECONDS),
        ] {
            assert_eq!(
                decide(at, T0, 60, Some(&g), &[1; 32]),
                Verdict::Reject(Reason::TimeUsedUp)
            );
        }
    }

    #[test]
    fn another_device_is_refused_even_with_time_left() {
        let g = grant(1, T0 + Duration::minutes(60));
        assert_eq!(
            decide(T0 + Duration::minutes(5), T0, 60, Some(&g), &[2; 32]),
            Verdict::Reject(Reason::WrongDevice)
        );
    }

    #[test]
    fn the_tenant_and_device_forms_are_strict() {
        let id = uuid::Uuid::new_v4();
        assert_eq!(tenant_from_nas(&format!("stemic-{id}")), Some(id));
        assert_eq!(tenant_from_nas(&id.to_string()), None);
        assert_eq!(tenant_from_nas("stemic-nope"), None);
        assert_eq!(
            normalise_mac("AA-BB-CC-DD-EE-0F").as_deref(),
            Some("aa:bb:cc:dd:ee:0f")
        );
        assert_eq!(
            normalise_mac("aabb.ccdd.ee0f").as_deref(),
            Some("aa:bb:cc:dd:ee:0f")
        );
        assert_eq!(normalise_mac("aa:bb:cc"), None);
        assert_eq!(normalise_mac("zz:bb:cc:dd:ee:0f"), None);
    }
}
