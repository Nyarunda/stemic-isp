//! The reachability probe against the mock router: each depth, each failure
//! class, bounded time, and no credentials sent before the certificate is
//! trusted.
#![allow(clippy::unwrap_used)]

mod mock;

use isp_routeros::{probe, Depth, Failure, Outcome, Password, RouterConfig, Stage, TlsTrust};
use mock::{test_tls_config, MockOptions, MockRouter, PASSWORD, USER};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

const CA: &[u8] = include_bytes!("tls/ca.pem");
const OTHER_CA: &[u8] = include_bytes!("tls/other-ca.pem");
const ROUTER_FINGERPRINT: &str = include_str!("tls/router.sha256");

fn tls_config(mock: &MockRouter, trust: TlsTrust, password: &str) -> RouterConfig {
    let mut config = RouterConfig::new(mock.addr(), USER, Password::new(password), trust);
    config.connect_timeout = Duration::from_secs(2);
    config.login_timeout = Duration::from_secs(2);
    config
}

async fn tls_mock() -> MockRouter {
    MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        ..MockOptions::default()
    })
    .await
}

fn failed(report: &isp_routeros::Report) -> (Stage, Failure) {
    match report.outcome {
        Outcome::Failed { stage, failure } => (stage, failure),
        Outcome::Reachable => panic!("expected a failure: {report:?}"),
    }
}

#[tokio::test]
async fn each_depth_reports_the_steps_it_reached() {
    let mock = tls_mock().await;
    let config = tls_config(&mock, TlsTrust::custom_ca_pem(CA).unwrap(), PASSWORD);

    let tcp = probe(&config, Depth::Tcp).await;
    assert!(tcp.is_reachable());
    assert!(tcp.tcp.is_some() && tcp.tls.is_none() && tcp.login.is_none());
    assert_eq!(mock.stats.tls_handshakes.load(Ordering::SeqCst), 0);

    let tls = probe(&config, Depth::Tls).await;
    assert!(tls.is_reachable());
    assert!(tls.tcp.is_some() && tls.tls.is_some() && tls.login.is_none());
    assert_eq!(
        mock.stats.logins.load(Ordering::SeqCst),
        0,
        "a TLS probe never sends credentials"
    );

    let login = probe(&config, Depth::Login).await;
    assert!(login.is_reachable());
    assert!(login.tcp.is_some() && login.tls.is_some() && login.login.is_some());
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);
    assert_eq!(
        mock.stats.commands.load(Ordering::SeqCst),
        1,
        "only the login command is sent"
    );
    assert!(login.elapsed >= login.tcp.unwrap());
}

#[tokio::test]
async fn pinned_certificate_is_accepted_and_a_wrong_pin_is_a_certificate_failure() {
    let mock = tls_mock().await;
    let pinned = TlsTrust::pinned_sha256(ROUTER_FINGERPRINT.trim()).unwrap();
    assert!(probe(&tls_config(&mock, pinned, PASSWORD), Depth::Login)
        .await
        .is_reachable());

    let wrong = TlsTrust::pinned_sha256(&"ab".repeat(32)).unwrap();
    let report = probe(&tls_config(&mock, wrong, PASSWORD), Depth::Login).await;
    assert_eq!(failed(&report), (Stage::Tls, Failure::CertificateRejected));
    assert!(report.tcp.is_some() && report.tls.is_none());

    let other_ca = TlsTrust::custom_ca_pem(OTHER_CA).unwrap();
    let report = probe(&tls_config(&mock, other_ca, PASSWORD), Depth::Login).await;
    assert_eq!(failed(&report), (Stage::Tls, Failure::CertificateRejected));

    let mut wrong_name = tls_config(&mock, TlsTrust::custom_ca_pem(CA).unwrap(), PASSWORD);
    wrong_name.server_name = Some("router.other.example".into());
    let report = probe(&wrong_name, Depth::Login).await;
    assert_eq!(failed(&report), (Stage::Tls, Failure::CertificateRejected));

    // Every refused certificate stopped the probe before any password.
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wrong_password_is_reported_once_and_distinctly() {
    let mock = tls_mock().await;
    let config = tls_config(
        &mock,
        TlsTrust::custom_ca_pem(CA).unwrap(),
        "not the password",
    );
    let report = probe(&config, Depth::Login).await;
    assert_eq!(
        failed(&report),
        (Stage::Login, Failure::AuthenticationRejected)
    );
    assert!(report.tls.is_some() && report.login.is_none());
    // The same credentials are fine for the lower depths.
    assert!(probe(&config, Depth::Tls).await.is_reachable());
}

#[tokio::test]
async fn closed_port_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);
    let mut config = RouterConfig::insecure_plaintext(address, USER, Password::new(PASSWORD));
    config.connect_timeout = Duration::from_secs(2);
    let report = probe(&config, Depth::Login).await;
    assert_eq!(failed(&report), (Stage::Tcp, Failure::Refused));
    assert!(report.tcp.is_none());
}

#[tokio::test]
async fn silent_router_times_out_within_bounds() {
    // Accepts TCP, then never speaks: a TLS handshake cannot complete.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    let mut config = RouterConfig::new(
        address,
        USER,
        Password::new(PASSWORD),
        TlsTrust::custom_ca_pem(CA).unwrap(),
    );
    config.connect_timeout = Duration::from_millis(300);
    config.login_timeout = Duration::from_millis(300);
    let started = Instant::now();
    let report = probe(&config, Depth::Login).await;
    assert_eq!(failed(&report), (Stage::Tls, Failure::TimedOut));
    assert!(report.tcp.is_some());
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn silent_login_times_out_at_the_login_step() {
    // A plain-API server that accepts and never answers the login.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    let mut config = RouterConfig::insecure_plaintext(address, USER, Password::new(PASSWORD));
    config.connect_timeout = Duration::from_millis(300);
    config.login_timeout = Duration::from_millis(300);
    let report = probe(&config, Depth::Login).await;
    assert_eq!(failed(&report), (Stage::Login, Failure::TimedOut));
    assert!(report.tcp.is_some());
}

#[tokio::test]
async fn plain_port_speaking_the_wrong_protocol_is_a_tls_failure() {
    // A TLS client against the plain API port: the router answers garbage
    // (or nothing) to the ClientHello.
    let mock = MockRouter::start(MockOptions::default()).await;
    let config = tls_config(&mock, TlsTrust::custom_ca_pem(CA).unwrap(), PASSWORD);
    let report = probe(&config, Depth::Login).await;
    let (stage, failure) = failed(&report);
    assert_eq!(stage, Stage::Tls);
    assert!(
        matches!(failure, Failure::TlsFailed | Failure::TimedOut),
        "{failure:?}"
    );
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn plaintext_transport_probes_without_tls() {
    let mock = MockRouter::start(MockOptions::default()).await;
    let mut config = RouterConfig::insecure_plaintext(mock.addr(), USER, Password::new(PASSWORD));
    config.connect_timeout = Duration::from_secs(2);
    let tls = probe(&config, Depth::Tls).await;
    assert!(tls.is_reachable() && tls.tls.is_none());
    let login = probe(&config, Depth::Login).await;
    assert!(login.is_reachable() && login.login.is_some());
}

#[tokio::test]
async fn reports_never_contain_secrets() {
    let mock = tls_mock().await;
    let config = tls_config(&mock, TlsTrust::custom_ca_pem(CA).unwrap(), PASSWORD);
    let report = probe(&config, Depth::Login).await;
    let shown = format!("{report:?}");
    assert!(
        !shown.contains(PASSWORD) && !shown.contains(USER),
        "{shown}"
    );
}
