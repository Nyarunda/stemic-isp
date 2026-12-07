//! Client addresses behind reverse proxies: forwarding headers are believed
//! only from configured proxies, so a client cannot dodge per-source sign-in
//! limits by forging `X-Forwarded-For`.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use isp_api::client_ip::TrustedProxies;
use std::net::SocketAddr;

/// Per-source sign-in limit (requests per minute), from `auth::rate_limit`.
const PER_SOURCE_LIMIT: usize = 120;

// An empty email is rejected after the rate-limit check and before any
// password hashing, so these attempts are cheap but still counted.
const NO_EMAIL: &str = "";

#[tokio::test]
async fn forged_forwarding_headers_do_not_bypass_limits() {
    let Some(app) = common::setup().await else {
        return;
    };
    let attacker: SocketAddr = "203.0.113.5:40000".parse().unwrap();
    for i in 0..PER_SOURCE_LIMIT {
        let forged = format!("198.51.{}.{}", i / 200, i % 200 + 1);
        let status = app.login_from(attacker, Some(&forged), NO_EMAIL).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    let status = app
        .login_from(attacker, Some("192.0.2.200"), NO_EMAIL)
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Another real peer is unaffected.
    let other: SocketAddr = "203.0.113.6:40000".parse().unwrap();
    assert_eq!(
        app.login_from(other, None, NO_EMAIL).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn trusted_proxy_limits_each_real_client_separately() {
    let proxies = TrustedProxies::parse("10.0.0.0/8").unwrap();
    let Some(app) = common::setup_with_proxies(proxies).await else {
        return;
    };
    let proxy: SocketAddr = "10.0.0.2:51000".parse().unwrap();

    // One client behind the proxy, forging extra entries on the left each
    // time: the proxy-appended address is what counts, so it is limited.
    for i in 0..PER_SOURCE_LIMIT {
        let chain = format!("192.0.2.{}, 198.51.100.7", i % 250 + 1);
        assert_eq!(
            app.login_from(proxy, Some(&chain), NO_EMAIL).await,
            StatusCode::UNAUTHORIZED,
            "attempt {i}"
        );
    }
    assert_eq!(
        app.login_from(proxy, Some("1.1.1.1, 198.51.100.7"), NO_EMAIL)
            .await,
        StatusCode::TOO_MANY_REQUESTS
    );

    // A different client through the same proxy is not blocked by the first.
    assert_eq!(
        app.login_from(proxy, Some("198.51.100.8"), NO_EMAIL).await,
        StatusCode::UNAUTHORIZED
    );
}
