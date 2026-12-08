//! Billing settings API (Phase 6B): defaults, admin versus owner rights,
//! validation, snapshots on new invoices, and the time zone lock.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use serde_json::{json, Value};
use uuid::Uuid;

#[allow(dead_code)]
struct Isp {
    tenant: Uuid,
    owner: String,
    admin: String,
    support: String,
    viewer: String,
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let mut cookies = Vec::new();
    for role in ["admin", "support", "viewer"] {
        let email = format!("{}@isp.test", unique(role));
        app.invite_member(&owner, &email, role).await;
        cookies.push(app.login(&email, PASSWORD).await.cookie().unwrap());
    }
    let mut cookies = cookies.into_iter();
    Isp {
        tenant,
        owner,
        admin: cookies.next().unwrap(),
        support: cookies.next().unwrap(),
        viewer: cookies.next().unwrap(),
    }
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

fn phone() -> String {
    format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999)
}

async fn customer(app: &TestApp, isp: &Isp) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        "/api/customers",
        &isp.admin,
        json!({"name": "Wanjiku", "phone": phone(), "email": null, "site": "Ruaka", "notes": ""}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn plan(app: &TestApp, isp: &Isp, price: i64) -> Uuid {
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": false}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let reply = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "pppoe", "terms": {"name": unique("Home"), "price_minor": price,
            "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn subscribe(app: &TestApp, isp: &Isp, customer: Uuid, plan: Uuid) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/subscription"),
        &isp.admin,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn issue(app: &TestApp, isp: &Isp, subscription: Uuid) -> Value {
    let reply = call(
        app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/invoices"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body
}

fn settings(lead: i64, tax_mode: &str, rate: i64, zone: &str) -> Value {
    json!({
        "invoice_lead_days": lead, "max_prepaid_periods": 12,
        "finance_adjust_limit_minor": 0, "auto_suspend_days": null,
        "time_zone": zone, "tax_mode": tax_mode, "tax_rate_bp": rate,
        "tax_name": "VAT", "tax_registration": ""
    })
}

async fn put(app: &TestApp, cookie: &str, body: Value) -> common::Reply {
    call(app, Method::PUT, "/api/billing/settings", cookie, body).await
}

#[tokio::test]
async fn defaults_are_returned_before_anything_is_configured() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let reply = app.get("/api/billing/settings", &isp.support).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["invoice_lead_days"], 5);
    assert_eq!(reply.body["auto_suspend_days"], Value::Null);
    assert_eq!(reply.body["tax_mode"], "none");
    assert_eq!(reply.body["time_zone"], "Africa/Nairobi");
}

#[tokio::test]
async fn admins_change_ordinary_settings_but_not_tax_and_support_changes_nothing() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let mut ordinary = settings(7, "none", 0, "Africa/Nairobi");
    ordinary["auto_suspend_days"] = json!(10);
    let saved = put(&app, &isp.admin, ordinary).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let read = app.get("/api/billing/settings", &isp.support).await;
    assert_eq!(read.body["invoice_lead_days"], 7);
    assert_eq!(read.body["auto_suspend_days"], 10);

    let taxed = put(
        &app,
        &isp.admin,
        settings(7, "exclusive", 1600, "Africa/Nairobi"),
    )
    .await;
    assert_eq!(taxed.status, StatusCode::FORBIDDEN, "{:?}", taxed.body);
    let denied = put(&app, &isp.support, settings(3, "none", 0, "Africa/Nairobi")).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let unchanged = app.get("/api/billing/settings", &isp.support).await;
    assert_eq!(unchanged.body["invoice_lead_days"], 7);
    assert_eq!(unchanged.body["tax_mode"], "none");
}

#[tokio::test]
async fn owner_tax_applies_to_new_invoices_only() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let first = issue(&app, &isp, subscription).await;
    assert_eq!(first["tax_minor"], 0);

    let taxed = put(
        &app,
        &isp.owner,
        settings(5, "exclusive", 1600, "Africa/Nairobi"),
    )
    .await;
    assert_eq!(taxed.status, StatusCode::OK, "{:?}", taxed.body);
    let second = issue(&app, &isp, subscription).await;
    assert_eq!(second["tax_minor"], 16_000);
    assert_eq!(second["gross_minor"], 116_000);
    // The first invoice keeps the snapshot it was issued with.
    let again = app
        .get(
            &format!("/api/invoices/{}", first["id"].as_str().unwrap()),
            &isp.support,
        )
        .await;
    assert_eq!(again.body["tax_minor"], 0);
}

#[tokio::test]
async fn invalid_settings_are_rejected() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    for body in [
        settings(31, "none", 0, "Africa/Nairobi"),
        settings(5, "exclusive", 0, "Africa/Nairobi"),
        settings(5, "none", 100, "Africa/Nairobi"),
        settings(5, "sales", 100, "Africa/Nairobi"),
        settings(5, "none", 0, "Not/AZone"),
    ] {
        let reply = put(&app, &isp.owner, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    }
    let mut bad = settings(5, "none", 0, "Africa/Nairobi");
    bad["auto_suspend_days"] = json!(0);
    assert_eq!(
        put(&app, &isp.owner, bad).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn the_time_zone_is_locked_once_invoices_exist() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let moved = put(&app, &isp.owner, settings(5, "none", 0, "Africa/Lagos")).await;
    assert_eq!(moved.status, StatusCode::OK, "{:?}", moved.body);
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    let locked = put(&app, &isp.owner, settings(5, "none", 0, "Africa/Nairobi")).await;
    assert_eq!(locked.status, StatusCode::CONFLICT, "{:?}", locked.body);
    // Other settings still change.
    let fine = put(&app, &isp.owner, settings(9, "none", 0, "Africa/Lagos")).await;
    assert_eq!(fine.status, StatusCode::OK, "{:?}", fine.body);
}
