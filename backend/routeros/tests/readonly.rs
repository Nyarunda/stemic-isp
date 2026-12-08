//! Read-only manager protocol tests against the TLS loopback mock.
#![allow(clippy::unwrap_used)]

mod mock;

use isp_routeros::readonly::{read_mock, ReadFailure};
use isp_routeros::{Password, TlsTrust};
use mock::{test_tls_config, MockOptions, MockRouter, ReadFault, PASSWORD, USER};
use std::sync::atomic::Ordering;

const CA: &[u8] = include_bytes!("tls/ca.pem");
const OTHER_CA: &[u8] = include_bytes!("tls/other-ca.pem");
const PIN: &str = include_str!("tls/router.sha256");

async fn router(fault: ReadFault, interfaces: usize) -> MockRouter {
    MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        read_fault: fault,
        interfaces,
        ..MockOptions::default()
    })
    .await
}

#[tokio::test]
async fn read_path_is_tls_only_and_never_emits_mutation() {
    let mock = router(ReadFault::None, 8).await;
    for trust in [
        TlsTrust::pinned_sha256(PIN.trim()).unwrap(),
        TlsTrust::custom_ca_pem(CA).unwrap(),
    ] {
        let value = read_mock(
            mock.address,
            trust,
            None,
            USER.into(),
            Password::new(PASSWORD),
        )
        .await
        .unwrap();
        assert_eq!(value.cpu_percent, 3);
        assert_eq!(value.version_major, 7);
        assert_eq!(value.interface_count, 8);
        assert_eq!(value.package_count, 3);
    }
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 2);
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 8);
    assert_eq!(
        mock.stats.unexpected_read_commands.load(Ordering::SeqCst),
        0
    );
}

#[tokio::test]
async fn wrong_pin_ca_or_name_never_sends_a_login() {
    let mock = router(ReadFault::None, 8).await;
    for (trust, name) in [
        (TlsTrust::pinned_sha256(&"ab".repeat(32)).unwrap(), None),
        (TlsTrust::custom_ca_pem(OTHER_CA).unwrap(), None),
        (
            TlsTrust::custom_ca_pem(CA).unwrap(),
            Some("wrong.example".into()),
        ),
    ] {
        let result = read_mock(
            mock.address,
            trust,
            name,
            USER.into(),
            Password::new(PASSWORD),
        )
        .await;
        assert_eq!(result, Err(ReadFailure::Tls));
    }
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 0);
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn oversized_truncated_timeout_and_row_limit_are_not_observations() {
    for (fault, count) in [
        (ReadFault::Oversized, 8),
        (ReadFault::Truncated, 8),
        (ReadFault::Slow, 8),
        (ReadFault::None, 257),
    ] {
        let mock = router(fault, count).await;
        let result = read_mock(
            mock.address,
            TlsTrust::pinned_sha256(PIN.trim()).unwrap(),
            None,
            USER.into(),
            Password::new(PASSWORD),
        )
        .await;
        assert!(result.is_err());
        if matches!(fault, ReadFault::Slow) {
            assert_eq!(result, Err(ReadFailure::Timeout));
        }
        assert_eq!(
            mock.stats.unexpected_read_commands.load(Ordering::SeqCst),
            0
        );
    }
}
