//! Settlement (Phase 6B-2b): the wallet pays the oldest open invoices in
//! full, access periods follow without gaps or overlap, concurrent payments
//! stay consistent, and the journal reconciles.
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

async fn invoice(app: &TestApp, isp: &Isp, id: &Value) -> Value {
    app.get(
        &format!("/api/invoices/{}", id.as_str().unwrap()),
        &isp.support,
    )
    .await
    .body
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

#[tokio::test]
async fn a_payment_that_covers_an_invoice_settles_it_and_grants_a_period() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;

    // An unpaid invoice stays open; a short payment does not part-pay it.
    let first = issue(&app, &isp, subscription).await;
    pay(&app, &isp, customer, 100_000).await;
    assert_eq!(balance(&app, &isp, customer).await, 100_000);
    assert_eq!(invoice(&app, &isp, &first["id"]).await["settled"], false);
    assert!(periods(&app, &isp, subscription).await.is_empty());

    // The rest of the money settles it straight away.
    let reply = pay(&app, &isp, customer, 50_000).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(balance(&app, &isp, customer).await, 0);
    assert_eq!(invoice(&app, &isp, &first["id"]).await["settled"], true);
    let rows = periods(&app, &isp, subscription).await;
    assert_eq!(rows.len(), 1);
    let starts = time::OffsetDateTime::parse(
        rows[0]["starts_at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let ends = time::OffsetDateTime::parse(
        rows[0]["ends_at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let days = (ends - starts).whole_days();
    assert!((28..=31).contains(&days), "one month, got {days} days");

    // The wallet history shows payment, payment and the settlement debit.
    let movements = app
        .get(
            &format!("/api/customers/{customer}/wallet/movements"),
            &isp.support,
        )
        .await;
    let kinds: Vec<&str> = movements
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, vec!["invoice_settlement", "payment", "payment"]);

    // A settled invoice cannot be voided; repeating settle does nothing.
    let void = call(
        &app,
        Method::POST,
        &format!("/api/invoices/{}/void", first["id"].as_str().unwrap()),
        &isp.owner,
        json!({"reason": "should be refused"}),
    )
    .await;
    assert_eq!(void.status, StatusCode::BAD_REQUEST, "{:?}", void.body);
    let again = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/settle"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body, json!([]));
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            &format!("/api/customers/{customer}/settle"),
            cookie,
            json!({}),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn invoices_settle_oldest_first_in_full_and_periods_continue_without_gaps() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let one = issue(&app, &isp, subscription).await;
    let two = issue(&app, &isp, subscription).await;
    let three = issue(&app, &isp, subscription).await;

    // 250,000 pays two invoices; the third is never part-paid.
    pay(&app, &isp, customer, 250_000).await;
    assert_eq!(balance(&app, &isp, customer).await, 50_000);
    assert_eq!(invoice(&app, &isp, &one["id"]).await["settled"], true);
    assert_eq!(invoice(&app, &isp, &two["id"]).await["settled"], true);
    assert_eq!(invoice(&app, &isp, &three["id"]).await["settled"], false);

    // Topping up pays the third, and its period starts where the second ended.
    pay(&app, &isp, customer, 50_000).await;
    assert_eq!(balance(&app, &isp, customer).await, 0);
    assert_eq!(invoice(&app, &isp, &three["id"]).await["settled"], true);
    let rows = periods(&app, &isp, subscription).await;
    assert_eq!(rows.len(), 3);
    for pair in rows.windows(2) {
        assert_eq!(pair[0]["ends_at"], pair[1]["starts_at"]);
    }

    // A new invoice issued while the wallet has credit is paid at once.
    pay(&app, &isp, customer, 100_000).await;
    let four = issue(&app, &isp, subscription).await;
    assert_eq!(invoice(&app, &isp, &four["id"]).await["settled"], true);
    assert_eq!(balance(&app, &isp, customer).await, 0);
    assert_eq!(periods(&app, &isp, subscription).await.len(), 4);
}

#[tokio::test]
async fn racing_payments_settle_consistently_and_the_journal_reconciles() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    issue(&app, &isp, subscription).await;

    // Four payments of 60,000 arrive together: 240,000 pays two invoices.
    let (a, b, c, d) = tokio::join!(
        pay(&app, &isp, customer, 60_000),
        pay(&app, &isp, customer, 60_000),
        pay(&app, &isp, customer, 60_000),
        pay(&app, &isp, customer, 60_000)
    );
    for reply in [a, b, c, d] {
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    }
    assert_eq!(balance(&app, &isp, customer).await, 40_000);
    let rows = periods(&app, &isp, subscription).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["ends_at"], rows[1]["starts_at"]);

    // Wallets equal the journal's "Customer wallets"; revenue equals what was
    // settled; nothing is double-counted.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let (wallets, ledger, revenue): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT coalesce(sum(balance_minor), 0)::bigint FROM isp.wallets WHERE tenant_id = $1), \
                (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                   JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                  WHERE l.tenant_id = $1 AND x.code = '2100'), \
                (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                   JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                  WHERE l.tenant_id = $1 AND x.code = '4100')",
    )
    .bind(isp.tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!((wallets, ledger, revenue), (40_000, 40_000, 200_000));
    tx.commit().await.unwrap();
}
