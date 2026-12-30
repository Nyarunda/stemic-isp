//! Copying plan offers from one router to another: add-only, never contacts a router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{setup, unique, TestApp, PASSWORD};
use serde_json::json;
use uuid::Uuid;

async fn plan(app: &TestApp, cookie: &str, name: &str) -> Uuid {
    let reply = app
        .post(
            "/api/plans",
            Some(cookie),
            json!({"kind": "pppoe", "terms": {"name": name, "price_minor": 100_000,
                "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn router(app: &TestApp, cookie: &str, octet: u8) -> Uuid {
    let reply = app
        .post(
            "/api/routers",
            Some(cookie),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {"management_ip": format!("10.9.1.{octet}"), "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32), "username": "lab-reader", "password": "test-only password"}
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn assign(app: &TestApp, cookie: &str, plan: Uuid, routers: &[Uuid]) {
    let r = app
        .call(
            Method::PUT,
            &format!("/api/plans/{plan}/routers"),
            Some(cookie),
            Some(json!({"router_ids": routers})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test]
async fn copy_adds_only_missing_live_offers_and_changes_nothing_on_a_dry_run() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let other = app.owner_session(&other_email).await;
    app.call(
        Method::PUT,
        "/api/services",
        Some(&owner),
        Some(json!({"pppoe_enabled": true, "hotspot_enabled": false})),
    )
    .await;
    let (a, b, c) = (
        router(&app, &owner, 21).await,
        router(&app, &owner, 22).await,
        router(&app, &owner, 23).await,
    );
    let p1 = plan(&app, &owner, &unique("One")).await;
    let p2 = plan(&app, &owner, &unique("Two")).await;
    let p3 = plan(&app, &owner, &unique("Three")).await;
    assign(&app, &owner, p1, &[a, b]).await;
    assign(&app, &owner, p2, &[a]).await;
    assign(&app, &owner, p3, &[a]).await;
    // p3 is retired: it must not be copied.
    let view = app.get("/api/plans", &owner).await;
    let revision = view
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == p3.to_string())
        .unwrap()["revision"]
        .as_i64()
        .unwrap();
    let retired = app
        .post(
            &format!("/api/plans/{p3}/retire"),
            Some(&owner),
            json!({"revision": revision}),
        )
        .await;
    assert!(retired.status.is_success(), "{:?}", retired.body);

    let path = format!("/api/routers/{b}/copy-plans");
    let dry = app
        .post(
            &path,
            Some(&owner),
            json!({"from_router_id": a, "dry_run": true}),
        )
        .await;
    assert_eq!(dry.status, StatusCode::OK, "{:?}", dry.body);
    assert_eq!(dry.body["added"].as_array().unwrap().len(), 1);
    assert_eq!(dry.body["added"][0]["id"], p2.to_string());
    assert_eq!(dry.body["already"], 1);
    let still = app.get(&format!("/api/plans/{p2}/routers"), &owner).await;
    assert_eq!(
        still.body.as_array().unwrap().len(),
        1,
        "dry run changed something"
    );

    let done = app
        .post(&path, Some(&owner), json!({"from_router_id": a}))
        .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["added"].as_array().unwrap().len(), 1);
    let linked = app.get(&format!("/api/plans/{p2}/routers"), &owner).await;
    assert_eq!(linked.body.as_array().unwrap().len(), 2);
    // Nothing was removed from the source or the target; running again adds nothing.
    let again = app
        .post(&path, Some(&owner), json!({"from_router_id": a}))
        .await;
    assert_eq!(again.body["added"].as_array().unwrap().len(), 0);
    assert_eq!(again.body["already"], 2);
    let p1_links = app.get(&format!("/api/plans/{p1}/routers"), &owner).await;
    assert_eq!(p1_links.body.as_array().unwrap().len(), 2);

    // Bad requests: same router, unknown router, another ISP's router, unknown fields.
    let same = app
        .post(&path, Some(&owner), json!({"from_router_id": b}))
        .await;
    assert_eq!(same.status, StatusCode::BAD_REQUEST);
    let unknown = app
        .post(
            &path,
            Some(&owner),
            json!({"from_router_id": Uuid::new_v4()}),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let foreign = app
        .post(&path, Some(&other), json!({"from_router_id": a}))
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    let junk = app
        .post(&path, Some(&owner), json!({"from_router_id": a, "x": 1}))
        .await;
    assert!(junk.status.is_client_error());

    // A viewer cannot copy; a retired router cannot be a source or a target.
    let email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &email, "viewer").await;
    let viewer = app.login(&email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.post(&path, Some(&viewer), json!({"from_router_id": a}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let rev = app.get(&format!("/api/routers/{c}"), &owner).await.body["revision"]
        .as_i64()
        .unwrap();
    let gone = app
        .post(
            &format!("/api/routers/{c}/retire"),
            Some(&owner),
            json!({"revision": rev}),
        )
        .await;
    assert!(gone.status.is_success(), "{:?}", gone.body);
    let to_retired = app
        .post(
            &format!("/api/routers/{c}/copy-plans"),
            Some(&owner),
            json!({"from_router_id": a}),
        )
        .await;
    assert_eq!(to_retired.status, StatusCode::CONFLICT);
    let from_retired = app
        .post(&path, Some(&owner), json!({"from_router_id": c}))
        .await;
    assert_eq!(from_retired.status, StatusCode::CONFLICT);
}
