//! Agent entry point. Configuration and audit are wired; the database connection and the lock backend
//! are not, so this binary validates its settings, reports its mode and stops. It never changes a
//! host, and it is in dry-run mode unless `WG_AGENT_LIVE` holds the exact activation phrase.

#[cfg(unix)]
fn main() {
    use isp_wg_agent::{audit, config::AgentConfig};

    let vars: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with("WG_AGENT_"))
        .collect();
    let pairs = vars.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let config = match AgentConfig::from_pairs(pairs) {
        Ok(config) => config,
        Err(error) => {
            // Names only: a value, which may be a key, is never printed.
            match error {
                isp_wg_agent::config::ConfigError::Missing(name) => {
                    eprintln!("event=refused reason=missing_setting setting={name}")
                }
                isp_wg_agent::config::ConfigError::Invalid(name) => {
                    eprintln!("event=refused reason=invalid_setting setting={name}")
                }
                isp_wg_agent::config::ConfigError::LiveRefused => {
                    eprintln!("event=refused reason=live_not_confirmed")
                }
            }
            std::process::exit(2);
        }
    };
    println!("{}", audit::start(config.is_live()));
    println!("event=not_running reason=database_and_lock_backend_not_wired");
    std::process::exit(3);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("isp-wg-agent: unsupported platform");
    std::process::exit(2);
}
