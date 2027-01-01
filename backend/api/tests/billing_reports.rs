//! Billing report (Phase 6B): figures come from the journal, net of refunds and
//! reversals, and the range and permissions are enforced.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{self, Scope};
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

fn payment(amount: i64, key: &str) -> Value {
    json!({"amount_minor": amount, "method": "cash", "idempotency_key": key})
}

async fn pay(app: &TestApp, isp: &Isp, customer: Uuid, amount: i64) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        &isp.admin,
        payment(amount, &unique("k")),
    )
    .await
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

async fn today(app: &TestApp, isp: &Isp) -> String {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let day: String =
        sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Africa/Nairobi')::date::text")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    day
}

async fn report(app: &TestApp, isp: &Isp, cookie: &str, from: &str, to: &str) -> common::Reply {
    let _ = isp;
    app.get(&format!("/api/reports/billing?from={from}&to={to}"), cookie)
        .await
}

#[tokio::test]
async fn the_report_matches_what_was_billed_and_netted_for_refunds() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let day = today(&app, &isp).await;
    let empty = report(&app, &isp, &isp.support, &day, &day).await;
    assert_eq!(empty.status, StatusCode::OK, "{:?}", empty.body);
    assert_eq!(empty.body["revenue_minor"], 0);
    assert_eq!(empty.body["outstanding_invoices"], 0);

    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    let open = report(&app, &isp, &isp.support, &day, &day).await;
    assert_eq!(open.body["outstanding_invoices"], 1);
    assert_eq!(open.body["outstanding_minor"], 100_000);
    assert_eq!(open.body["invoices_issued"], 1);
    // The dashboard's "unpaid" card counts the same invoices the report calls outstanding.
    let card = app.get("/api/dashboard/summary", &isp.support).await;
    assert_eq!(
        card.body["payments"]["unpaid_invoices"], 1,
        "{:?}",
        card.body
    );
    assert_eq!(card.body["payments"]["unpaid_minor"], 100_000);
    assert_eq!(open.body["revenue_minor"], 0);

    let paid = pay(&app, &isp, customer, 150_000).await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    let r = report(&app, &isp, &isp.support, &day, &day).await;
    assert_eq!(r.body["revenue_minor"], 100_000);
    assert_eq!(r.body["cash_minor"], 150_000);
    assert_eq!(r.body["wallet_liability_minor"], 50_000);
    assert_eq!(r.body["outstanding_invoices"], 0);
    let card = app.get("/api/dashboard/summary", &isp.support).await;
    assert_eq!(card.body["payments"]["unpaid_invoices"], 0);
    assert_eq!(r.body["refunds_minor"], 0);

    // A reversal of the payment nets revenue and cash back out.
    let payment_id = paid.body["id"].as_str().unwrap();
    let reversed = call(
        &app,
        Method::POST,
        &format!("/api/payments/{payment_id}/reverse"),
        &isp.owner,
        json!({"reason": "Bounced", "idempotency_key": unique("v")}),
    )
    .await;
    assert_eq!(reversed.status, StatusCode::CREATED, "{:?}", reversed.body);
    let after = report(&app, &isp, &isp.support, &day, &day).await;
    assert_eq!(after.body["revenue_minor"], 0);
    assert_eq!(after.body["cash_minor"], 0);
}

#[tokio::test]
async fn the_report_rejects_bad_ranges_and_other_ranges_are_empty() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    for (from, to) in [
        ("2026-02-30", "2026-03-01"),
        ("2026-03-02", "2026-03-01"),
        ("2024-01-01", "2026-01-01"),
        ("yesterday", "today"),
    ] {
        let reply = report(&app, &isp, &isp.support, from, to).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{from} {to}");
    }
    let past = report(&app, &isp, &isp.support, "2020-01-01", "2020-12-31").await;
    assert_eq!(past.status, StatusCode::OK);
    assert_eq!(past.body["revenue_minor"], 0);
    assert_eq!(past.body["invoices_issued"], 0);
    let unauth = app
        .get(
            "/api/reports/billing?from=2026-01-01&to=2026-01-02",
            "bogus",
        )
        .await;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);
}
