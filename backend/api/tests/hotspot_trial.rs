//! Free hotspot trials: off by default, one trial per device ever, a daily limit on new trials, settings for the
//! owner only, and nothing identifying a device in the audit trail.
#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD, RADIUS_TOKEN};
use http_body_util::BodyExt;
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

async fn ask(app: &TestApp, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/radius/authorize")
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

fn trial(nas: &str, mac: &str) -> Value {
    json!({"username": "trial", "password": "trial", "calling_station_id": mac, "nas_identifier": nas})
}

async fn isp(app: &TestApp) -> (Uuid, String, String) {
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let octet = 1 + (Uuid::new_v4().as_u128() % 250) as u8;
    let router = app
        .post(
            "/api/routers",
            Some(&owner),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {
                    "management_ip": format!("10.9.1.{octet}"), "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32),
                    "username": "lab-reader", "password": "test-only password"
                }
            }),
        )
        .await;
    assert_eq!(router.status, StatusCode::CREATED, "{:?}", router.body);
    let nas = format!("stemic-{tenant}-{}", router.body["id"].as_str().unwrap());
    (tenant, owner, nas)
}

async fn put(app: &TestApp, cookie: &str, body: Value) -> common::Reply {
    app.call(Method::PUT, "/api/hotspot-trial", Some(cookie), Some(body))
        .await
}

fn settings(enabled: bool, cap: i64) -> Value {
    json!({"enabled": enabled, "minutes": 5, "up_kbps": 256, "down_kbps": 512, "daily_cap": cap})
}

#[tokio::test]
async fn trials_are_off_until_the_owner_turns_them_on_then_once_per_device_with_a_daily_limit() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (tenant, owner, nas) = isp(&app).await;
    let (a, b, c) = (
        "AA:BB:CC:00:00:01",
        "AA:BB:CC:00:00:02",
        "AA:BB:CC:00:00:03",
    );

    let start = app.get("/api/hotspot-trial", &owner).await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    assert_eq!(start.body["enabled"], false);
    assert_eq!(
        ask(&app, trial(&nas, a)).await.0,
        StatusCode::UNAUTHORIZED,
        "off by default"
    );

    let saved = put(&app, &owner, settings(true, 2)).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);

    // First trial: five minutes minus the margin, at the trial speed.
    let (s, body) = ask(&app, trial(&nas, a)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    assert_eq!(body["reply:Session-Timeout"]["value"][0], 270);
    assert_eq!(body["reply:Mikrotik-Rate-Limit"]["value"][0], "256k/512k");

    // The same device again (any spelling of the address): only what is left, still one trial.
    let (s, body) = ask(&app, trial(&nas, "aa-bb-cc-00-00-01")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body["reply:Session-Timeout"]["value"][0].as_i64().unwrap() <= 270);
    assert_eq!(trials(&app, tenant).await, 1);

    // A second device is fine; a third is over the daily limit. The first keeps its trial.
    assert_eq!(ask(&app, trial(&nas, b)).await.0, StatusCode::OK);
    assert_eq!(ask(&app, trial(&nas, c)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(ask(&app, trial(&nas, a)).await.0, StatusCode::OK);
    assert_eq!(trials(&app, tenant).await, 2);

    // Wrong password is not a trial; the answer is the same refusal.
    let (s, _) = ask(
        &app,
        json!({"username": "trial", "password": "other", "calling_station_id": c, "nas_identifier": nas}),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Turned off, nobody gets a new trial and a running one is not extended.
    assert_eq!(
        put(&app, &owner, settings(false, 2)).await.status,
        StatusCode::OK
    );
    assert_eq!(ask(&app, trial(&nas, a)).await.0, StatusCode::UNAUTHORIZED);

    // The audit never holds a device or address.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, coalesce(details, '{}'::jsonb) FROM isp.audit_log \
          WHERE tenant_id = $1 AND action LIKE 'hotspot.trial.%'",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.0 == "hotspot.trial.started")
            .count(),
        2
    );
    let shown = format!("{rows:?}").to_lowercase();
    assert!(!shown.contains("aa:bb") && !shown.contains("aa-bb") && !shown.contains("trial\""));
}

async fn trials(app: &TestApp, tenant: Uuid) -> i64 {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.hotspot_trials")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

#[tokio::test]
async fn settings_are_checked_owner_only_and_one_isp_never_affects_another() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (_, owner, nas) = isp(&app).await;
    let (_, other_owner, other_nas) = isp(&app).await;
    for bad in [
        json!({"enabled": true, "minutes": 1, "up_kbps": 256, "down_kbps": 512, "daily_cap": 5}),
        json!({"enabled": true, "minutes": 31, "up_kbps": 256, "down_kbps": 512, "daily_cap": 5}),
        json!({"enabled": true, "minutes": 5, "up_kbps": 63, "down_kbps": 512, "daily_cap": 5}),
        json!({"enabled": true, "minutes": 5, "up_kbps": 256, "down_kbps": 10001, "daily_cap": 5}),
        json!({"enabled": true, "minutes": 5, "up_kbps": 256, "down_kbps": 512, "daily_cap": 5001}),
        json!({"enabled": true, "minutes": 5, "up_kbps": 256, "down_kbps": 512, "daily_cap": -1}),
    ] {
        assert_eq!(put(&app, &owner, bad).await.status, StatusCode::BAD_REQUEST);
    }
    let junk = put(&app, &owner, json!({"enabled": true, "minutes": 5, "up_kbps": 256, "down_kbps": 512, "daily_cap": 5, "x": 1})).await;
    assert!(junk.status.is_client_error());

    let support_email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support_email, "support").await;
    let support = app.login(&support_email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        put(&app, &support, settings(true, 5)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/hotspot-trial", &support).await.status,
        StatusCode::FORBIDDEN
    );

    // One ISP turning trials on changes nothing for another.
    assert_eq!(
        put(&app, &owner, settings(true, 5)).await.status,
        StatusCode::OK
    );
    let mac = "AA:BB:CC:01:01:01";
    assert_eq!(ask(&app, trial(&nas, mac)).await.0, StatusCode::OK);
    assert_eq!(
        ask(&app, trial(&other_nas, mac)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get("/api/hotspot-trial", &other_owner).await.body["enabled"],
        false
    );
}
