//! Remembered devices: off by default, a device that logged in with a pass code reconnects by device address while
//! the pass has time, never longer, never another device, never another ISP; the ISP can forget them all.
#![allow(clippy::unwrap_used, dead_code)]

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD, RADIUS_TOKEN};
use http_body_util::BodyExt;
use isp_api::db::{self, Scope};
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

async fn setup_isp(app: &TestApp) -> (Isp, String, Uuid, Uuid) {
    let isp = isp(app).await;
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "hotspot", "terms": {"name": unique("Day"), "price_minor": 10_000,
            "duration_minutes": 5, "down_kbps": 5000, "up_kbps": 2000}}),
    )
    .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let plan: Uuid = plan.body["id"].as_str().unwrap().parse().unwrap();
    let saved = call(
        app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "", "enabled": true}),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let slug =
        scoped_scalar::<String>(app, &isp, "SELECT slug FROM isp.tenants WHERE id = $1").await;
    let agent = call(
        app,
        Method::POST,
        "/api/agents",
        &isp.admin,
        json!({"name": unique("Kiosk"), "phone": "0700000000", "commission_bp": 1000}),
    )
    .await;
    assert_eq!(agent.status, StatusCode::CREATED, "{:?}", agent.body);
    let agent: Uuid = agent.body["id"].as_str().unwrap().parse().unwrap();
    let top = top_up(app, &isp, agent, 100_000, &unique("topup-key")).await;
    assert_eq!(top.status, StatusCode::OK, "{:?}", top.body);
    (isp, slug, plan, agent)
}

async fn scoped_scalar<T>(app: &TestApp, isp: &Isp, sql: &str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let value: T = sqlx::query_scalar(sql)
        .bind(isp.tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    value
}

async fn top_up(app: &TestApp, isp: &Isp, agent: Uuid, amount: i64, key: &str) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/float"),
        &isp.admin,
        json!({"amount_minor": amount, "method": "cash", "idempotency_key": key}),
    )
    .await
}

async fn batch(
    app: &TestApp,
    isp: &Isp,
    agent: Uuid,
    plan: Uuid,
    quantity: i64,
    key: &str,
) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/batches"),
        &isp.admin,
        json!({"plan_id": plan, "quantity": quantity, "expires_in_days": 30, "idempotency_key": key}),
    )
    .await
}

async fn redeem(app: &TestApp, slug: &str, code: &str, phone: &str) -> common::Reply {
    app.call(
        Method::POST,
        &format!("/api/public/portal/{slug}/vouchers/redeem"),
        None,
        Some(json!({"code": code, "phone": phone})),
    )
    .await
}

async fn ask(app: &TestApp, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/radius/authorize")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .router
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn login(nas: &str, code: &str, mac: &str) -> Value {
    json!({"username": code, "password": code, "calling_station_id": mac,
        "nas_identifier": nas})
}

async fn redeemed_code(app: &TestApp, isp: &Isp, slug: &str, plan: Uuid, agent: Uuid) -> String {
    let made = batch(app, isp, agent, plan, 1, &unique("radius-batch")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let code = made.body["codes"][0].as_str().unwrap().to_string();
    let r = redeem(app, slug, &code, "0711222333").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    code
}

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

async fn put_remember(app: &TestApp, cookie: &str, body: Value) -> common::Reply {
    app.call(
        Method::PUT,
        "/api/hotspot-remember",
        Some(cookie),
        Some(body),
    )
    .await
}

fn by_address(nas: &str, mac: &str) -> Value {
    json!({"username": mac, "password": mac, "calling_station_id": mac, "nas_identifier": nas})
}

async fn remembered_rows(app: &TestApp, tenant: Uuid) -> i64 {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.hotspot_remembered_devices")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

#[tokio::test]
async fn a_device_is_remembered_only_when_the_isp_says_so_and_only_for_its_own_pass_time() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let mac = "AA:BB:CC:00:11:22";

    // Defaults: off, 30 days, nobody remembered.
    let start = app.get("/api/hotspot-remember", &isp.owner).await;
    assert_eq!(
        start.body,
        json!({"enabled": false, "days": 30, "remembered": 0})
    );

    // Off: logging in with a code remembers nothing and a device-address login is refused.
    let code = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(remembered_rows(&app, isp.tenant).await, 0);
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), by_address(&nas, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // On: a fresh pass login remembers the device (default 30 days).
    let saved = put_remember(&app, &isp.owner, json!({"enabled": true, "days": 30})).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let code2 = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let mac2 = "AA:BB:CC:00:11:33";
    let (s, first) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code2, mac2)).await;
    assert_eq!(s, StatusCode::OK, "{first:?}");
    assert_eq!(remembered_rows(&app, isp.tenant).await, 1);

    // It reconnects by address with only the time left and the plan speed, in any spelling of the address.
    let (s, back) = ask(&app, Some(RADIUS_TOKEN), by_address(&nas, mac2)).await;
    assert_eq!(s, StatusCode::OK, "{back:?}");
    let left = back["reply:Session-Timeout"]["value"][0].as_i64().unwrap();
    assert!(left <= first["reply:Session-Timeout"]["value"][0].as_i64().unwrap());
    assert_eq!(
        back["reply:Mikrotik-Rate-Limit"],
        first["reply:Mikrotik-Rate-Limit"]
    );
    let (s, _) = ask(
        &app,
        Some(RADIUS_TOKEN),
        by_address(&nas, "aa-bb-cc-00-11-33"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // A device that was never remembered, or claiming another device's address, is refused alike.
    let (s, _) = ask(
        &app,
        Some(RADIUS_TOKEN),
        by_address(&nas, "DE:AD:BE:EF:00:01"),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let spoof = json!({"username": mac2, "password": mac2, "calling_station_id": "DE:AD:BE:EF:00:02", "nas_identifier": nas});
    assert_eq!(
        ask(&app, Some(RADIUS_TOKEN), spoof).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Wrong token: refused. Another ISP's router: refused.
    assert_eq!(
        ask(&app, None, by_address(&nas, mac2)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (other, _, _, _) = setup_isp(&app).await;
    let other_nas = nas_for(&app, &other.owner, other.tenant).await;
    assert_eq!(
        ask(&app, Some(RADIUS_TOKEN), by_address(&other_nas, mac2))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // Turning it off stops reconnects at once; forgetting clears the list and is audited by count only.
    assert_eq!(
        put_remember(&app, &isp.owner, json!({"enabled": false, "days": 30}))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        ask(&app, Some(RADIUS_TOKEN), by_address(&nas, mac2))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let gone = app
        .post(
            "/api/hotspot-remember/forget-all",
            Some(&isp.owner),
            json!({}),
        )
        .await;
    assert_eq!(gone.status, StatusCode::OK, "{:?}", gone.body);
    assert_eq!(gone.body["remembered"], 0);
    assert_eq!(remembered_rows(&app, isp.tenant).await, 0);
    let audit: Vec<(String, Value)> = {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                tenant_id: Some(isp.tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let rows = sqlx::query_as(
            "SELECT action, coalesce(details, '{}'::jsonb) FROM isp.audit_log \
              WHERE tenant_id = $1 AND action LIKE 'hotspot.remember.%' ORDER BY occurred_at, id",
        )
        .bind(isp.tenant)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows
    };
    assert!(audit
        .iter()
        .any(|r| r.0 == "hotspot.remember.forget_all" && r.1["forgotten"] == 1));
    let shown = format!("{audit:?}").to_lowercase();
    assert!(!shown.contains("aa:bb") && !shown.contains("aa-bb"));
}

#[tokio::test]
async fn settings_are_checked_and_owner_only() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _, _, _) = setup_isp(&app).await;
    for days in [0, 91, -1] {
        let r = put_remember(&app, &isp.owner, json!({"enabled": true, "days": days})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{days}");
    }
    let junk = put_remember(
        &app,
        &isp.owner,
        json!({"enabled": true, "days": 30, "x": 1}),
    )
    .await;
    assert!(junk.status.is_client_error());
    assert_eq!(
        put_remember(&app, &isp.support, json!({"enabled": true, "days": 30}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/hotspot-remember", &isp.support).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post(
            "/api/hotspot-remember/forget-all",
            Some(&isp.support),
            json!({})
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let ok = put_remember(&app, &isp.owner, json!({"enabled": true, "days": 7})).await;
    assert_eq!(
        ok.body,
        json!({"enabled": true, "days": 7, "remembered": 0})
    );
}
