//! Go-live checklist: reports what is set up, never allows more than test mode,
//! is limited to people who manage the ISP, and shows only this ISP.
#![allow(clippy::unwrap_used)]
mod common;
use axum::http::{Method, StatusCode};
use common::{unique, PASSWORD};
use serde_json::{json, Value};

fn status(body: &Value, key: &str) -> String {
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["key"] == key)
        .unwrap_or_else(|| panic!("missing {key}"))["status"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn the_checklist_follows_the_setup_and_never_unblocks_live_money_or_routers() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let other = app.owner_session(&other_email).await;

    let before = app.get("/api/readiness", &owner).await;
    assert_eq!(before.status, StatusCode::OK, "{:?}", before.body);
    assert_eq!(status(&before.body, "plans"), "attention");
    assert_eq!(status(&before.body, "routers"), "attention");
    assert_eq!(status(&before.body, "mpesa_sandbox"), "attention");
    assert_eq!(status(&before.body, "mpesa_live"), "blocked");
    assert_eq!(status(&before.body, "router_control"), "blocked");

    // A plan moves that line only, and only for this ISP.
    let on = app
        .call(
            Method::PUT,
            "/api/services",
            Some(&owner),
            Some(json!({"pppoe_enabled": true, "hotspot_enabled": true})),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
    let made = app
        .call(
            Method::POST,
            "/api/plans",
            Some(&owner),
            Some(
                json!({"kind": "hotspot", "terms": {"name": unique("Hour"), "price_minor": 10000,
                "duration_minutes": 60, "down_kbps": 5000, "up_kbps": 2000}}),
            ),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let after = app.get("/api/readiness", &owner).await;
    assert_eq!(status(&after.body, "plans"), "ready");
    assert!(after.body["attention"].as_i64().unwrap() < before.body["attention"].as_i64().unwrap());
    assert_eq!(status(&after.body, "mpesa_live"), "blocked");
    let theirs = app.get("/api/readiness", &other).await;
    assert_eq!(status(&theirs.body, "plans"), "attention");

    // Staff without manage rights, and signed-out callers, cannot read it.
    let email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &email, "viewer").await;
    let viewer = app.login(&email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/readiness", &viewer).await.status,
        StatusCode::FORBIDDEN
    );
    let anon = app.call(Method::GET, "/api/readiness", None, None).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}
