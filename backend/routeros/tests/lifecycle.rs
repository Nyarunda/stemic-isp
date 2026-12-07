//! The lifecycle manager against the mock router: first-contact login,
//! routine checks without credentials, outages, recovery, and the rules that
//! stop probing after rejected credentials or certificates.
#![allow(clippy::unwrap_used)]

mod mock;

use isp_routeros::lifecycle::{Action, Transition};
use isp_routeros::{
    check_due, Failure, Lifecycle, Password, Policy, RouterConfig, State, TlsTrust,
};
use mock::{test_tls_config, MockOptions, MockRouter, PASSWORD, USER};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

const CA: &[u8] = include_bytes!("tls/ca.pem");

fn config(address: String, password: &str) -> RouterConfig {
    let mut config = RouterConfig::new(
        address,
        USER,
        Password::new(password),
        TlsTrust::custom_ca_pem(CA).unwrap(),
    );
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

async fn closed_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().to_string()
}

#[tokio::test]
async fn first_check_logs_in_and_later_checks_only_verify_the_certificate() {
    let mock = tls_mock().await;
    let router = Lifecycle::new(config(mock.addr(), PASSWORD), Policy::default());
    assert_eq!(router.snapshot().state, State::Unknown);
    assert!(router.is_due(), "a new router is checked at once");

    let first = router.check().await;
    assert!(first.probed);
    assert_eq!(
        first.transition,
        Some(Transition {
            from: State::Unknown,
            to: State::Reachable
        })
    );
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);
    assert!(first.snapshot.latency.is_some());
    assert!(!router.is_due(), "next check is about a minute away");
    let wait = first.snapshot.next_check_in.unwrap();
    assert!(wait > Duration::from_secs(55) && wait <= Duration::from_secs(67));

    for _ in 0..3 {
        let routine = router.check().await;
        assert_eq!(routine.transition, None);
        assert_eq!(routine.snapshot.state, State::Reachable);
    }
    assert_eq!(
        mock.stats.logins.load(Ordering::SeqCst),
        1,
        "routine checks never log in"
    );
    assert_eq!(
        mock.stats.connections.load(Ordering::SeqCst),
        4,
        "one connection per check"
    );
}

#[tokio::test]
async fn an_unreachable_router_degrades_and_goes_down_with_backoff() {
    let router = Lifecycle::new(config(closed_address().await, PASSWORD), Policy::default());
    let one = router.check().await;
    assert_eq!(one.snapshot.state, State::Degraded);
    assert_eq!(
        one.snapshot.last_failure.map(|(_, failure)| failure),
        Some(Failure::Refused)
    );
    let delay = one.snapshot.next_check_in.unwrap();
    assert!(delay > Duration::from_secs(13) && delay <= Duration::from_secs(17));
    assert!(!router.is_due());

    router.check().await;
    let three = router.check().await;
    assert_eq!(three.snapshot.state, State::Down);
    assert_eq!(three.snapshot.consecutive_failures, 3);
    assert_eq!(
        three.transition.map(|t| (t.from, t.to)),
        Some((State::Degraded, State::Down))
    );
    assert!(three.snapshot.next_check_in.unwrap() > Duration::from_secs(55));
}

#[tokio::test]
async fn a_rejected_password_is_tried_once_and_then_left_alone_until_resumed() {
    let mock = tls_mock().await;
    let wrong = Lifecycle::new(config(mock.addr(), "wrong password"), Policy::default());
    let checked = wrong.check().await;
    assert_eq!(
        checked.snapshot.state,
        State::ActionRequired(Action::FixCredentials)
    );
    assert_eq!(checked.snapshot.next_check_in, None);
    assert!(!wrong.is_due());

    // Further checks send nothing: no TLS, no login.
    let connections = mock.stats.connections.load(Ordering::SeqCst);
    assert_eq!(connections, 1, "the one login attempt");
    for _ in 0..3 {
        let again = wrong.check().await;
        assert!(!again.probed);
        assert_eq!(again.transition, None);
    }
    assert_eq!(mock.stats.connections.load(Ordering::SeqCst), connections);
    assert_eq!(
        mock.stats.logins.load(Ordering::SeqCst),
        0,
        "never accepted"
    );

    // After the credential is replaced and the router resumed, it recovers.
    let fixed = Lifecycle::new(config(mock.addr(), PASSWORD), Policy::default());
    assert_eq!(fixed.check().await.snapshot.state, State::Reachable);
    assert_eq!(wrong.resume().map(|t| t.to), Some(State::Unknown));
    assert!(wrong.is_due());
}

#[tokio::test]
async fn a_changed_certificate_is_never_accepted_automatically() {
    let mock = tls_mock().await;
    let mut config = config(mock.addr(), PASSWORD);
    config.transport =
        isp_routeros::Transport::Tls(TlsTrust::pinned_sha256(&"cd".repeat(32)).unwrap());
    let router = Lifecycle::new(config, Policy::default());
    let checked = router.check().await;
    assert_eq!(
        checked.snapshot.state,
        State::ActionRequired(Action::VerifyCertificate)
    );
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 0);
    assert!(!router.check().await.probed);
}

#[tokio::test]
async fn due_routers_are_checked_with_bounded_concurrency() {
    let up = tls_mock().await;
    let bad_password = tls_mock().await;
    let routers: Vec<Arc<Lifecycle>> = vec![
        Arc::new(Lifecycle::new(
            config(up.addr(), PASSWORD),
            Policy::default(),
        )),
        Arc::new(Lifecycle::new(
            config(bad_password.addr(), "nope"),
            Policy::default(),
        )),
        Arc::new(Lifecycle::new(
            config(closed_address().await, PASSWORD),
            Policy::default(),
        )),
    ];
    let changes = check_due(&routers, 2).await;
    assert_eq!(changes.len(), 3, "all three left the unknown state");
    let state_of = |index: usize| routers[index].snapshot().state;
    assert_eq!(state_of(0), State::Reachable);
    assert_eq!(state_of(1), State::ActionRequired(Action::FixCredentials));
    assert_eq!(state_of(2), State::Degraded);

    // Nothing is due straight afterwards: no traffic at all.
    let before = up.stats.connections.load(Ordering::SeqCst);
    assert!(check_due(&routers, 2).await.is_empty());
    assert_eq!(up.stats.connections.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn debug_output_and_snapshots_hold_no_secrets() {
    let mock = tls_mock().await;
    let router = Lifecycle::new(config(mock.addr(), PASSWORD), Policy::default());
    let checked = router.check().await;
    let shown = format!("{router:?} {checked:?}");
    assert!(
        !shown.contains(PASSWORD) && !shown.contains(USER),
        "{shown}"
    );
}
