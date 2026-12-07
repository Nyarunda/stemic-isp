//! Laboratory router settings from environment variables, shared by
//! `tests/lab_router.rs` and `examples/probe.rs`.
//!
//! | Variable | Meaning |
//! |---|---|
//! | `ROUTEROS_LAB_ADDRESS` | `host:port`, e.g. `192.168.88.1:8729` |
//! | `ROUTEROS_LAB_USER` | API user (read-only group recommended) |
//! | `ROUTEROS_LAB_PASSWORD` | its password |
//! | `ROUTEROS_LAB_FINGERPRINT` | SHA-256 of the router's API-SSL certificate, or |
//! | `ROUTEROS_LAB_CA_PEM` | path to the CA that signed it, or |
//! | `ROUTEROS_LAB_PLAINTEXT=1` | plain API on an isolated lab network only |
//! | `ROUTEROS_LAB_SERVER_NAME` | optional name to check (own-CA mode) |
#![allow(dead_code)]

use isp_routeros::{Password, RouterConfig, TlsTrust};

/// `None` when no lab router is configured; `Err` when it is configured
/// incompletely.
pub fn lab_config() -> Option<Result<RouterConfig, String>> {
    let address = std::env::var("ROUTEROS_LAB_ADDRESS").ok()?;
    Some(build(address))
}

fn build(address: String) -> Result<RouterConfig, String> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let user = var("ROUTEROS_LAB_USER").ok_or("set ROUTEROS_LAB_USER")?;
    let password = Password::new(var("ROUTEROS_LAB_PASSWORD").ok_or("set ROUTEROS_LAB_PASSWORD")?);
    let mut config = if let Some(fingerprint) = var("ROUTEROS_LAB_FINGERPRINT") {
        let trust = TlsTrust::pinned_sha256(&fingerprint).map_err(|e| e.to_string())?;
        RouterConfig::new(address, user, password, trust)
    } else if let Some(path) = var("ROUTEROS_LAB_CA_PEM") {
        let pem = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
        let trust = TlsTrust::custom_ca_pem(&pem).map_err(|e| e.to_string())?;
        RouterConfig::new(address, user, password, trust)
    } else if var("ROUTEROS_LAB_PLAINTEXT").as_deref() == Some("1") {
        RouterConfig::insecure_plaintext(address, user, password)
    } else {
        return Err(
            "set ROUTEROS_LAB_FINGERPRINT or ROUTEROS_LAB_CA_PEM (or ROUTEROS_LAB_PLAINTEXT=1 on an isolated lab)"
                .into(),
        );
    };
    config.server_name = var("ROUTEROS_LAB_SERVER_NAME");
    Ok(config)
}

/// p50, p95 and max of millisecond samples.
pub fn summary(mut samples: Vec<f64>) -> (f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    samples.sort_by(f64::total_cmp);
    let at = |p: f64| samples[((samples.len() - 1) as f64 * p).round() as usize];
    (at(0.5), at(0.95), samples[samples.len() - 1])
}
