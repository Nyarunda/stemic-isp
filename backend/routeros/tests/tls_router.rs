//! API-SSL against the mock router: each trust mode accepts the right
//! certificate and refuses everything else before any password is sent.
#![allow(clippy::unwrap_used)]

mod mock;

use isp_routeros::{Command, Error, Password, Router, RouterConfig, TlsTrust};
use mock::{test_tls_config, MockOptions, MockRouter, PASSWORD, USER};
use std::sync::atomic::Ordering;
use std::time::Duration;

const CA: &[u8] = include_bytes!("tls/ca.pem");
const OTHER_CA: &[u8] = include_bytes!("tls/other-ca.pem");
const ROUTER_FINGERPRINT: &str = include_str!("tls/router.sha256");

async fn tls_router() -> MockRouter {
    MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        interfaces: 2000,
        ..MockOptions::default()
    })
    .await
}

fn config(mock: &MockRouter, trust: TlsTrust) -> RouterConfig {
    let mut cfg = RouterConfig::new(mock.addr(), USER, Password::new(PASSWORD), trust);
    cfg.connect_timeout = Duration::from_secs(3);
    cfg
}

fn resources() -> Command {
    Command::new("/system/resource/print").unwrap()
}

#[tokio::test]
async fn own_ca_trust_checks_the_address_in_the_certificate() {
    let mock = tls_router().await;
    let router = Router::new(config(&mock, TlsTrust::custom_ca_pem(CA).unwrap()));
    let response = router.execute(&resources()).await.unwrap();
    assert_eq!(response.rows[0].get("board-name"), Some("hAP ax^2"));
    assert_eq!(mock.stats.tls_handshakes.load(Ordering::SeqCst), 1);

    // The certificate names localhost and 127.0.0.1, not this name.
    let mut wrong_name = config(&mock, TlsTrust::custom_ca_pem(CA).unwrap());
    wrong_name.server_name = Some("router.other.example".into());
    let refused = isp_routeros::connect(&wrong_name).await;
    assert!(matches!(refused, Err(Error::Tls(_))), "{refused:?}");

    let mut by_name = config(&mock, TlsTrust::custom_ca_pem(CA).unwrap());
    by_name.server_name = Some("localhost".into());
    assert!(isp_routeros::connect(&by_name).await.is_ok());
}

#[tokio::test]
async fn pinned_router_certificate_is_accepted_and_any_other_refused() {
    let mock = tls_router().await;
    let pinned = TlsTrust::pinned_sha256(ROUTER_FINGERPRINT.trim()).unwrap();
    let router = Router::new(config(&mock, pinned));
    assert!(router.execute(&resources()).await.is_ok());

    let wrong = TlsTrust::pinned_sha256(&"ab".repeat(32)).unwrap();
    let refused = isp_routeros::connect(&config(&mock, wrong)).await;
    assert!(matches!(refused, Err(Error::Tls(_))), "{refused:?}");
    // Only the pinned connection logged in: no password reached a mismatched peer.
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn untrusted_certificates_are_refused_before_login() {
    let mock = tls_router().await;
    for trust in [
        TlsTrust::custom_ca_pem(OTHER_CA).unwrap(),
        TlsTrust::PublicRoots,
    ] {
        let refused = isp_routeros::connect(&config(&mock, trust)).await;
        assert!(matches!(refused, Err(Error::Tls(_))), "{refused:?}");
    }
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 0);
    assert_eq!(mock.stats.tls_handshakes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn large_replies_streams_and_cancel_work_over_tls() {
    let mock = tls_router().await;
    let router = Router::new(config(&mock, TlsTrust::custom_ca_pem(CA).unwrap()));
    let all = router
        .execute(&Command::new("/interface/print").unwrap())
        .await
        .unwrap();
    assert_eq!(all.rows.len(), 2000);

    let mut events = router
        .stream(&Command::new("/interface/listen").unwrap())
        .await
        .unwrap();
    for _ in 0..3 {
        events.next().await.unwrap().unwrap();
    }
    events.cancel().await.unwrap();
    assert!(router.execute(&resources()).await.is_ok());
    assert_eq!(mock.stats.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn tls_client_against_a_plain_api_port_fails_quickly() {
    let plain = MockRouter::start(MockOptions::default()).await;
    let mut cfg = config(&plain, TlsTrust::custom_ca_pem(CA).unwrap());
    cfg.connect_timeout = Duration::from_millis(500);
    let started = std::time::Instant::now();
    let result = isp_routeros::connect(&cfg).await;
    assert!(
        matches!(
            result,
            Err(Error::Timeout(_) | Error::Tls(_) | Error::Io(_))
        ),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(plain.stats.logins.load(Ordering::SeqCst), 0);
}
