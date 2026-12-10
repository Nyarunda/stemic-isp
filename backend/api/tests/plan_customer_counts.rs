//! Customers per plan: counts active subscriptions only, per ISP, read-only.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp};
use serde_json::{json, Value};
use uuid::Uuid;

async fn owner(app: &TestApp) -> String {
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    app.owner_session(&owner_email).await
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

async fn plan(app: &TestApp, cookie: &str) -> Uuid {
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        cookie,
        json!({"pppoe_enabled": true, "hotspot_enabled": false}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let reply = call(
        app,
        Method::POST,
        "/api/plans",
        cookie,
        json!({"kind": "pppoe", "terms": {"name": unique("Home"), "price_minor": 100_000,
            "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn subscribe_new_customer(app: &TestApp, cookie: &str, plan: Uuid) -> Uuid {
    let phone = format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999);
    let customer = call(
        app,
        Method::POST,
        "/api/customers",
        cookie,
        json!({"name": "Wanjiku", "phone": phone, "email": null, "site": "Ruaka", "notes": ""}),
    )
    .await;
    assert_eq!(customer.status, StatusCode::CREATED, "{:?}", customer.body);
    let id: Uuid = customer.body["id"].as_str().unwrap().parse().unwrap();
    let sub = call(
        app,
        Method::POST,
        &format!("/api/customers/{id}/subscription"),
        cookie,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(sub.status, StatusCode::CREATED, "{:?}", sub.body);
    id
}

fn count_for(body: &Value, plan: Uuid) -> i64 {
    body.as_array()
        .unwrap()
        .iter()
        .find(|row| row["plan_id"] == plan.to_string())
        .map_or(0, |row| row["customers"].as_i64().unwrap())
}

#[tokio::test]
async fn counts_active_subscriptions_per_plan_and_stay_inside_one_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = owner(&app).await;
    let b = owner(&app).await;
    let plan_a = plan(&app, &a).await;

    let empty = app.get("/api/plans/customer-counts", &a).await;
    assert_eq!(empty.status, StatusCode::OK, "{:?}", empty.body);
    assert_eq!(count_for(&empty.body, plan_a), 0);

    subscribe_new_customer(&app, &a, plan_a).await;
    subscribe_new_customer(&app, &a, plan_a).await;
    let two = app.get("/api/plans/customer-counts", &a).await;
    assert_eq!(count_for(&two.body, plan_a), 2);
    // Counts only: no customer details in the response.
    assert!(!two.body.to_string().contains("Wanjiku"));

    // Another ISP sees none of it.
    let other = app.get("/api/plans/customer-counts", &b).await;
    assert_eq!(other.status, StatusCode::OK, "{:?}", other.body);
    assert_eq!(count_for(&other.body, plan_a), 0);
    assert!(other.body.as_array().unwrap().is_empty());
}
