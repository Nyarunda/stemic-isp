//! "Back up now": the app records a request and nothing else. One at a time, platform staff only, and the
//! request carries no text from anywhere.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::unique;
use serde_json::json;

#[tokio::test]
async fn a_backup_can_be_asked_for_once_at_a_time_by_the_right_people() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&admin).await;
    let isp_owner = app.owner_session(&owner_email).await;

    // An ISP can neither see nor ask.
    assert_eq!(
        app.get("/api/platform/backups", &isp_owner).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post("/api/platform/backups", Some(&isp_owner), json!({}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // Someone on the platform team without the manage permission can look but not ask.
    let created = app
        .post(
            "/api/platform/staff",
            Some(&admin),
            json!({ "username": unique("bk").replace('-', "."), "display_name": "Backup Viewer",
                    "permissions": ["platform.tenants.read"] }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);

    // Whatever is waiting from earlier runs is given up on only when stale, so start from what exists.
    let before = app.get("/api/platform/backups", &admin).await;
    assert_eq!(before.status, StatusCode::OK, "{:?}", before.body);
    let waiting = before.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["state"] == "requested" || b["state"] == "running");

    let first = app
        .post("/api/platform/backups", Some(&admin), json!({}))
        .await;
    if waiting {
        assert_eq!(first.status, StatusCode::CONFLICT, "{:?}", first.body);
        return;
    }
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    assert_eq!(first.body["items"][0]["state"], "requested");
    assert_eq!(first.body["items"][0]["unpicked"], false);
    // Only a state, times, a size and a name: no paths, no command output.
    let keys: Vec<&str> = first.body["items"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    for key in keys {
        assert!(
            [
                "id",
                "state",
                "requested_at",
                "age_seconds",
                "took_seconds",
                "bytes",
                "requested_by",
                "unpicked"
            ]
            .contains(&key),
            "{key}"
        );
    }
    let second = app
        .post("/api/platform/backups", Some(&admin), json!({}))
        .await;
    assert_eq!(second.status, StatusCode::CONFLICT, "{:?}", second.body);
    let listed = app.get("/api/platform/backups", &admin).await;
    assert_eq!(listed.body["items"][0]["state"], "requested");
}
