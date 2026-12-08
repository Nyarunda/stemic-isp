//! Pure mock monitoring policy. No network or authorization capability.

use isp_routeros::readonly::{ReadFailure, ReadObservation};
use serde::Serialize;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HealthStatus {
    Unknown,
    Stale,
    Unreachable,
    Degraded,
    AuthenticationFailed,
    TlsFailed,
    Healthy,
}

pub(super) fn resource_pressure(cpu: i16, memory: i16) -> bool {
    cpu >= 85 || memory >= 85
}

pub(super) fn classify(
    current: bool,
    timely: bool,
    complete: bool,
    healthy: bool,
    result: &str,
    cpu: Option<i16>,
    memory: Option<i16>,
) -> HealthStatus {
    if !current {
        return HealthStatus::Unknown;
    }
    // Trust/authentication failures remain actionable for the current
    // revision even after their observation TTL. Never call them healthy.
    if !complete {
        match result {
            "authentication" => return HealthStatus::AuthenticationFailed,
            "tls" => return HealthStatus::TlsFailed,
            _ => {}
        }
    }
    if !timely {
        return HealthStatus::Stale;
    }
    if complete {
        return match (healthy, cpu, memory) {
            (true, Some(cpu), Some(memory)) if !resource_pressure(cpu, memory) => {
                HealthStatus::Healthy
            }
            _ => HealthStatus::Degraded,
        };
    }
    match result {
        "timeout" | "unavailable" => HealthStatus::Unreachable,
        "invalid_reply" => HealthStatus::Degraded,
        _ => HealthStatus::Unknown,
    }
}

/// Only successful scheduled reads may carry intentional slowdown context.
pub(super) fn slow_reason(value: ReadObservation, low_resource: bool) -> Option<&'static str> {
    if low_resource {
        Some("local_pressure")
    } else if resource_pressure(value.cpu_percent, value.memory_percent) {
        Some("router_pressure")
    } else {
        None
    }
}

/// Keep the shared 60–89 s manual success cooldown. Normal stable
/// scheduling stays below the existing 120 s freshness window, but a
/// slow read may still make data stale. Never extend freshness to hide
/// intentional load shedding.
pub(super) fn success_seconds(
    value: ReadObservation,
    previous: Option<ReadObservation>,
    low_resource: bool,
    id: Uuid,
) -> i64 {
    if low_resource {
        return 240 + i64::from(id.as_bytes()[0] % 30);
    }
    if resource_pressure(value.cpu_percent, value.memory_percent) {
        return 149 + i64::from(id.as_bytes()[0] % 30);
    }
    let stable = previous.is_some_and(|p| {
        !resource_pressure(p.cpu_percent, p.memory_percent)
            && (p.cpu_percent - value.cpu_percent).abs() <= 5
            && (p.memory_percent - value.memory_percent).abs() <= 5
            && p.version_major == value.version_major
            && p.version_minor == value.version_minor
            && p.version_patch == value.version_patch
            && p.interface_count == value.interface_count
            && p.package_count == value.package_count
    });
    let base = if stable { 100 } else { 89 };
    base + i64::from(id.as_bytes()[0] % 10)
}

/// Bounded exponential-style ramp: retain the existing first retry floor
/// and cap subsequent growth before adding jitter. At most five attempts
/// and 24 hours are enforced by the existing persisted job state.
pub(super) fn retry_seconds(attempt: i32, id: Uuid) -> i64 {
    let base = match attempt {
        ..=1 => 149,
        2 => 240,
        _ => 270,
    };
    base + i64::from(id.as_bytes()[0] % 30)
}

pub(super) fn failure_seconds(attempt: i32, id: Uuid, low_resource: bool) -> i64 {
    let delay = retry_seconds(attempt, id);
    if low_resource {
        delay.max(240 + i64::from(id.as_bytes()[0] % 30))
    } else {
        delay
    }
}

pub(super) fn permanent_failure(failure: ReadFailure) -> bool {
    matches!(
        failure,
        ReadFailure::Tls | ReadFailure::Authentication | ReadFailure::Blocked
    )
}

/// A local admission hint, not a cross-replica reservation or OS monitor.
/// Preserve two local read slots for manual work. A fully occupied pool
/// defers the whole turn, keeping the cursor unchanged for later recovery.
pub(super) fn admission(
    forced_low: bool,
    available_slots: usize,
    pool_max: usize,
    pool_busy: usize,
) -> (usize, bool) {
    if pool_busy >= pool_max {
        return (0, true);
    }
    let low = forced_low || available_slots <= 3 || pool_busy >= pool_max.div_ceil(2);
    let limit = if low { 2 } else { 6 };
    (available_slots.saturating_sub(2).min(limit), low)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(cpu: i16, memory: i16) -> ReadObservation {
        ReadObservation {
            cpu_percent: cpu,
            memory_percent: memory,
            version_major: 7,
            version_minor: 20,
            version_patch: 1,
            interface_count: 8,
            package_count: 2,
        }
    }

    #[test]
    fn health_never_promotes_stale_or_unverified_data() {
        use HealthStatus::*;
        assert_eq!(
            classify(false, true, true, true, "ok", Some(10), Some(10)),
            Unknown
        );
        assert_eq!(
            classify(true, false, true, true, "ok", Some(10), Some(10)),
            Stale
        );
        assert_eq!(
            classify(true, true, true, true, "ok", Some(84), Some(84)),
            Healthy
        );
        assert_eq!(
            classify(true, true, true, true, "ok", Some(85), Some(10)),
            Degraded
        );
        assert_eq!(
            classify(true, true, false, false, "timeout", None, None),
            Unreachable
        );
        assert_eq!(
            classify(true, true, false, false, "tls", None, None),
            TlsFailed
        );
        assert_eq!(
            classify(true, false, false, false, "authentication", None, None),
            AuthenticationFailed
        );
        assert_eq!(
            classify(false, false, false, false, "tls", None, None),
            Unknown
        );
        assert_eq!(
            classify(true, true, false, false, "blocked", None, None),
            Unknown
        );
        assert_eq!(
            classify(true, true, true, false, "ok", Some(10), Some(10)),
            Degraded
        );
    }

    #[test]
    fn adaptive_cadence_and_retry_bounds() {
        for b in 0..=255u8 {
            let id = Uuid::from_bytes([b; 16]);
            let now = sample(30, 40);
            let stable = success_seconds(now, Some(sample(35, 45)), false, id);
            let changing = success_seconds(now, Some(sample(36, 45)), false, id);
            assert!((100..=109).contains(&stable));
            assert!((89..=98).contains(&changing));
            assert!((149..=178).contains(&success_seconds(sample(85, 20), None, false, id)));
            assert!((240..=269).contains(&success_seconds(now, None, true, id)));
            assert!(retry_seconds(1, id) < retry_seconds(2, id));
            assert!(retry_seconds(2, id) < retry_seconds(3, id));
            for attempt in 3..=5 {
                assert!((270..=299).contains(&retry_seconds(attempt, id)));
            }
            assert_eq!(slow_reason(sample(85, 20), false), Some("router_pressure"));
            assert_eq!(slow_reason(now, true), Some("local_pressure"));
            assert_eq!(slow_reason(now, false), None);
            assert!(failure_seconds(1, id, true) >= retry_seconds(1, id));
            let mut changed = now;
            changed.version_patch += 1;
            assert_eq!(success_seconds(now, Some(changed), false, id), changing);
        }
        assert!(permanent_failure(ReadFailure::Tls));
        assert!(permanent_failure(ReadFailure::Authentication));
        assert!(!permanent_failure(ReadFailure::Timeout));
    }

    #[test]
    fn resource_pressure_never_adds_concurrency() {
        assert_eq!(admission(false, 8, 8, 0), (6, false));
        assert_eq!(admission(true, 8, 8, 0), (2, true));
        assert_eq!(admission(false, 8, 8, 4), (2, true));
        assert_eq!(admission(false, 8, 8, 8), (0, true));
        assert_eq!(admission(false, 2, 8, 0), (0, true));
        assert_eq!(admission(false, 3, 8, 0), (1, true));
        for slots in 0..=8 {
            for busy in 0..=8 {
                let (normal, _) = admission(false, slots, 8, busy);
                let (low, _) = admission(true, slots, 8, busy);
                assert!(low <= normal && normal <= slots.saturating_sub(2));
            }
        }
    }
}
