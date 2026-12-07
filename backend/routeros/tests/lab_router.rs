//! Phase 2J: read-only tests against a real MikroTik router.
//!
//! Skipped unless `ROUTEROS_LAB_ADDRESS` is set (see `tests/lab/env.rs`).
//! Only `print` commands are sent; nothing on the router is changed. Run:
//!
//! ```sh
//! ROUTEROS_LAB_ADDRESS=192.168.88.1:8729 ROUTEROS_LAB_USER=stemic-ro \
//! ROUTEROS_LAB_PASSWORD='...' ROUTEROS_LAB_FINGERPRINT=ab:cd:... \
//!   cargo test -p isp-routeros --test lab_router -- --nocapture --test-threads=1
//! ```
#![allow(clippy::unwrap_used)]

#[path = "lab/env.rs"]
mod env;

use isp_routeros::{Command, Error, Router};
use std::sync::Arc;
use std::time::Instant;

fn lab_router() -> Option<Router> {
    match env::lab_config()? {
        Ok(config) => Some(Router::new(config)),
        Err(message) => panic!("laboratory router configured incompletely: {message}"),
    }
}

macro_rules! lab_or_skip {
    () => {
        match lab_router() {
            Some(router) => router,
            None => {
                eprintln!("skipping: ROUTEROS_LAB_ADDRESS not set");
                return;
            }
        }
    };
}

#[tokio::test]
async fn lab_discovers_capabilities() {
    let router = lab_or_skip!();
    let caps = router.capabilities().await.unwrap();
    println!("{caps:#?}");
    assert!(!caps.board_name.is_empty());
    assert!(caps.version.major >= 6);
    assert!(caps.total_memory > 0);
    assert!(!caps.needs_legacy_login(), "router is older than 6.43");
}

#[tokio::test]
async fn lab_concurrent_reads_share_one_session() {
    let router = Arc::new(lab_or_skip!());
    let command = Command::new("/system/resource/print")
        .unwrap()
        .proplist(&["uptime", "cpu-load", "free-memory"])
        .unwrap();
    router.execute(&command).await.unwrap();

    let mut sequential = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        router.execute(&command).await.unwrap();
        sequential.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let start = Instant::now();
    let tasks: Vec<_> = (0..40)
        .map(|_| {
            let router = router.clone();
            let command = command.clone();
            tokio::spawn(async move { router.execute(&command).await })
        })
        .collect();
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let concurrent = start.elapsed().as_secs_f64() * 1000.0;
    let (p50, p95, max) = env::summary(sequential);
    println!("sequential: p50 {p50:.1} ms, p95 {p95:.1} ms, max {max:.1} ms; 40 concurrent in {concurrent:.0} ms");
    assert_eq!(router.failures().await, 0);
}

#[tokio::test]
async fn lab_interface_listing_with_proplist() {
    let router = lab_or_skip!();
    let response = router
        .execute(
            &Command::new("/interface/print")
                .unwrap()
                .proplist(&["name", "type", "running"])
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!response.rows.is_empty());
    for row in &response.rows {
        assert!(
            row.len() <= 3,
            "router returned unrequested properties: {row:?}"
        );
        println!(
            "{} {} running={}",
            row.get_lossy("name").unwrap_or_default(),
            row.get_lossy("type").unwrap_or_default(),
            row.get_lossy("running").unwrap_or_default()
        );
    }
}

#[tokio::test]
async fn lab_streaming_print_can_be_cancelled() {
    let router = lab_or_skip!();
    // `interval` makes print repeat until cancelled (read-only).
    let command = Command::new("/system/resource/print")
        .unwrap()
        .proplist(&["uptime", "cpu-load"])
        .unwrap()
        .attr("interval", "1")
        .unwrap();
    let mut stream = router.stream(&command).await.unwrap();
    for _ in 0..2 {
        let row = stream.next().await.unwrap().unwrap();
        println!(
            "uptime={:?} cpu-load={:?}",
            row.get("uptime"),
            row.get("cpu-load")
        );
    }
    stream.cancel().await.unwrap();
    // The session is still usable afterwards.
    router
        .execute(&Command::new("/system/identity/print").unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn lab_unknown_command_is_a_trap_not_a_disconnect() {
    let router = lab_or_skip!();
    let result = router
        .execute(&Command::new("/stemic/does/not/exist").unwrap())
        .await;
    assert!(matches!(result, Err(Error::Trap(_))), "{result:?}");
    router
        .execute(&Command::new("/system/identity/print").unwrap())
        .await
        .unwrap();
}
