//! The REST adapter against the in-process mock: reading, creating, changing
//! and removing items, RouterOS-style errors, hostile or sloppy responses,
//! limits, timeouts, backoff, TLS trust, capability discovery and the
//! binary-first protocol selection.
#![allow(clippy::unwrap_used)]

mod mock;

use isp_routeros::rest::discover;
use isp_routeros::{
    CommandError, Error, Gateway, Password, Protocol, RestClient, RestConfig, Router, RouterConfig,
    TlsTrust, WifiStack,
};
use mock::rest::{MockRest, RestOptions};
use mock::{test_tls_config, MockOptions, MockRouter, PASSWORD, USER};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

const CA: &[u8] = include_bytes!("tls/ca.pem");
const OTHER_CA: &[u8] = include_bytes!("tls/other-ca.pem");
const ROUTER_FINGERPRINT: &str = include_str!("tls/router.sha256");

async fn plain_mock() -> MockRest {
    MockRest::start(RestOptions::default()).await
}

async fn tls_mock() -> MockRest {
    MockRest::start(RestOptions {
        tls: Some(test_tls_config()),
        ..RestOptions::default()
    })
    .await
}

fn plain_config(address: &str) -> RestConfig {
    let mut config = RestConfig::insecure_plaintext(address, USER, Password::new(PASSWORD));
    config.connect_timeout = Duration::from_secs(3);
    config
}

fn plain(mock: &MockRest) -> RestClient {
    RestClient::new(plain_config(&mock.addr())).unwrap()
}

fn tls_client(mock: &MockRest, trust: TlsTrust) -> RestClient {
    let mut config = RestConfig::new(mock.addr(), USER, Password::new(PASSWORD), trust);
    config.connect_timeout = Duration::from_secs(3);
    RestClient::new(config).unwrap()
}

async fn closed_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().to_string()
}

fn trap_of(result: Result<Value, Error>) -> (Option<u8>, String) {
    match result {
        Err(Error::Trap(trap)) => (trap.category, trap.message),
        other => panic!("expected a trap, got {other:?}"),
    }
}

#[tokio::test]
async fn reads_rows_asking_only_for_what_is_needed() {
    let mock = plain_mock().await;
    let client = plain(&mock);
    let rows = client
        .print("/system/resource", &["board-name", "version"], &[])
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("board-name"), Some("hAP ax^2"));
    assert_eq!(rows[0].get("version"), Some("7.16.2 (stable)"));
    assert_eq!(rows[0].get("uptime"), None, "proplist is honoured");

    let head = mock.last_head();
    assert!(
        head.starts_with("GET /rest/system/resource?.proplist=board-name,version HTTP/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains("Connection: close\r\n"));
    assert!(head.contains("Authorization: Basic "));
    assert!(
        !head.contains(PASSWORD),
        "credentials never appear in clear"
    );
    assert!(
        !head.lines().next().unwrap().contains(USER),
        "nor in the URL"
    );

    let ether = client
        .print("/interface", &["name", "type"], &[("type", "ether")])
        .await
        .unwrap();
    assert_eq!(ether.len(), 3);
    assert!(ether.iter().all(|row| row.get("type") == Some("ether")));
    assert!(mock.last_head().contains("type=ether"));
}

#[tokio::test]
async fn items_are_created_changed_and_removed() {
    let mock = plain_mock().await;
    let client = plain(&mock);

    let created = client
        .put(
            "/ip/address",
            &json!({"address": "10.0.0.1/24", "interface": "ether1"}),
        )
        .await
        .unwrap();
    let id = created[".id"].as_str().unwrap().to_string();
    assert_eq!(created["address"], "10.0.0.1/24");
    assert_eq!(
        serde_json::from_slice::<Value>(&mock.last_body()).unwrap(),
        json!({"address": "10.0.0.1/24", "interface": "ether1"})
    );

    // A duplicate is refused with the router's own explanation.
    let (category, message) = trap_of(
        client
            .put(
                "/ip/address",
                &json!({"address": "10.0.0.1/24", "interface": "ether1"}),
            )
            .await,
    );
    assert_eq!(category, Some(1));
    assert!(message.contains("already have such address"), "{message}");

    let changed = client
        .patch(
            &format!("/ip/address/{id}"),
            &json!({"comment": "customer 1"}),
        )
        .await
        .unwrap();
    assert_eq!(changed["comment"], "customer 1");
    assert!(mock
        .last_head()
        .starts_with("PATCH /rest/ip/address/*1 HTTP/1.1"));

    let rows = client.print("/ip/address", &[], &[]).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get(".id"), Some(id.as_str()));
    assert_eq!(rows[0].get("comment"), Some("customer 1"));

    // Commands are POSTed.
    let command = client
        .post(
            "/ip/address/add",
            &json!({"address": "10.0.1.1/24", "interface": "ether2"}),
        )
        .await
        .unwrap();
    assert_eq!(command["ret"], "*2");

    // Removal returns nothing; a second removal says the item is gone.
    assert_eq!(
        client.delete(&format!("/ip/address/{id}")).await.unwrap(),
        Value::Null
    );
    assert!(mock
        .last_head()
        .starts_with("DELETE /rest/ip/address/*1 HTTP/1.1"));
    let (category, _) = trap_of(client.delete(&format!("/ip/address/{id}")).await);
    assert_eq!(category, Some(0));
    let (category, _) = trap_of(client.patch("/ip/address/*99", &json!({"a": "b"})).await);
    assert_eq!(category, Some(0));
    assert_eq!(
        client.print("/ip/address", &[], &[]).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn invalid_requests_never_reach_the_router() {
    let mock = plain_mock().await;
    let mut config = plain_config(&mock.addr());
    config.max_request_bytes = 64;
    let client = RestClient::new(config).unwrap();

    let big = json!({"comment": "x".repeat(200)});
    assert!(matches!(
        client.put("/ip/address", &big).await,
        Err(Error::Command(CommandError::BodyTooLarge { limit: 64 }))
    ));
    for bad in [
        "",
        "/",
        "ip/address",
        "/ip/../system",
        "/ip/address?x=1",
        "/a b",
    ] {
        assert!(
            matches!(
                client.get(bad, &[]).await,
                Err(Error::Command(CommandError::InvalidPath))
            ),
            "{bad:?}"
        );
    }
    assert!(client.get("/x", &[("bad name", "v")]).await.is_err());
    assert!(client
        .request(isp_routeros::Method::Get, "/x", &[], Some(&json!({})))
        .await
        .is_err());
    assert_eq!(mock.stats.requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn router_errors_keep_their_meaning() {
    let mock = plain_mock().await;
    let client = plain(&mock);
    let (category, message) = trap_of(client.get("/fail/permission", &[]).await);
    assert_eq!(category, Some(4));
    assert_eq!(message, "not enough permissions (9)");
    let (category, message) = trap_of(client.get("/fail/plain", &[]).await);
    assert_eq!((category, message.as_str()), (Some(4), "HTTP 500"));
    let (category, _) = trap_of(client.get("/no/such/menu", &[]).await);
    assert_eq!(category, Some(0));
    // Router-level errors are not connectivity problems: no backoff.
    assert!(client.get("/system/resource", &[]).await.is_ok());
}

#[tokio::test]
async fn rejected_credentials_back_off_instead_of_hammering_the_router() {
    let mock = plain_mock().await;
    let mut config = plain_config(&mock.addr());
    config.password = Password::new("wrong password");
    let client = RestClient::new(config).unwrap();

    assert!(matches!(
        client.get("/system/resource", &[]).await,
        Err(Error::AuthenticationFailed)
    ));
    match client.get("/system/resource", &[]).await {
        Err(Error::Backoff(wait)) => assert!(wait > Duration::from_secs(250), "{wait:?}"),
        other => panic!("expected backoff, got {other:?}"),
    }
    assert_eq!(mock.stats.requests.load(Ordering::SeqCst), 1);
    assert_eq!(mock.stats.authenticated.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unreachable_router_backs_off_like_the_binary_client() {
    let client = RestClient::new(plain_config(&closed_address().await)).unwrap();
    assert!(matches!(
        client.get("/system/resource", &[]).await,
        Err(Error::Io(_))
    ));
    match client.get("/system/resource", &[]).await {
        Err(Error::Backoff(wait)) => assert!(wait <= Duration::from_secs(1), "{wait:?}"),
        other => panic!("expected backoff, got {other:?}"),
    }
}

#[tokio::test]
async fn unusual_but_valid_framing_is_understood() {
    let mock = plain_mock().await;
    let client = plain(&mock);
    assert_eq!(
        client.get("/odd/chunked", &[]).await.unwrap(),
        json!([{"name": "if0"}])
    );
    assert_eq!(
        client
            .get("/odd/chunked-extension-and-trailer", &[])
            .await
            .unwrap(),
        json!({"a": 1})
    );
    assert_eq!(
        client.get("/odd/unframed", &[]).await.unwrap(),
        json!({"a": "until close"})
    );
}

#[tokio::test]
async fn hostile_or_broken_responses_are_refused() {
    let mock = plain_mock().await;
    // A fresh client per case: framing failures put a client into backoff.
    let fresh = || {
        let mut config = plain_config(&mock.addr());
        config.max_response_bytes = 1024;
        RestClient::new(config).unwrap()
    };

    assert!(matches!(
        fresh().get("/odd/huge-length", &[]).await,
        Err(Error::ResponseTooLarge(1024))
    ));
    assert!(matches!(
        fresh().get("/odd/huge-chunked", &[]).await,
        Err(Error::ResponseTooLarge(1024))
    ));
    for path in [
        "/odd/redirect",
        "/odd/gzip",
        "/odd/bad-json",
        "/odd/truncated",
        "/odd/huge-head",
    ] {
        let result = fresh().get(path, &[]).await;
        assert!(
            matches!(result, Err(Error::Protocol(_))),
            "{path}: {result:?}"
        );
    }
}

#[tokio::test]
async fn slow_routers_time_out_and_are_given_a_rest() {
    let mock = plain_mock().await;
    let mut config = plain_config(&mock.addr());
    config.request_timeout = Duration::from_millis(300);
    let client = RestClient::new(config).unwrap();
    assert!(matches!(
        client.get("/odd/slow", &[]).await,
        Err(Error::Timeout(_))
    ));
    assert!(matches!(
        client.get("/system/resource", &[]).await,
        Err(Error::Backoff(_))
    ));
}

#[tokio::test]
async fn concurrency_per_router_is_bounded() {
    let mock = plain_mock().await;
    let mut config = plain_config(&mock.addr());
    config.max_concurrent = 2;
    let client = Arc::new(RestClient::new(config).unwrap());
    let tasks: Vec<_> = (0..6)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.get("/odd/delay", &[]).await })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap(), json!({"ok": "true"}));
    }
    let peak = mock.stats.max_in_flight.load(Ordering::SeqCst);
    assert!((1..=2).contains(&peak), "peak {peak}");
    assert_eq!(mock.stats.requests.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn certificates_are_validated_before_any_password_is_sent() {
    let mock = tls_mock().await;

    // Own CA: accepted; the name is checked.
    let client = tls_client(&mock, TlsTrust::custom_ca_pem(CA).unwrap());
    assert!(client.get("/system/resource", &[]).await.is_ok());
    assert_eq!(mock.stats.tls_handshakes.load(Ordering::SeqCst), 1);
    assert_eq!(mock.stats.authenticated.load(Ordering::SeqCst), 1);

    let refused = |label: &'static str, result: Result<Value, Error>| {
        assert!(matches!(result, Err(Error::Tls(_))), "{label}: {result:?}");
    };
    let mut wrong_name = RestConfig::new(
        mock.addr(),
        USER,
        Password::new(PASSWORD),
        TlsTrust::custom_ca_pem(CA).unwrap(),
    );
    wrong_name.server_name = Some("router.other.example".into());
    let wrong_name = RestClient::new(wrong_name).unwrap();
    refused("wrong name", wrong_name.get("/system/resource", &[]).await);

    // A different CA, and public roots, do not vouch for this router.
    let other = tls_client(&mock, TlsTrust::custom_ca_pem(OTHER_CA).unwrap());
    refused("other CA", other.get("/system/resource", &[]).await);
    let public = tls_client(&mock, TlsTrust::PublicRoots);
    refused("public roots", public.get("/system/resource", &[]).await);

    // Pinning: the right fingerprint works, any other is refused.
    let pinned = tls_client(
        &mock,
        TlsTrust::pinned_sha256(ROUTER_FINGERPRINT.trim()).unwrap(),
    );
    assert!(pinned.get("/system/resource", &[]).await.is_ok());
    let wrong_pin = tls_client(&mock, TlsTrust::pinned_sha256(&"ab".repeat(32)).unwrap());
    refused("wrong pin", wrong_pin.get("/system/resource", &[]).await);

    // Only the two good clients ever sent a request, let alone a password.
    assert_eq!(mock.stats.requests.load(Ordering::SeqCst), 2);
    assert_eq!(mock.stats.authenticated.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn protocol_mismatches_fail_without_sending_credentials() {
    // HTTPS client against a plain HTTP server.
    let plain_server = plain_mock().await;
    let https = tls_client(&plain_server, TlsTrust::custom_ca_pem(CA).unwrap());
    assert!(https.get("/system/resource", &[]).await.is_err());
    assert_eq!(plain_server.stats.authenticated.load(Ordering::SeqCst), 0);

    // Plain HTTP client against an HTTPS server.
    let tls_server = tls_mock().await;
    let http = plain(&tls_server);
    assert!(http.get("/system/resource", &[]).await.is_err());
    assert_eq!(tls_server.stats.authenticated.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn capabilities_are_discovered_over_rest() {
    let mock = tls_mock().await;
    let client = tls_client(&mock, TlsTrust::custom_ca_pem(CA).unwrap());
    let caps = discover(&client).await.unwrap();
    assert_eq!(caps.board_name, "hAP ax^2");
    assert_eq!(caps.model.as_deref(), Some("C52iG-5HaxD2HaxD"));
    assert_eq!(caps.version.to_string(), "7.16.2");
    assert_eq!(caps.channel.as_deref(), Some("stable"));
    assert_eq!(caps.wifi, WifiStack::Wifi);
    assert_eq!(caps.cpu_count, 4);
    assert_eq!(caps.interfaces.get("ether"), Some(&3));
    assert!(caps.has_rest_api());
    assert!(!caps.has_containers(), "disabled packages do not count");
    assert_eq!(mock.stats.requests.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn secrets_never_appear_in_debug_output() {
    let mock = plain_mock().await;
    let config = plain_config(&mock.addr());
    let client = RestClient::new(config.clone()).unwrap();
    let shown = format!("{config:?} {client:?}");
    assert!(!shown.contains(PASSWORD), "{shown}");
}

fn binary_router(address: &str) -> Router {
    Router::new(RouterConfig::insecure_plaintext(
        address,
        USER,
        Password::new(PASSWORD),
    ))
}

#[tokio::test]
async fn binary_is_preferred_when_it_works() {
    let binary = MockRouter::start(MockOptions::default()).await;
    let rest = plain_mock().await;
    let gateway = Gateway::new(binary_router(&binary.addr()), Some(plain(&rest)));
    let selected = gateway.select().await.unwrap();
    assert_eq!(selected.protocol, Protocol::Binary);
    assert_eq!(
        rest.stats.requests.load(Ordering::SeqCst),
        0,
        "REST is not touched while the binary API works"
    );
}

#[tokio::test]
async fn rest_takes_over_when_the_binary_api_is_unreachable() {
    let rest = plain_mock().await;
    let gateway = Gateway::new(binary_router(&closed_address().await), Some(plain(&rest)));
    let selected = gateway.select().await.unwrap();
    assert_eq!(selected.protocol, Protocol::Rest);
    assert_eq!(selected.capabilities.version.to_string(), "7.16.2");
    assert_eq!(rest.stats.requests.load(Ordering::SeqCst), 4);

    // Capabilities learned over REST are reused for a short while, so a
    // busy caller does not repeat the four discovery requests.
    let again = gateway.select().await.unwrap();
    assert_eq!(again.protocol, Protocol::Rest);
    assert_eq!(rest.stats.requests.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn no_fallback_without_rest_or_for_wrong_credentials() {
    // Binary unreachable and no REST configured: the binary error stands.
    let gateway = Gateway::new(binary_router(&closed_address().await), None);
    assert!(matches!(gateway.select().await, Err(Error::Io(_))));

    // Both unreachable: the primary protocol's error is reported.
    let gateway = Gateway::new(
        binary_router(&closed_address().await),
        Some(RestClient::new(plain_config(&closed_address().await)).unwrap()),
    );
    assert!(matches!(gateway.select().await, Err(Error::Io(_))));

    // Wrong binary credentials are a verdict, not an outage: REST is not
    // tried, so a bad password is not retried over another door.
    let binary = MockRouter::start(MockOptions::default()).await;
    let rest = plain_mock().await;
    let gateway = Gateway::new(
        Router::new(RouterConfig::insecure_plaintext(
            binary.addr(),
            USER,
            Password::new("wrong"),
        )),
        Some(plain(&rest)),
    );
    assert!(matches!(
        gateway.select().await,
        Err(Error::AuthenticationFailed)
    ));
    assert_eq!(rest.stats.requests.load(Ordering::SeqCst), 0);
}
