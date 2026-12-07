//! Probe a router: capabilities and response times, read-only.
//!
//! ```sh
//! ROUTEROS_LAB_ADDRESS=192.168.88.1:8729 ROUTEROS_LAB_USER=stemic-ro \
//! ROUTEROS_LAB_PASSWORD='...' ROUTEROS_LAB_FINGERPRINT=ab:cd:... \
//!   cargo run -p isp-routeros --example probe --release
//! ```
//!
//! Settings are described in `tests/lab/env.rs`.

#[path = "../tests/lab/env.rs"]
mod env;

use isp_routeros::{Command, Router};
use std::process::ExitCode;
use std::time::Instant;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let config = match env::lab_config() {
        None => {
            eprintln!("set ROUTEROS_LAB_ADDRESS and the other ROUTEROS_LAB_* variables (see tests/lab/env.rs)");
            return ExitCode::from(2);
        }
        Some(Err(message)) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
        Some(Ok(config)) => config,
    };
    let router = Router::new(config);

    let start = Instant::now();
    if let Err(error) = router.connection().await {
        eprintln!("could not connect and log in: {error}");
        return ExitCode::FAILURE;
    }
    println!(
        "connected and logged in in {:.0} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );

    match router.capabilities().await {
        Ok(caps) => {
            println!(
                "board:        {} {}",
                caps.board_name,
                caps.model.as_deref().unwrap_or("(not a RouterBOARD)")
            );
            println!(
                "RouterOS:     {} {}",
                caps.version,
                caps.channel.as_deref().unwrap_or("")
            );
            println!(
                "architecture: {} ({} x {} MHz)",
                caps.architecture,
                caps.cpu_count,
                caps.cpu_frequency_mhz.unwrap_or(0)
            );
            println!(
                "memory:       {} MiB, {}% used",
                caps.total_memory / (1024 * 1024),
                caps.memory_used_percent()
            );
            if let (Some(total), Some(free)) = (caps.total_storage, caps.free_storage) {
                println!(
                    "storage:      {} MiB, {} MiB free",
                    total / (1024 * 1024),
                    free / (1024 * 1024)
                );
            }
            println!("wifi stack:   {:?}", caps.wifi);
            println!(
                "REST API:     {}",
                if caps.has_rest_api() {
                    "available"
                } else {
                    "not available"
                }
            );
            println!(
                "packages:     {}",
                caps.packages.keys().cloned().collect::<Vec<_>>().join(", ")
            );
            println!("interfaces:   {:?}", caps.interfaces);
        }
        Err(error) => {
            eprintln!("capability discovery failed: {error}");
            return ExitCode::FAILURE;
        }
    }

    let Ok(command) = Command::new("/system/resource/print").and_then(|c| c.proplist(&["uptime"]))
    else {
        return ExitCode::FAILURE;
    };
    let mut samples = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        if let Err(error) = router.execute(&command).await {
            eprintln!("read failed: {error}");
            return ExitCode::FAILURE;
        }
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let (p50, p95, max) = env::summary(samples);
    println!("round trip:   p50 {p50:.1} ms, p95 {p95:.1} ms, max {max:.1} ms (20 reads)");
    ExitCode::SUCCESS
}
