//! End-to-end tests against the in-process mock router over real TCP.
#![allow(clippy::unwrap_used)]

mod mock;

use isp_routeros::{Command, Error, Password, Router, RouterConfig};
use mock::{MockOptions, MockRouter, PASSWORD, USER};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

fn config(router: &MockRouter) -> RouterConfig {
    RouterConfig::insecure_plaintext(router.addr(), USER, Password::new(PASSWORD))
}

#[tokio::test]
async fn logs_in_and_reads_system_resources() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let router = Router::new(config(&mock));
    let response = router
        .execute(&Command::new("/system/resource/print").unwrap())
        .await
        .unwrap();
    let row = &response.rows[0];
    assert_eq!(row.get("board-name"), Some("hAP ax^2"));
    assert_eq!(row.get("version"), Some("7.16.2 (stable)"));
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wrong_password_fails_and_backs_off() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let mut cfg = config(&mock);
    cfg.password = Password::new("wrong");
    let router = Router::new(cfg);
    let cmd = Command::new("/system/resource/print").unwrap();
    assert!(matches!(
        router.execute(&cmd).await,
        Err(Error::AuthenticationFailed)
    ));
    // The next call does not reach the router: credentials back off for minutes.
    match router.execute(&cmd).await {
        Err(Error::Backoff(wait)) => assert!(wait > Duration::from_secs(200), "{wait:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.stats.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn legacy_login_is_refused_unless_allowed() {
    let mock = MockRouter::start(MockOptions {
        legacy_login: true,
        ..MockOptions::default()
    })
    .await;
    let refused = isp_routeros::connect(&config(&mock)).await;
    assert!(
        matches!(refused, Err(Error::LegacyLoginRefused)),
        "{refused:?}"
    );

    let mut allowed = config(&mock);
    allowed.allow_legacy_login = true;
    let connection = isp_routeros::connect(&allowed).await.unwrap();
    let rows = connection
        .execute(&Command::new("/system/resource/print").unwrap())
        .await
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 1);

    let mut wrong = allowed.clone();
    wrong.password = Password::new("nope");
    assert!(matches!(
        isp_routeros::connect(&wrong).await,
        Err(Error::AuthenticationFailed)
    ));
}

#[tokio::test]
async fn proplist_and_queries_limit_what_the_router_sends() {
    let mock = MockRouter::start(MockOptions {
        interfaces: 1000,
        ..MockOptions::default()
    })
    .await;
    let router = Router::new(config(&mock));
    let all = router
        .execute(&Command::new("/interface/print").unwrap())
        .await
        .unwrap();
    assert_eq!(all.rows.len(), 1000);
    assert_eq!(all.rows[3].get("comment"), Some("uplink=primary"));

    let names = router
        .execute(
            &Command::new("/interface/print")
                .unwrap()
                .proplist(&["name"])
                .unwrap()
                .query_eq("type", "wlan")
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(names.rows.len(), 250);
    assert!(names
        .rows
        .iter()
        .all(|r| r.len() == 1 && r.get("name").unwrap().starts_with("wlan")));
}

#[tokio::test]
async fn many_callers_share_one_session_within_the_concurrency_limit() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let router = Arc::new(Router::new(config(&mock)));
    let mut tasks = Vec::new();
    for _ in 0..40 {
        let router = router.clone();
        tasks.push(tokio::spawn(async move {
            router
                .execute(
                    &Command::new("/test/sleep")
                        .unwrap()
                        .attr("ms", "20")
                        .unwrap(),
                )
                .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    assert_eq!(mock.stats.connections.load(Ordering::SeqCst), 1);
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);
    let max = mock.stats.max_in_flight.load(Ordering::SeqCst);
    assert!(
        (2..=4).contains(&max),
        "router saw {max} concurrent commands"
    );
}

#[tokio::test]
async fn streams_can_be_cancelled_and_the_session_continues() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let router = Router::new(config(&mock));
    let mut events = router
        .stream(&Command::new("/interface/listen").unwrap())
        .await
        .unwrap();
    for expected in 0..3 {
        let row = events.next().await.unwrap().unwrap();
        assert_eq!(row.get("event"), Some(expected.to_string().as_str()));
    }
    events.cancel().await.unwrap();
    assert_eq!(mock.stats.cancels.load(Ordering::SeqCst), 1);
    assert!(router
        .execute(&Command::new("/system/resource/print").unwrap())
        .await
        .is_ok());
}

#[tokio::test]
async fn dropping_a_stream_cancels_it_on_the_router() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let router = Router::new(config(&mock));
    let mut events = router
        .stream(&Command::new("/interface/listen").unwrap())
        .await
        .unwrap();
    events.next().await.unwrap();
    drop(events);
    for _ in 0..50 {
        if mock.stats.cancels.load(Ordering::SeqCst) == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no /cancel reached the router");
}

#[tokio::test]
async fn traps_are_errors_but_keep_the_session() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let router = Router::new(config(&mock));
    match router
        .execute(&Command::new("/no/such/thing").unwrap())
        .await
    {
        Err(Error::Trap(trap)) => assert_eq!(trap.message, "no such command prefix"),
        other => panic!("{other:?}"),
    }
    assert!(router
        .execute(&Command::new("/system/resource/print").unwrap())
        .await
        .is_ok());
    assert_eq!(mock.stats.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_closed_session_is_replaced_on_the_next_call() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let router = Router::new(config(&mock));
    let quit = router.execute(&Command::new("/quit").unwrap()).await;
    assert!(matches!(quit, Err(Error::Fatal(_))), "{quit:?}");
    assert!(router
        .execute(&Command::new("/system/resource/print").unwrap())
        .await
        .is_ok());
    assert_eq!(mock.stats.connections.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn unreachable_router_backs_off_exponentially() {
    // Bind then drop a listener to get a port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cfg = RouterConfig::insecure_plaintext(
        format!("127.0.0.1:{port}"),
        USER,
        Password::new(PASSWORD),
    );
    cfg.connect_timeout = Duration::from_millis(500);
    let router = Router::new(cfg);
    let cmd = Command::new("/system/resource/print").unwrap();
    assert!(matches!(router.execute(&cmd).await, Err(Error::Io(_))));
    assert!(matches!(router.execute(&cmd).await, Err(Error::Backoff(_))));
    assert_eq!(router.failures().await, 1);
}

#[tokio::test]
async fn row_limit_protects_memory() {
    let mock = MockRouter::start(MockOptions {
        interfaces: 500,
        ..MockOptions::default()
    })
    .await;
    let mut cfg = config(&mock);
    cfg.connection.max_rows = 100;
    let router = Router::new(cfg);
    let result = router
        .execute(&Command::new("/interface/print").unwrap())
        .await;
    assert!(matches!(result, Err(Error::TooManyRows(100))), "{result:?}");
    // The oversized command was cancelled; the session still works.
    assert!(router
        .execute(&Command::new("/system/resource/print").unwrap())
        .await
        .is_ok());
}

#[tokio::test]
async fn capabilities_are_discovered_once_and_cached() {
    let mock = MockRouter::start(MockOptions {
        interfaces: 12,
        ..MockOptions::default()
    })
    .await;
    let router = Router::new(config(&mock));
    let caps = router.capabilities().await.unwrap();
    assert_eq!(caps.board_name, "hAP ax^2");
    assert_eq!(caps.model.as_deref(), Some("C52iG-5HaxD2HaxD"));
    assert_eq!(caps.version, isp_routeros::Version::new(7, 16, 2));
    assert_eq!(caps.wifi, isp_routeros::WifiStack::Wifi);
    assert!(caps.has_rest_api());
    assert!(!caps.has_containers());
    assert_eq!(caps.interfaces.get("ether"), Some(&9));
    assert_eq!(caps.interfaces.get("wlan"), Some(&3));
    let commands = mock.stats.commands.load(Ordering::SeqCst);
    // Served from cache: no further commands reach the router.
    router.capabilities().await.unwrap();
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), commands);
    router.refresh_capabilities().await;
    router.capabilities().await.unwrap();
    assert!(mock.stats.commands.load(Ordering::SeqCst) > commands);
}
