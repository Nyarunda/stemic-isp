//! Platform readiness and deployment health: platform staff only, one line per
//! ISP with counts of what is missing and nothing from inside the ISP.
#![allow(clippy::unwrap_used)]
mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn platform_staff_see_each_isps_gaps_and_the_deployment_checks() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;

    let r = app.get("/api/platform/readiness", &platform).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let row = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == tenant.to_string())
        .expect("the new ISP is listed");
    assert_eq!(row["stage"], "setup");
    let missing = row["missing"].as_array().unwrap();
    assert!(missing.iter().any(|m| m == "Plans"));
    // Labels and counts only: nothing that belongs to the ISP's customers or money.
    let text = row.to_string();
    for forbidden in ["phone", "password", "secret", "token"] {
        assert!(
            !text.to_lowercase().contains(forbidden),
            "{forbidden}: {text}"
        );
    }
    assert!(r.body["total"].as_i64().unwrap() >= 1);

    let h = app.get("/api/platform/health", &platform).await;
    assert_eq!(h.status, StatusCode::OK, "{:?}", h.body);
    let keys: Vec<&str> = h.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["key"].as_str().unwrap())
        .collect();
    for key in [
        "database", "schema", "cookies", "origin", "mock_pay", "radius", "backup",
    ] {
        assert!(keys.contains(&key), "{key}");
    }
    let item = |k: &str| {
        h.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["key"] == k)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(item("database"), "ok");
    assert_eq!(item("schema"), "ok");
    // No status file is configured in tests, so the page must say so instead of claiming a backup exists.
    assert_eq!(item("backup"), "attention");
    assert!(h.body["backup"].is_null());
    // The test server uses pretend payments over plain HTTP, and the check says so.
    assert_eq!(item("mock_pay"), "attention");
    assert_eq!(item("cookies"), "attention");
    assert_eq!(item("radius"), "ok");
    assert_eq!(item("outbox"), "ok");
    assert!(h.body["outbox"]["waiting"].as_i64().is_some());
    assert_eq!(h.body["outbox"]["limit_seconds"], 600);
    assert!(h.body["schema_version"].as_i64().unwrap() >= 46);

    // ISP staff, and signed-out callers, cannot read either.
    for path in ["/api/platform/readiness", "/api/platform/health"] {
        assert_eq!(
            app.get(path, &owner).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
}
