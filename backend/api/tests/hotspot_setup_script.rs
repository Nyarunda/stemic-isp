//! The new-hotspot setup script: text only, no secret, and checked input.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{setup, unique};
use serde_json::json;
use uuid::Uuid;

fn body(pool: &str) -> serde_json::Value {
    json!({"interface": "bridge-hs", "server": "hs1", "profile": "hs-profile", "pool": pool,
        "network": "10.5.50.0/24", "gateway": "10.5.50.1",
        "pool_first": "10.5.50.10", "pool_last": "10.5.50.250"})
}

#[tokio::test]
async fn gives_readable_text_without_a_secret_and_refuses_bad_input() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let made = app
        .post(
            "/api/routers",
            Some(&owner),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {"management_ip": "10.9.2.1", "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32), "username": "lab-reader", "password": "test-only password"}
            }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap();
    let url = format!("/api/routers/{id}/hotspot-setup-script");

    let ok = app.post(&url, Some(&owner), body("hs-pool")).await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    let text = ok.body["text"].as_str().unwrap();
    assert!(text.contains("/ip pool add name=hs-pool"));
    assert!(!text.contains("test-only password") && !text.to_lowercase().contains("secret="));

    let bad = app
        .post(&url, Some(&owner), body("x\n/system reset-configuration"))
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let missing = app
        .post(
            &format!("/api/routers/{}/hotspot-setup-script", Uuid::new_v4()),
            Some(&owner),
            body("hs-pool"),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    let anon = app.post(&url, None, body("hs-pool")).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn maintenance_scripts_are_text_and_check_their_input() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let made = app
        .post(
            "/api/routers",
            Some(&owner),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {"management_ip": "10.9.2.1", "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32), "username": "lab-reader", "password": "test-only password"}
            }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap();
    let url = format!("/api/routers/{id}/maintenance-script");

    let backup = app
        .post(&url, Some(&owner), json!({"kind": "backup"}))
        .await;
    assert_eq!(backup.status, StatusCode::OK, "{:?}", backup.body);
    assert!(backup.body["text"]
        .as_str()
        .unwrap()
        .contains("/system backup save"));
    assert_eq!(backup.body["preview_only"], true);

    let hard = app
        .post(
            &url,
            Some(&owner),
            json!({"kind": "harden_services", "allowed_from": "100.96.0.0/16"}),
        )
        .await;
    assert_eq!(hard.status, StatusCode::OK, "{:?}", hard.body);
    assert!(hard.body["text"]
        .as_str()
        .unwrap()
        .contains("address=100.96.0.0/16"));

    for bad in [
        json!({"kind": "harden_services"}),
        json!({"kind": "harden_services", "allowed_from": "8.8.8.0/24"}),
        json!({"kind": "wipe"}),
    ] {
        let reply = app.post(&url, Some(&owner), bad).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    }
    let missing = app
        .post(
            &format!("/api/routers/{}/maintenance-script", Uuid::new_v4()),
            Some(&owner),
            json!({"kind": "reboot"}),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let anon = app.post(&url, None, json!({"kind": "reboot"})).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}
