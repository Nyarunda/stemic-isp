//! Plan to router associations (item 7): an administrative record only.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

struct Isp {
    tenant: Uuid,
    owner: String,
    viewer: String,
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &email, "viewer").await;
    let viewer = app.login(&email, PASSWORD).await.cookie().unwrap();
    Isp {
        tenant,
        owner,
        viewer,
    }
}

async fn plan(app: &TestApp, cookie: &str) -> Uuid {
    let services = app
        .call(
            Method::PUT,
            "/api/services",
            Some(cookie),
            Some(json!({"pppoe_enabled": true, "hotspot_enabled": false})),
        )
        .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let reply = app
        .post(
            "/api/plans",
            Some(cookie),
            json!({"kind": "pppoe", "terms": {"name": unique("Home"), "price_minor": 100_000,
                "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn router(app: &TestApp, cookie: &str, last_octet: u8) -> Uuid {
    let reply = app
        .post(
            "/api/routers",
            Some(cookie),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {
                    "management_ip": format!("10.9.0.{last_octet}"), "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32),
                    "username": "lab-reader", "password": "test-only password"
                }
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn set(app: &TestApp, cookie: &str, plan: Uuid, routers: &[Uuid]) -> common::Reply {
    app.call(
        Method::PUT,
        &format!("/api/plans/{plan}/routers"),
        Some(cookie),
        Some(json!({"router_ids": routers})),
    )
    .await
}

fn ids(body: &Value) -> Vec<String> {
    let mut found: Vec<String> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect();
    found.sort();
    found
}

fn sorted(routers: &[Uuid]) -> Vec<String> {
    let mut found: Vec<String> = routers.iter().map(Uuid::to_string).collect();
    found.sort();
    found
}

async fn router_count(app: &TestApp, cookie: &str, plan: Uuid) -> i64 {
    let list = app.get("/api/plans", cookie).await;
    list.body
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == plan.to_string())
        .unwrap()["router_count"]
        .as_i64()
        .unwrap()
}

async fn audit_count(app: &TestApp, isp: &Isp) -> i64 {
    let owner_id: Uuid = app.get("/api/auth/me", &isp.owner).await.body["user_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(owner_id),
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let count = sqlx::query_scalar(
        "SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 AND action = 'plans.routers.set'",
    )
    .bind(isp.tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    count
}

#[tokio::test]
async fn assigning_replacing_and_clearing_routers_is_atomic_and_idempotent() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let plan = plan(&app, &isp.owner).await;
    let (a, b, c) = (
        router(&app, &isp.owner, 1).await,
        router(&app, &isp.owner, 2).await,
        router(&app, &isp.owner, 3).await,
    );
    // Unassigned is not "all routers".
    assert_eq!(router_count(&app, &isp.owner, plan).await, 0);
    let first = set(&app, &isp.owner, plan, &[a, b]).await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    assert_eq!(ids(&first.body), sorted(&[a, b]));
    assert_eq!(router_count(&app, &isp.owner, plan).await, 2);
    assert_eq!(audit_count(&app, &isp).await, 1);
    // The same request again changes nothing and writes no audit row.
    let same = set(&app, &isp.owner, plan, &[b, a]).await;
    assert_eq!(same.status, StatusCode::OK, "{:?}", same.body);
    assert_eq!(audit_count(&app, &isp).await, 1);
    // Replace: drop a, add c.
    let replaced = set(&app, &isp.owner, plan, &[b, c]).await;
    assert_eq!(ids(&replaced.body), sorted(&[b, c]));
    let read = app
        .get(&format!("/api/plans/{plan}/routers"), &isp.owner)
        .await;
    assert_eq!(ids(&read.body), sorted(&[b, c]));
    // Clear.
    let cleared = set(&app, &isp.owner, plan, &[]).await;
    assert_eq!(cleared.status, StatusCode::OK, "{:?}", cleared.body);
    assert_eq!(router_count(&app, &isp.owner, plan).await, 0);
}

#[tokio::test]
async fn bad_requests_change_nothing() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let plan = plan(&app, &isp.owner).await;
    let (a, b) = (
        router(&app, &isp.owner, 1).await,
        router(&app, &isp.owner, 2).await,
    );
    let foreign = router(&app, &other.owner, 1).await;
    assert_eq!(
        set(&app, &isp.owner, plan, &[a]).await.status,
        StatusCode::OK
    );
    // Duplicate ids.
    assert_eq!(
        set(&app, &isp.owner, plan, &[a, a]).await.status,
        StatusCode::BAD_REQUEST
    );
    // A valid router plus an unknown one: all or nothing.
    let mixed = set(&app, &isp.owner, plan, &[b, Uuid::new_v4()]).await;
    assert_eq!(mixed.status, StatusCode::CONFLICT, "{:?}", mixed.body);
    // Another ISP's router is not visible here.
    let cross = set(&app, &isp.owner, plan, &[b, foreign]).await;
    assert_eq!(cross.status, StatusCode::CONFLICT, "{:?}", cross.body);
    // Unknown plan.
    assert_eq!(
        set(&app, &isp.owner, Uuid::new_v4(), &[a]).await.status,
        StatusCode::NOT_FOUND
    );
    let read = app
        .get(&format!("/api/plans/{plan}/routers"), &isp.owner)
        .await;
    assert_eq!(ids(&read.body), sorted(&[a]));
}

#[tokio::test]
async fn only_plan_managers_change_and_other_isps_cannot_touch() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let plan = plan(&app, &isp.owner).await;
    let a = router(&app, &isp.owner, 1).await;
    let viewer = set(&app, &isp.viewer, plan, &[a]).await;
    assert_eq!(viewer.status, StatusCode::FORBIDDEN, "{:?}", viewer.body);
    // Another ISP cannot see, set or count this plan's routers.
    let foreign_set = set(&app, &other.owner, plan, &[]).await;
    assert_eq!(foreign_set.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get(&format!("/api/plans/{plan}/routers"), &other.owner)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(router_count(&app, &isp.owner, plan).await, 0);
}

#[tokio::test]
async fn retired_routers_and_plans_are_history_not_new_links() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let plan = plan(&app, &isp.owner).await;
    let (a, b) = (
        router(&app, &isp.owner, 1).await,
        router(&app, &isp.owner, 2).await,
    );
    assert_eq!(
        set(&app, &isp.owner, plan, &[a, b]).await.status,
        StatusCode::OK
    );
    let retired = app
        .post(
            &format!("/api/routers/{a}/retire"),
            Some(&isp.owner),
            json!({"revision": 1}),
        )
        .await;
    assert_eq!(retired.status, StatusCode::OK, "{:?}", retired.body);
    // The retired link is kept as history but is not counted.
    assert_eq!(router_count(&app, &isp.owner, plan).await, 1);
    let read = app
        .get(&format!("/api/plans/{plan}/routers"), &isp.owner)
        .await;
    assert_eq!(ids(&read.body), sorted(&[a, b]));
    // A retired router cannot be newly chosen, and replacing leaves its link alone.
    assert_eq!(
        set(&app, &isp.owner, plan, &[a, b]).await.status,
        StatusCode::CONFLICT
    );
    let replaced = set(&app, &isp.owner, plan, &[b]).await;
    assert_eq!(replaced.status, StatusCode::OK, "{:?}", replaced.body);
    assert_eq!(ids(&replaced.body), sorted(&[a, b]));
    // A retired plan cannot be assigned.
    let plan_revision = app.get("/api/plans", &isp.owner).await.body[0]["revision"].clone();
    let gone = app
        .post(
            &format!("/api/plans/{plan}/retire"),
            Some(&isp.owner),
            json!({"revision": plan_revision}),
        )
        .await;
    assert_eq!(gone.status, StatusCode::OK, "{:?}", gone.body);
    assert_eq!(
        set(&app, &isp.owner, plan, &[b]).await.status,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn simultaneous_replacements_never_corrupt_the_set() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let plan = plan(&app, &isp.owner).await;
    let (a, b, c) = (
        router(&app, &isp.owner, 1).await,
        router(&app, &isp.owner, 2).await,
        router(&app, &isp.owner, 3).await,
    );
    let (one, two) = ([a, b], [b, c]);
    let (first, second) = tokio::join!(
        set(&app, &isp.owner, plan, &one),
        set(&app, &isp.owner, plan, &two),
    );
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    assert_eq!(second.status, StatusCode::OK, "{:?}", second.body);
    let read = app
        .get(&format!("/api/plans/{plan}/routers"), &isp.owner)
        .await;
    let found = ids(&read.body);
    // One whole request won; never a mixture and never a duplicate.
    assert!(
        found == sorted(&[a, b]) || found == sorted(&[b, c]),
        "{found:?}"
    );
}
