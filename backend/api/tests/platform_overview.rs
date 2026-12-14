//! Platform overview: counts move when an ISP is added, the chart has a
//! zero-filled month per bar, and ISP staff cannot open it.
#![allow(clippy::unwrap_used)]
mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn overview_counts_grow_and_stay_platform_only() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let before = app.get("/api/platform/overview", &platform).await;
    assert_eq!(before.status, StatusCode::OK, "{:?}", before.body);
    let (_, owner_email) = app.create_isp(&platform).await;
    let after = app.get("/api/platform/overview", &platform).await;
    assert_eq!(after.status, StatusCode::OK);
    // Other tests add ISPs at the same time, so only check it did not shrink by this one.
    let n = |v: &serde_json::Value, k: &str| v["tenants"][k].as_i64().unwrap();
    assert!(n(&after.body, "total") > n(&before.body, "total"));
    assert!(n(&after.body, "new_30_days") > n(&before.body, "new_30_days"));
    assert!(after.body["invitations"]["open"].as_i64().unwrap() >= 1);
    assert!(after.body["platform_staff"].as_i64().unwrap() >= 1);
    let months = after.body["signups"].as_array().unwrap();
    assert_eq!(months.len(), 6);
    assert!(months.last().unwrap()["count"].as_i64().unwrap() >= 1);
    let total = n(&after.body, "total");
    let parts = ["active", "paused", "closed", "pending_owner"]
        .iter()
        .map(|k| n(&after.body, k))
        .sum::<i64>();
    assert_eq!(total, parts, "every ISP has exactly one status");

    // An ISP owner is not platform staff.
    let owner = app.owner_session(&owner_email).await;
    let denied = app.get("/api/platform/overview", &owner).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{:?}", denied.body);
}
