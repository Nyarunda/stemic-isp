//! The management-access script: text only, two steps, the second only after a key is registered.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{setup, unique};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn gives_step_one_and_holds_step_two_until_a_key_is_registered() {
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
                "connection": {"management_ip": "10.9.3.1", "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32), "username": "lab-reader", "password": "test-only password"}
            }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap();
    let url = format!("/api/routers/{id}/management-script");

    let one = app
        .post(&url, Some(&owner), json!({"stage": "prepare"}))
        .await;
    assert_eq!(one.status, StatusCode::OK, "{:?}", one.body);
    let text = one.body["text"].as_str().unwrap();
    assert!(text.contains("/interface wireguard add name=stemic-wg"));
    assert!(!text.contains("test-only password") && !text.to_lowercase().contains("private-key"));
    assert_eq!(one.body["preview_only"], true);

    let two = app
        .post(&url, Some(&owner), json!({"stage": "connect"}))
        .await;
    assert_eq!(two.status, StatusCode::CONFLICT, "{:?}", two.body);

    let bad = app.post(&url, Some(&owner), json!({"stage": "wipe"})).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let missing = app
        .post(
            &format!("/api/routers/{}/management-script", Uuid::new_v4()),
            Some(&owner),
            json!({"stage": "prepare"}),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let anon = app.post(&url, None, json!({"stage": "prepare"})).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}
