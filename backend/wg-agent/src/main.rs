//! Agent entry point: validates settings, then runs the cycle loop. It is in dry-run mode, which never
//! changes the interface, unless `WG_AGENT_LIVE` holds the exact activation phrase. Exit codes: 0 stopped by
//! a termination signal, 1 a cycle failed, 2 bad settings, 4 startup failed.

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
    #[cfg(target_os = "linux")]
    {
        use isp_wg_agent::runtime::{run, RunEnd};
        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        else {
            eprintln!("event=refused reason=runtime_unavailable");
            std::process::exit(2);
        };
        let code = match runtime.block_on(run(&config)) {
            RunEnd::Shutdown => 0,
            RunEnd::Stopped(_) => 1,
            RunEnd::Startup(_) => {
                println!("event=stopped reason=startup_failed");
                4
            }
        };
        std::process::exit(code);
    }
    #[cfg(not(target_os = "linux"))]
    {
        println!("event=not_running reason=linux_only");
        std::process::exit(3);
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("isp-wg-agent: unsupported platform");
    std::process::exit(2);
}
