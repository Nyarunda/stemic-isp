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
/// For a pass paid for through the portal, time starts at payment. If the
/// first login comes late (the router was offline, a slow confirmation), up to
/// this many minutes of the delay are given back.
pub const ADD_BACK_MINUTES: i64 = 15;

/// When purchased time starts counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// Pre-printed vouchers: at the first login.
    FirstUse,
    /// Portal purchases: at payment, with a capped add-back for a late switch-on.
    Payment,
}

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
    /// A further device on a pass that allows more than one: it shares the pass's end time.
    AddDevice {
        end_at: OffsetDateTime,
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
    clock: Clock,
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
            let end_at = match clock {
                Clock::FirstUse => now + Duration::seconds(total),
                Clock::Payment => {
                    let late = (now - created_at)
                        .max(Duration::ZERO)
                        .min(Duration::minutes(ADD_BACK_MINUTES));
                    created_at + Duration::seconds(total) + late
                }
            };
            let timeout = (end_at - now).whole_seconds() - SAFETY_SECONDS;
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

/// Like [`decide`], for a pass that may be used on up to `max_devices` devices. All devices share
/// the end time of the first one; a device already on the pass just resumes.
pub fn decide_devices(
    now: OffsetDateTime,
    created_at: OffsetDateTime,
    duration_minutes: i64,
    clock: Clock,
    grants: &[Grant],
    device_key: &[u8],
    max_devices: usize,
) -> Verdict {
    if let Some(own) = grants.iter().find(|g| g.device_key == device_key) {
        return decide(
            now,
            created_at,
            duration_minutes,
            clock,
            Some(own),
            device_key,
        );
    }
    let Some(first) = grants.iter().min_by_key(|g| g.end_at) else {
        return decide(now, created_at, duration_minutes, clock, None, device_key);
    };
    if grants.len() >= max_devices.max(1) {
        return Verdict::Reject(Reason::WrongDevice);
    }
    let left = (first.end_at - now).whole_seconds() - SAFETY_SECONDS;
    if left <= 0 {
        return Verdict::Reject(Reason::TimeUsedUp);
    }
    Verdict::AddDevice {
        end_at: first.end_at,
        timeout_seconds: left,
    }
}

/// A device-address login: the router sends the device's own address as the user name (17 characters with
/// separators, never the shape of a voucher code) and it must be the address the router reports for the same device.
pub fn mac_login(username: &str, calling_mac: &str) -> bool {
    username.len() == 17 && normalise_mac(username).is_some_and(|m| m == calling_mac)
}

/// How long a remembered device may still log in: what is left of its pass, cut by the margin. None when over.
pub fn remembered_timeout(now: OffsetDateTime, pass_end: OffsetDateTime) -> Option<i64> {
    let left = (pass_end - now).whole_seconds() - SAFETY_SECONDS;
    (left > 0).then_some(left)
}

/// The user name and password a hotspot login page sends for the free trial.
pub const TRIAL_LOGIN: &str = "trial";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrialVerdict {
    Start {
        end_at: OffsetDateTime,
        timeout_seconds: i64,
    },
    Resume {
        timeout_seconds: i64,
    },
    Reject(TrialReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialReason {
    Off,
    /// This device already had its trial and it has run out.
    UsedUp,
    /// The ISP's limit of new trials in 24 hours is reached.
    DailyLimit,
}

/// Decides one trial login. `own_end` is the end of this device's trial if it ever had one; a device gets one trial,
/// ever, and a reconnect inside it only gets what is left.
pub fn decide_trial(
    now: OffsetDateTime,
    enabled: bool,
    minutes: i64,
    own_end: Option<OffsetDateTime>,
    started_last_24h: i64,
    daily_cap: i64,
) -> TrialVerdict {
    if !enabled {
        return TrialVerdict::Reject(TrialReason::Off);
    }
    if let Some(end) = own_end {
        let left = (end - now).whole_seconds() - SAFETY_SECONDS;
        return if left <= 0 {
            TrialVerdict::Reject(TrialReason::UsedUp)
        } else {
            TrialVerdict::Resume {
                timeout_seconds: left,
            }
        };
    }
    if started_last_24h >= daily_cap {
        return TrialVerdict::Reject(TrialReason::DailyLimit);
    }
    let total = minutes * 60;
    TrialVerdict::Start {
        end_at: now + Duration::seconds(total),
        timeout_seconds: total - SAFETY_SECONDS,
    }
}

/// What a monthly customer's plan allows right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub down_kbps: i32,
    pub up_kbps: i32,
    pub data_cap_mb: Option<i32>,
    pub fup_down_kbps: Option<i32>,
    pub fup_up_kbps: Option<i32>,
    pub grace_down_kbps: Option<i32>,
    pub grace_up_kbps: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Service {
    Reject,
    Accept {
        down_kbps: i32,
        up_kbps: i32,
        /// Seconds until the router must ask again.
        timeout_seconds: i64,
    },
}

/// Most a session may run before the router asks again, so a change in the
/// customer's status reaches the router without any command to it.
pub const RECHECK_SECONDS: i64 = 3600;
/// Data is counted in decimal megabytes, as plans are sold.
pub const BYTES_PER_MB: i64 = 1_000_000;

/// Decides one monthly-customer login. `intent` is the database's access
/// intent ("full", "grace" or anything else for blocked); `seconds_left` is the
/// time left in the running paid period, if any.
pub fn decide_service(
    intent: &str,
    plan: Option<&Plan>,
    used_bytes: i64,
    seconds_left: Option<i64>,
) -> Service {
    let Some(plan) = plan else {
        return Service::Reject;
    };
    let recheck =
        |left: Option<i64>| left.map_or(RECHECK_SECONDS, |l| l.clamp(60, RECHECK_SECONDS));
    match intent {
        "full" => {
            let capped = plan
                .data_cap_mb
                .is_some_and(|cap| used_bytes >= i64::from(cap) * BYTES_PER_MB);
            if capped {
                match (plan.fup_down_kbps, plan.fup_up_kbps) {
                    (Some(down), Some(up)) => Service::Accept {
                        down_kbps: down,
                        up_kbps: up,
                        timeout_seconds: recheck(seconds_left),
                    },
                    _ => Service::Reject,
                }
            } else {
                Service::Accept {
                    down_kbps: plan.down_kbps,
                    up_kbps: plan.up_kbps,
                    timeout_seconds: recheck(seconds_left),
                }
            }
        }
        "grace" => {
            let (down, up) = match (plan.grace_down_kbps, plan.grace_up_kbps) {
                (Some(d), Some(u)) => (d, u),
                _ => (plan.down_kbps, plan.up_kbps),
            };
            Service::Accept {
                down_kbps: down,
                up_kbps: up,
                timeout_seconds: RECHECK_SECONDS,
            }
        }
        _ => Service::Reject,
    }
}

/// The ISP and router a RADIUS request comes from, taken from its NAS-Identifier,
/// which is set on the router as `stemic-<ISP id>-<router id>`. The caller must
/// still check that the router exists, belongs to that ISP and is not retired.
pub fn nas_from_identifier(nas_identifier: &str) -> Option<(uuid::Uuid, uuid::Uuid)> {
    let rest = nas_identifier.strip_prefix("stemic-")?;
    // Two hyphenated ids: 36 + '-' + 36.
    if rest.len() != 73 || rest.as_bytes()[36] != b'-' {
        return None;
    }
    let tenant = uuid::Uuid::parse_str(&rest[..36]).ok()?;
    let router = uuid::Uuid::parse_str(&rest[37..]).ok()?;
    Some((tenant, router))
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

    #[test]
    fn a_trial_is_once_per_device_cut_by_the_margin_and_capped_per_day() {
        let now = T0 + Duration::hours(5);
        let start = decide_trial(now, true, 10, None, 0, 200);
        assert_eq!(
            start,
            TrialVerdict::Start {
                end_at: now + Duration::minutes(10),
                timeout_seconds: 570
            }
        );
        // Off beats everything else.
        assert_eq!(
            decide_trial(now, false, 10, None, 0, 200),
            TrialVerdict::Reject(TrialReason::Off)
        );
        // The same device inside its trial gets only what is left; after it, nothing, ever.
        let end = now + Duration::minutes(10);
        let later = now + Duration::minutes(4);
        assert_eq!(
            decide_trial(later, true, 10, Some(end), 999, 1),
            TrialVerdict::Resume {
                timeout_seconds: 6 * 60 - 30
            }
        );
        for t in [end - Duration::seconds(30), end, end + Duration::days(30)] {
            assert_eq!(
                decide_trial(t, true, 10, Some(end), 0, 200),
                TrialVerdict::Reject(TrialReason::UsedUp)
            );
        }
        // The daily limit stops new trials only; a cap of 0 stops them all.
        assert_eq!(
            decide_trial(now, true, 10, None, 200, 200),
            TrialVerdict::Reject(TrialReason::DailyLimit)
        );
        assert_eq!(
            decide_trial(now, true, 10, None, 0, 0),
            TrialVerdict::Reject(TrialReason::DailyLimit)
        );
        assert!(matches!(
            decide_trial(now, true, 10, None, 199, 200),
            TrialVerdict::Start { .. }
        ));
    }

    #[test]
    fn a_device_address_login_needs_the_exact_shape_and_the_same_device() {
        let mac = "aa:bb:cc:00:11:22";
        assert!(mac_login("AA:BB:CC:00:11:22", mac));
        assert!(mac_login("aa-bb-cc-00-11-22", mac));
        // Another device's address, a voucher code, a trial login and a short form are not device logins.
        assert!(!mac_login("AA:BB:CC:00:11:23", mac));
        assert!(!mac_login("ABCD-EFGH-JKLM", mac));
        assert!(!mac_login("trial", mac));
        assert!(!mac_login("aabbcc001122", mac));
        assert!(!mac_login("AA:BB:CC:00:11:22 ", mac));
    }

    #[test]
    fn a_remembered_device_only_gets_what_is_left_of_its_pass() {
        let end = T0 + Duration::hours(2);
        assert_eq!(
            remembered_timeout(T0 + Duration::hours(1), end),
            Some(3600 - 30)
        );
        assert_eq!(remembered_timeout(end - Duration::seconds(30), end), None);
        assert_eq!(remembered_timeout(end + Duration::days(20), end), None);
    }

    fn grant(device: u8, end_at: OffsetDateTime) -> Grant {
        Grant {
            device_key: vec![device; 32],
            end_at,
        }
    }

    #[test]
    fn the_first_login_starts_the_clock_with_a_margin() {
        let v = decide(
            T0 + Duration::hours(1),
            T0,
            60,
            Clock::FirstUse,
            None,
            &[1; 32],
        );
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
        let v = decide(
            T0 + Duration::hours(24),
            T0,
            60,
            Clock::FirstUse,
            None,
            &[1; 32],
        );
        assert_eq!(v, Verdict::Reject(Reason::TooLateToStart));
        let ok = decide(
            T0 + Duration::hours(23),
            T0,
            60,
            Clock::FirstUse,
            None,
            &[1; 32],
        );
        assert!(matches!(ok, Verdict::Start { .. }));
    }

    #[test]
    fn a_reconnect_gets_only_what_is_left_and_never_more() {
        let g = grant(1, T0 + Duration::minutes(60));
        let v = decide(
            T0 + Duration::minutes(20),
            T0,
            60,
            Clock::FirstUse,
            Some(&g),
            &[1; 32],
        );
        assert_eq!(
            v,
            Verdict::Resume {
                timeout_seconds: 40 * 60 - SAFETY_SECONDS
            }
        );
        // Whatever the purchased duration says, the stored end wins.
        let again = decide(
            T0 + Duration::minutes(20),
            T0,
            999,
            Clock::FirstUse,
            Some(&g),
            &[1; 32],
        );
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
                decide(at, T0, 60, Clock::FirstUse, Some(&g), &[1; 32]),
                Verdict::Reject(Reason::TimeUsedUp)
            );
        }
    }

    #[test]
    fn another_device_is_refused_even_with_time_left() {
        let g = grant(1, T0 + Duration::minutes(60));
        assert_eq!(
            decide(
                T0 + Duration::minutes(5),
                T0,
                60,
                Clock::FirstUse,
                Some(&g),
                &[2; 32]
            ),
            Verdict::Reject(Reason::WrongDevice)
        );
    }

    #[test]
    fn portal_time_starts_at_payment_with_a_capped_add_back() {
        // Logged in 5 minutes after paying: those 5 minutes are given back.
        let v = decide(
            T0 + Duration::minutes(5),
            T0,
            60,
            Clock::Payment,
            None,
            &[1; 32],
        );
        assert_eq!(
            v,
            Verdict::Start {
                end_at: T0 + Duration::minutes(65),
                timeout_seconds: 60 * 60 - SAFETY_SECONDS
            }
        );
        // A long delay gives back at most the cap, so a pass paid for and left
        // unused for hours has already run out.
        let v = decide(
            T0 + Duration::hours(3),
            T0,
            60,
            Clock::Payment,
            None,
            &[1; 32],
        );
        assert_eq!(v, Verdict::Reject(Reason::TimeUsedUp));
        let v = decide(
            T0 + Duration::minutes(40),
            T0,
            60,
            Clock::Payment,
            None,
            &[1; 32],
        );
        assert_eq!(
            v,
            Verdict::Start {
                end_at: T0 + Duration::minutes(60 + ADD_BACK_MINUTES),
                timeout_seconds: (60 + ADD_BACK_MINUTES - 40) * 60 - SAFETY_SECONDS
            }
        );
    }

    fn plan() -> Plan {
        Plan {
            down_kbps: 10_000,
            up_kbps: 5_000,
            data_cap_mb: Some(100),
            fup_down_kbps: Some(1_000),
            fup_up_kbps: Some(500),
            grace_down_kbps: Some(512),
            grace_up_kbps: Some(256),
        }
    }

    #[test]
    fn monthly_service_follows_intent_cap_and_grace() {
        let p = plan();
        assert_eq!(
            decide_service("full", Some(&p), 10, Some(100_000)),
            Service::Accept {
                down_kbps: 10_000,
                up_kbps: 5_000,
                timeout_seconds: RECHECK_SECONDS
            }
        );
        // Close to the end of the paid period the router asks again sooner.
        assert_eq!(
            decide_service("full", Some(&p), 10, Some(200)),
            Service::Accept {
                down_kbps: 10_000,
                up_kbps: 5_000,
                timeout_seconds: 200
            }
        );
        // Cap reached: slower speeds, not a cut.
        assert_eq!(
            decide_service("full", Some(&p), 100 * BYTES_PER_MB, Some(100_000)),
            Service::Accept {
                down_kbps: 1_000,
                up_kbps: 500,
                timeout_seconds: RECHECK_SECONDS
            }
        );
        assert_eq!(
            decide_service("grace", Some(&p), 0, None),
            Service::Accept {
                down_kbps: 512,
                up_kbps: 256,
                timeout_seconds: RECHECK_SECONDS
            }
        );
        let mut no_grace = plan();
        no_grace.grace_down_kbps = None;
        assert_eq!(
            decide_service("grace", Some(&no_grace), 0, None),
            Service::Accept {
                down_kbps: 10_000,
                up_kbps: 5_000,
                timeout_seconds: RECHECK_SECONDS
            }
        );
        // Blocked, unknown or no plan: refused. A cap without slower speeds is a hard stop.
        assert_eq!(
            decide_service("blocked", Some(&p), 0, None),
            Service::Reject
        );
        assert_eq!(decide_service("full", None, 0, None), Service::Reject);
        let mut hard = plan();
        hard.fup_down_kbps = None;
        assert_eq!(
            decide_service("full", Some(&hard), 100 * BYTES_PER_MB, None),
            Service::Reject
        );
    }

    #[test]
    fn the_tenant_and_device_forms_are_strict() {
        let id = uuid::Uuid::new_v4();
        let router = uuid::Uuid::new_v4();
        assert_eq!(
            nas_from_identifier(&format!("stemic-{id}-{router}")),
            Some((id, router))
        );
        // An ISP id alone, junk, extra parts and a missing prefix are all refused.
        assert_eq!(nas_from_identifier(&format!("stemic-{id}")), None);
        assert_eq!(nas_from_identifier(&format!("{id}-{router}")), None);
        assert_eq!(
            nas_from_identifier(&format!("stemic-{id}-{router}-x")),
            None
        );
        assert_eq!(nas_from_identifier("stemic-nope"), None);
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

    #[test]
    fn extra_devices_share_the_end_time_up_to_the_limit() {
        let end = T0 + Duration::minutes(60);
        let one = [grant(1, end)];
        let at = T0 + Duration::minutes(10);
        // Limit 1: the second device is refused, as before.
        assert_eq!(
            decide_devices(at, T0, 60, Clock::FirstUse, &one, &[2; 32], 1),
            Verdict::Reject(Reason::WrongDevice)
        );
        // Limit 2: it joins and gets only the time that is left.
        assert_eq!(
            decide_devices(at, T0, 60, Clock::FirstUse, &one, &[2; 32], 2),
            Verdict::AddDevice {
                end_at: end,
                timeout_seconds: 50 * 60 - SAFETY_SECONDS
            }
        );
        // A third is refused; a known device still resumes.
        let two = [grant(1, end), grant(2, end)];
        assert_eq!(
            decide_devices(at, T0, 60, Clock::FirstUse, &two, &[3; 32], 2),
            Verdict::Reject(Reason::WrongDevice)
        );
        assert!(matches!(
            decide_devices(at, T0, 60, Clock::FirstUse, &two, &[2; 32], 2),
            Verdict::Resume { .. }
        ));
        // No new device once the time is used up.
        assert_eq!(
            decide_devices(end, T0, 60, Clock::FirstUse, &one, &[2; 32], 2),
            Verdict::Reject(Reason::TimeUsedUp)
        );
        // No grants yet: the first login starts the clock as usual.
        assert!(matches!(
            decide_devices(at, T0, 60, Clock::FirstUse, &[], &[1; 32], 3),
            Verdict::Start { .. }
        ));
    }
}
