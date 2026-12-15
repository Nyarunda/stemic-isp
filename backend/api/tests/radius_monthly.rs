//! Monthly customers through RADIUS (roadmap 21): staff issue a secret, access
//! follows the paid periods, the data cap slows rather than cuts, counters only
//! go up, and suspending a customer stops the next login. No router is involved.
#![allow(clippy::unwrap_used, dead_code)]

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD, RADIUS_TOKEN};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

struct Isp {
    tenant: Uuid,
    owner: String,
    admin: String,
    support: String,
    viewer: String,
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let mut cookies = Vec::new();
    for role in ["admin", "support", "viewer"] {
        let email = format!("{}@isp.test", unique(role));
        app.invite_member(&owner, &email, role).await;
        cookies.push(app.login(&email, PASSWORD).await.cookie().unwrap());
    }
    let mut cookies = cookies.into_iter();
    Isp {
        tenant,
        owner,
        admin: cookies.next().unwrap(),
        support: cookies.next().unwrap(),
        viewer: cookies.next().unwrap(),
    }
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    cookie: &str,
    body: Value,
) -> common::Reply {
    app.call(method, path, Some(cookie), Some(body)).await
}

fn phone() -> String {
    format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999)
}

async fn customer(app: &TestApp, isp: &Isp) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        "/api/customers",
        &isp.admin,
        json!({"name": "Wanjiku", "phone": phone(), "email": null, "site": "Ruaka", "notes": ""}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn plan(app: &TestApp, isp: &Isp, price: i64) -> Uuid {
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": false}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let reply = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "pppoe", "terms": {"name": unique("Home"), "price_minor": price,
            "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3,
            "data_cap_mb": 10, "fup_down_kbps": 1000, "fup_up_kbps": 500}}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn subscribe(app: &TestApp, isp: &Isp, customer: Uuid, plan: Uuid) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/subscription"),
        &isp.admin,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

fn payment(amount: i64, key: &str) -> Value {
    json!({"amount_minor": amount, "method": "cash", "idempotency_key": key})
}

async fn pay(app: &TestApp, isp: &Isp, customer: Uuid, amount: i64) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        &isp.admin,
        payment(amount, &unique("k")),
    )
    .await
}

async fn issue(app: &TestApp, isp: &Isp, subscription: Uuid) -> Value {
    let reply = call(
        app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/invoices"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body
}

async fn post_radius(app: &TestApp, path: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {RADIUS_TOKEN}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn login(nas: &str, account: &str, secret: &str, mac: &str) -> Value {
    json!({"username": account, "password": secret, "calling_station_id": mac,
        "nas_identifier": nas})
}

fn counters(nas: &str, account: &str, session: &str, status: &str, bytes: i64) -> Value {
    json!({"status": status, "session_id": session, "username": account,
        "nas_identifier": nas,
        "input_octets": bytes / 2, "output_octets": bytes - bytes / 2, "session_seconds": 60})
}

#[tokio::test]
async fn monthly_access_follows_payment_cap_and_suspension_without_any_router() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let account = app
        .get(&format!("/api/customers/{customer}"), &isp.admin)
        .await
        .body["account_number"]
        .as_str()
        .unwrap()
        .to_string();

    // Only staff who manage customers can issue a secret.
    let denied = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/access-secret"),
        &isp.viewer,
        json!({}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let issued = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/access-secret"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(issued.status, StatusCode::OK, "{:?}", issued.body);
    assert_eq!(issued.body["username"], account);
    let secret = issued.body["password"].as_str().unwrap().to_string();
    let mac = "AA:BB:CC:10:20:30";

    // Nothing paid yet: refused.
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Pay one month.
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    let paid = pay(&app, &isp, customer, 150_000).await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);

    let (s, body) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    assert_eq!(body["reply:Mikrotik-Rate-Limit"]["value"][0], "2000k/5000k");
    assert!(body["reply:Session-Timeout"]["value"][0].as_i64().unwrap() <= 3600);

    // The wrong secret and a wrong account are refused alike.
    let (s, b1) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, "ABCDEFGHJKMN", mac),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, b2) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, "1234567", &secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(b1, b2);

    // Usage reported by the router: past the 10 MB cap the speed drops, not the service.
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/account",
        counters(&nas, &account, "sess-1", "Start", 1_000_000),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, body) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &secret, mac),
    )
    .await;
    assert_eq!(body["reply:Mikrotik-Rate-Limit"]["value"][0], "2000k/5000k");
    post_radius(
        &app,
        "/api/internal/radius/account",
        counters(&nas, &account, "sess-1", "Interim-Update", 12_000_000),
    )
    .await;
    let (s, body) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    assert_eq!(body["reply:Mikrotik-Rate-Limit"]["value"][0], "500k/1000k");
    // A lower or late counter never gives usage back.
    post_radius(
        &app,
        "/api/internal/radius/account",
        counters(&nas, &account, "sess-1", "Interim-Update", 2_000_000),
    )
    .await;
    let (_, body) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &secret, mac),
    )
    .await;
    assert_eq!(body["reply:Mikrotik-Rate-Limit"]["value"][0], "500k/1000k");
    // Junk accounting is answered, ignored, and cannot be used to make one customer's usage another's.
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/account",
        json!({"status": "Start", "session_id": "bad id!", "username": account,
            "nas_identifier": nas, "input_octets": -5}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // A fresh secret replaces the old one.
    let again = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/access-secret"),
        &isp.admin,
        json!({}),
    )
    .await;
    let new_secret = again.body["password"].as_str().unwrap().to_string();
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &new_secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Suspending the customer stops the next login; reactivating restores it.
    let suspended = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/suspend"),
        &isp.admin,
        json!({"revision": 1}),
    )
    .await;
    assert!(suspended.status.is_success(), "{:?}", suspended.body);
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&nas, &account, &new_secret, mac),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Another ISP's router cannot use this customer's secret.
    let other = self::isp(&app).await;
    let other_nas = nas_for(&app, &other.owner, other.tenant).await;
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/authorize",
        login(&other_nas, &account, &new_secret, "AA:BB:CC:10:20:31"),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

/// The router identifier a real router would send, for a router this ISP added.
async fn nas_for(app: &TestApp, cookie: &str, tenant: Uuid) -> String {
    let octet = 1 + (Uuid::new_v4().as_u128() % 250) as u8;
    let reply = app
        .post(
            "/api/routers",
            Some(cookie),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {
                    "management_ip": format!("10.9.0.{octet}"), "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32),
                    "username": "lab-reader", "password": "test-only password"
                }
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    format!("stemic-{tenant}-{}", reply.body["id"].as_str().unwrap())
}

#[tokio::test]
async fn disconnect_requests_reach_only_the_saved_router_signed_and_are_audited() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let router_id = &nas[nas.len() - 36..];
    let customer = customer(&app, &isp).await;
    let account = app
        .get(&format!("/api/customers/{customer}"), &isp.admin)
        .await
        .body["account_number"]
        .as_str()
        .unwrap()
        .to_string();
    // An open session the router reported.
    let (s, _) = post_radius(
        &app,
        "/api/internal/radius/account",
        counters(&nas, &account, "sess-d1", "Start", 10),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // A stand-in router: answers only a request that is signed with the shared secret.
    let secret = "a-long-shared-secret-for-the-test";
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let router = tokio::spawn(async move {
        let mut buf = [0_u8; 4096];
        let (n, from) = socket.recv_from(&mut buf).await.unwrap();
        let packet = buf[..n].to_vec();
        let signed = isp_api::radius_coa::authentic(&packet, secret.as_bytes());
        let code = if signed { 41 } else { 42 };
        let reply = isp_api::radius_coa::make_reply(&packet, code, secret.as_bytes());
        socket.send_to(&reply, from).await.unwrap();
        (signed, packet)
    });

    let path = format!("/api/customers/{customer}/disconnect");
    // Before a target is saved the request is queued but nothing can be sent.
    let r = call(&app, Method::POST, &path, &isp.admin, json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["queued"], 1);
    drain(&app, isp.tenant).await;
    let state: String = scoped_state(&app, isp.tenant).await;
    assert_eq!(state, "no_target");

    // Only staff who manage routers can save a target; a short secret and a bad address are refused.
    let target = format!("/api/routers/{router_id}/disconnect-target");
    let body = json!({"host": "127.0.0.1", "port": port, "secret": secret});
    let denied = call(&app, Method::PUT, &target, &isp.viewer, body.clone()).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    for bad in [
        json!({"host": "127.0.0.1", "secret": "short"}),
        json!({"host": "0.0.0.0", "secret": secret}),
        json!({"host": "router.example", "secret": secret}),
    ] {
        let r = call(&app, Method::PUT, &target, &isp.owner, bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    let saved = call(&app, Method::PUT, &target, &isp.owner, body).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert!(!saved.body.to_string().contains(secret));

    let r = call(&app, Method::POST, &path, &isp.admin, json!({})).await;
    assert_eq!(r.body["queued"], 1);
    drain(&app, isp.tenant).await;
    let (signed, packet) = router.await.unwrap();
    assert!(signed);
    assert!(packet.windows(7).any(|w| w == account.as_bytes()));
    assert_eq!(scoped_state(&app, isp.tenant).await, "acked");
}

async fn scoped_state(app: &TestApp, tenant: Uuid) -> String {
    let mut tx = isp_api::db::begin_scoped(
        &app.app_pool,
        &isp_api::db::Scope {
            tenant_id: Some(tenant),
            system_worker: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let state = sqlx::query_scalar(
        "SELECT state FROM isp.radius_disconnects WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    state
}

/// Other tests leave requests waiting too, and a pass handles a bounded number: run until ours is done.
async fn drain(app: &TestApp, tenant: Uuid) {
    for _ in 0..10 {
        isp_api::radius_disconnect::run_pass(&app.state)
            .await
            .unwrap();
        if scoped_state(app, tenant).await != "pending" {
            return;
        }
    }
}
