//! Renewal clock (Phase 6B-2e): renewal invoices ahead of the end of paid
//! service, settlement from the wallet, suspension for non-payment, lifting of
//! payment suspensions only, and idempotent repeated passes.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::billing_clock;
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

async fn balance(app: &TestApp, isp: &Isp, customer: Uuid) -> i64 {
    let reply = app
        .get(&format!("/api/customers/{customer}/wallet"), &isp.support)
        .await;
    reply.body["balance_minor"].as_i64().unwrap()
}

async fn periods(app: &TestApp, isp: &Isp, subscription: Uuid) -> Vec<Value> {
    let reply = app
        .get(
            &format!("/api/subscriptions/{subscription}/periods"),
            &isp.support,
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    // Newest first; return oldest first.
    let mut rows = reply.body.as_array().unwrap().clone();
    rows.reverse();
    rows
}

const DAY: i64 = 86_400;

async fn sql(app: &TestApp, isp: &Isp, statement: &str) {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    sqlx::query(statement)
        .bind(isp.tenant)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn customer_state(app: &TestApp, isp: &Isp, customer: Uuid) -> (String, Option<String>) {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let row: (String, Option<String>) = sqlx::query_as(
        "SELECT status, suspension_kind FROM isp.customers WHERE tenant_id = $1 AND id = $2",
    )
    .bind(isp.tenant)
    .bind(customer)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    row
}

async fn invoice_count(app: &TestApp, isp: &Isp, customer: Uuid) -> usize {
    let reply = app
        .get(
            &format!("/api/invoices?customer_id={customer}"),
            &isp.support,
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.body.as_array().unwrap().len()
}

/// A paid first month: invoice issued and settled by a payment.
async fn paid_first_month(app: &TestApp, isp: &Isp, extra: i64) -> (Uuid, Uuid) {
    let customer = customer(app, isp).await;
    let plan = plan(app, isp, 150_000).await;
    let subscription = subscribe(app, isp, customer, plan).await;
    issue(app, isp, subscription).await;
    let paid = pay(app, isp, customer, 150_000 + extra).await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    assert_eq!(periods(app, isp, subscription).await.len(), 1);
    (customer, subscription)
}

#[tokio::test]
async fn nothing_is_issued_before_the_lead_window_and_one_invoice_after() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (customer, _) = paid_first_month(&app, &isp, 0).await;
    let early = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 0)
        .await
        .unwrap();
    assert_eq!(early.invoiced, 0);
    assert_eq!(invoice_count(&app, &isp, customer).await, 1);

    let due = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 27 * DAY)
        .await
        .unwrap();
    assert_eq!((due.invoiced, due.failed), (1, 0));
    assert_eq!(invoice_count(&app, &isp, customer).await, 2);
    // An open invoice already exists: a second pass, or a second instance, adds none.
    let again = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 27 * DAY)
        .await
        .unwrap();
    assert_eq!(again.invoiced, 0);
    assert_eq!(invoice_count(&app, &isp, customer).await, 2);
}

#[tokio::test]
async fn a_funded_wallet_pays_the_renewal_at_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (customer, subscription) = paid_first_month(&app, &isp, 150_000).await;
    assert_eq!(balance(&app, &isp, customer).await, 150_000);
    let report = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 27 * DAY)
        .await
        .unwrap();
    assert_eq!((report.invoiced, report.failed), (1, 0));
    assert_eq!(balance(&app, &isp, customer).await, 0);
    assert_eq!(periods(&app, &isp, subscription).await.len(), 2);
}

#[tokio::test]
async fn unpaid_renewals_suspend_only_when_configured_and_payment_lifts_it() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (customer, _) = paid_first_month(&app, &isp, 0).await;
    // Not configured: never auto-suspends, however late.
    billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 60 * DAY)
        .await
        .unwrap();
    assert_eq!(customer_state(&app, &isp, customer).await.0, "active");

    sql(
        &app,
        &isp,
        "UPDATE isp.service_settings SET auto_suspend_days = 2 WHERE tenant_id = $1",
    )
    .await;
    // Past the paid period plus grace (3 days) plus 2 days.
    let report = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 60 * DAY)
        .await
        .unwrap();
    assert_eq!((report.suspended, report.failed), (1, 0));
    assert_eq!(
        customer_state(&app, &isp, customer).await,
        ("suspended".into(), Some("payment".into()))
    );
    // A second pass changes nothing.
    let again = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 60 * DAY)
        .await
        .unwrap();
    assert_eq!(again.suspended, 0);

    // Paying the open renewal invoice restores service.
    let paid = pay(&app, &isp, customer, 150_000).await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    assert_eq!(
        customer_state(&app, &isp, customer).await,
        ("active".into(), None)
    );
}

#[tokio::test]
async fn payment_never_lifts_an_administrative_suspension() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (customer, _) = paid_first_month(&app, &isp, 0).await;
    billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 27 * DAY)
        .await
        .unwrap();
    let suspend = format!(
        "UPDATE isp.customers SET status = 'suspended', suspension_kind = 'administrative', \
                suspended_at = now() WHERE tenant_id = $1 AND id = '{customer}'"
    );
    sql(&app, &isp, &suspend).await;
    let paid = pay(&app, &isp, customer, 150_000).await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    assert_eq!(
        customer_state(&app, &isp, customer).await,
        ("suspended".into(), Some("administrative".into()))
    );
}

#[tokio::test]
async fn the_tenant_listing_is_for_the_system_worker_only() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    paid_first_month(&app, &isp, 0).await;
    let denied = sqlx::query("SELECT tenant_id FROM isp.billing_clock_tenants(NULL, 10)")
        .fetch_all(&app.app_pool)
        .await;
    assert!(denied.is_err());
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            system_worker: true,
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let listed: Vec<Uuid> =
        sqlx::query_scalar("SELECT tenant_id FROM isp.billing_clock_tenants(NULL, 500)")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert!(listed.contains(&isp.tenant));
}

/// Records a promise as the user who created the customer (row security wants a signed-in user).
async fn promise(app: &TestApp, isp: &Isp, customer: Uuid, status: &str, days_ahead: i32) {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let user: Uuid =
        sqlx::query_scalar("SELECT created_by FROM isp.customers WHERE tenant_id = $1 AND id = $2")
            .bind(isp.tenant)
            .bind(customer)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(user),
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO isp.payment_promises \
            (tenant_id, customer_id, promised_on, created_by, status, cancelled_at) \
         VALUES ($1, $2, ((now() AT TIME ZONE 'Africa/Nairobi')::date) + $3, $4, $5, \
                 CASE WHEN $5 = 'cancelled' THEN now() END)",
    )
    .bind(isp.tenant)
    .bind(customer)
    .bind(days_ahead)
    .bind(user)
    .bind(status)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_standing_promise_holds_off_suspension_until_it_is_cancelled() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (customer, _) = paid_first_month(&app, &isp, 0).await;
    sql(
        &app,
        &isp,
        "UPDATE isp.service_settings SET auto_suspend_days = 2 WHERE tenant_id = $1",
    )
    .await;
    // A promise that reaches past the clock's date: the customer is left alone.
    promise(&app, &isp, customer, "active", 70).await;
    let held = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 60 * DAY)
        .await
        .unwrap();
    assert_eq!((held.suspended, held.failed), (0, 0));
    assert_eq!(customer_state(&app, &isp, customer).await.0, "active");

    // Once the date has passed it protects nobody.
    let late = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 75 * DAY)
        .await
        .unwrap();
    assert_eq!((late.suspended, late.failed), (1, 0));
    assert_eq!(
        customer_state(&app, &isp, customer).await,
        ("suspended".into(), Some("payment".into()))
    );
}

#[tokio::test]
async fn a_cancelled_promise_no_longer_protects() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (customer, _) = paid_first_month(&app, &isp, 0).await;
    sql(
        &app,
        &isp,
        "UPDATE isp.service_settings SET auto_suspend_days = 2 WHERE tenant_id = $1",
    )
    .await;
    promise(&app, &isp, customer, "cancelled", 70).await;
    let report = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 60 * DAY)
        .await
        .unwrap();
    assert_eq!((report.suspended, report.failed), (1, 0));
}
