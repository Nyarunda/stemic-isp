//! Renewals report: who is due to renew soon or already ended; read-only and per ISP.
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

#[tokio::test]
async fn lists_who_is_due_to_renew_and_validates_the_question() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    // Unpaid: no period yet, so nobody is listed.
    let none = app
        .get("/api/reports/renewals?view=due&days=45", &isp.admin)
        .await;
    assert_eq!(none.status, StatusCode::OK, "{:?}", none.body);
    assert!(none.body.as_array().unwrap().is_empty());

    let inv = call(
        &app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/invoices"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(inv.status, StatusCode::CREATED, "{:?}", inv.body);
    let paid = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        &isp.admin,
        json!({"amount_minor": 232_000, "method": "cash", "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);

    let soon = app
        .get("/api/reports/renewals?view=due&days=45", &isp.admin)
        .await;
    assert_eq!(soon.body.as_array().unwrap().len(), 1, "{:?}", soon.body);
    assert_eq!(soon.body[0]["customer_id"], customer.to_string());
    assert!(soon.body[0]["account_number"].is_string());
    assert!(soon.body[0].get("phone").is_none());
    // A one-month period does not end within two days, and has not ended.
    let two = app
        .get("/api/reports/renewals?view=due&days=2", &isp.admin)
        .await;
    assert!(two.body.as_array().unwrap().is_empty());
    let ended = app
        .get("/api/reports/renewals?view=expired", &isp.admin)
        .await;
    assert!(ended.body.as_array().unwrap().is_empty());

    for bad in ["days=0", "days=61", "view=everyone"] {
        let r = app
            .get(&format!("/api/reports/renewals?{bad}"), &isp.admin)
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Another ISP never sees this customer; no session is refused.
    let theirs = app.get("/api/reports/renewals?days=45", &other.admin).await;
    assert!(theirs.body.as_array().unwrap().is_empty());
    let anon = app
        .call(Method::GET, "/api/reports/renewals", None, None)
        .await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn churn_counts_new_customers_this_month_and_stays_per_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let inv = call(
        &app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/invoices"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(inv.status, StatusCode::CREATED, "{:?}", inv.body);
    let paid = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        &isp.admin,
        json!({"amount_minor": 232_000, "method": "cash", "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);

    let report = app.get("/api/reports/churn", &isp.admin).await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    let months = report.body.as_array().unwrap();
    assert_eq!(months.len(), 6);
    let this_month = months.last().unwrap();
    assert_eq!(this_month["new_customers"], 1);
    assert_eq!(this_month["lapsed"], 0);

    // Another ISP sees nothing of it; a viewer without billing access is refused; no sign-in is refused.
    let theirs = app.get("/api/reports/churn", &other.admin).await;
    assert!(theirs
        .body
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["new_customers"] == 0));
    assert_eq!(
        app.get("/api/reports/churn", &isp.viewer).await.status,
        StatusCode::FORBIDDEN
    );
    let anon = app
        .call(Method::GET, "/api/reports/churn", None, None)
        .await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn usage_lists_capped_customers_per_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let customer = customer(&app, &isp).await;
    let services = call(
        &app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": false}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "pppoe", "terms": {"name": unique("Capped"), "price_minor": 100_000,
            "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3,
            "data_cap_mb": 10_000, "fup_down_kbps": 1000, "fup_up_kbps": 500}}),
    )
    .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let plan: Uuid = plan.body["id"].as_str().unwrap().parse().unwrap();
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let inv = call(
        &app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/invoices"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(inv.status, StatusCode::CREATED, "{:?}", inv.body);
    let paid = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        &isp.admin,
        json!({"amount_minor": 232_000, "method": "cash", "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);

    let report = app.get("/api/reports/usage", &isp.admin).await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    let rows = report.body.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["data_cap_mb"], 10_000);
    assert_eq!(rows[0]["used_mb"], 0);
    let theirs = app.get("/api/reports/usage", &other.admin).await;
    assert!(theirs.body.as_array().unwrap().is_empty());
    assert_eq!(
        app.get("/api/reports/usage", &isp.viewer).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn daily_collections_add_up_to_the_billing_report_and_validate() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let customer = customer(&app, &isp).await;
    let paid = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        &isp.admin,
        json!({"amount_minor": 50_000, "method": "cash", "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);

    let range = "from=2020-01-01&to=2099-12-31";
    assert_eq!(
        app.get(&format!("/api/reports/billing/daily?{range}"), &isp.admin)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    let early = app
        .get(
            "/api/reports/billing/daily?from=2025-01-01&to=2025-01-03",
            &isp.admin,
        )
        .await;
    assert_eq!(early.status, StatusCode::OK, "{:?}", early.body);
    assert_eq!(early.body.as_array().unwrap().len(), 3);

    // The days in a year-long window up to today add up to the same cash as the main report.
    let now = today(&app).await;
    let from = format!("{}-01-01", &now[..4]);
    let q = format!("from={from}&to={now}");
    let daily = app
        .get(&format!("/api/reports/billing/daily?{q}"), &isp.admin)
        .await;
    assert_eq!(daily.status, StatusCode::OK, "{:?}", daily.body);
    let cash: i64 = daily
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["cash_minor"].as_i64().unwrap())
        .sum();
    let main = app
        .get(&format!("/api/reports/billing?{q}"), &isp.admin)
        .await;
    assert_eq!(cash, main.body["cash_minor"].as_i64().unwrap());
    assert_eq!(cash, 50_000);

    let theirs = app
        .get(&format!("/api/reports/billing/daily?{q}"), &other.admin)
        .await;
    let sum: i64 = theirs
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["cash_minor"].as_i64().unwrap())
        .sum();
    assert_eq!(sum, 0);
    assert_eq!(
        app.get(&format!("/api/reports/billing/daily?{q}"), &isp.viewer)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

async fn today(app: &TestApp) -> String {
    sqlx::query_scalar("SELECT to_char(now() AT TIME ZONE 'Africa/Nairobi', 'YYYY-MM-DD')")
        .fetch_one(&app.app_pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn leads_are_recorded_followed_up_and_stay_per_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;
    let made = call(
        &app,
        Method::POST,
        "/api/leads",
        &isp.admin,
        json!({"name": "Otieno", "phone": phone(), "area": "Kasarani", "interest": "10 Mbps home",
               "source": "walk_in", "follow_up_on": "2030-01-05", "note": "Wants a quote"}),
    )
    .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    assert_eq!(made.body["status"], "new");
    let id = made.body["id"].as_str().unwrap().to_string();

    for bad in [
        json!({"name": "", "phone": phone()}),
        json!({"name": "A", "phone": "abc"}),
        json!({"name": "A", "phone": phone(), "source": "tv"}),
        json!({"name": "A", "phone": phone(), "follow_up_on": "not-a-date"}),
    ] {
        let r = call(&app, Method::POST, "/api/leads", &isp.admin, bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }

    let moved = call(
        &app,
        Method::PUT,
        &format!("/api/leads/{id}"),
        &isp.admin,
        json!({"status": "contacted", "follow_up_on": "", "note": "Called, will visit"}),
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{:?}", moved.body);
    assert_eq!(moved.body["status"], "contacted");
    assert!(moved.body["follow_up_on"].is_null());
    let bad = call(
        &app,
        Method::PUT,
        &format!("/api/leads/{id}"),
        &isp.admin,
        json!({"status": "dancing"}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // Support can read but not change; a viewer cannot add; another ISP sees nothing and cannot touch it.
    let seen = app.get("/api/leads", &isp.support).await;
    assert_eq!(seen.status, StatusCode::OK);
    assert_eq!(seen.body.as_array().unwrap().len(), 1);
    let denied = call(
        &app,
        Method::POST,
        "/api/leads",
        &isp.support,
        json!({"name": "X", "phone": phone()}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let by_viewer = call(
        &app,
        Method::POST,
        "/api/leads",
        &isp.viewer,
        json!({"name": "X", "phone": phone()}),
    )
    .await;
    assert_eq!(by_viewer.status, StatusCode::FORBIDDEN);
    assert!(app
        .get("/api/leads", &other.admin)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());
    let theirs = call(
        &app,
        Method::PUT,
        &format!("/api/leads/{id}"),
        &other.admin,
        json!({"status": "won"}),
    )
    .await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);

    // The audit trail names the action and source, never the phone number.
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.audit_log WHERE action LIKE 'leads.%' AND details::text LIKE '%07%'",
    )
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
}
