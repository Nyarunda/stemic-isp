//! Prorated refunds (Phase 6B-2d): wallet credit for unused whole days,
//! rounded down, one per period, last period only, journal and period cut
//! together, interplay with payment reversal, permissions and isolation.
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

async fn totals(app: &TestApp, isp: &Isp) -> (i64, i64, i64) {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let row: (i64, i64, i64) = sqlx::query_as(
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
    tx.commit().await.unwrap();
    row
}

fn body(reason: &str, key: &str) -> Value {
    json!({"reason": reason, "idempotency_key": key})
}

async fn period_id(app: &TestApp, isp: &Isp, subscription: Uuid, index: usize) -> String {
    periods(app, isp, subscription).await[index]["period_id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn a_refund_credits_the_unused_whole_days_once_and_cuts_the_period() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    pay(&app, &isp, customer, 150_000).await;
    let period = period_id(&app, &isp, subscription, 0).await;
    let refund = format!("/api/periods/{period}/refund");

    // The preview changes nothing: whole unused days, rounded down.
    let preview = app
        .get(
            &format!("/api/periods/{period}/refund-preview"),
            &isp.support,
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.body);
    let credit = preview.body["credit_minor"].as_i64().unwrap();
    assert!(preview.body["days_credited"].as_i64().unwrap() >= 27);
    assert!(credit > 135_000 && credit < 150_000, "credit {credit}");
    assert_eq!(balance(&app, &isp, customer).await, 0);

    // Only refund-permitted roles, with a reason.
    for cookie in [&isp.admin, &isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            &refund,
            cookie,
            body("service fault", &unique("f")),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    let short = call(
        &app,
        Method::POST,
        &refund,
        &isp.owner,
        body("x", &unique("f")),
    )
    .await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);

    let key = unique("f");
    let done = call(
        &app,
        Method::POST,
        &refund,
        &isp.owner,
        body("service fault", &key),
    )
    .await;
    assert_eq!(done.status, StatusCode::CREATED, "{:?}", done.body);
    assert_eq!(done.body["credit_minor"].as_i64().unwrap(), credit);
    assert_eq!(balance(&app, &isp, customer).await, credit);

    // The period now ends at the refund moment; repeats replay or conflict.
    let rows = periods(&app, &isp, subscription).await;
    assert!(rows[0]["ends_at"].as_str() < rows[0]["planned_ends_at"].as_str());
    let again = call(
        &app,
        Method::POST,
        &refund,
        &isp.owner,
        body("service fault", &key),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body["id"], done.body["id"]);
    let other = call(
        &app,
        Method::POST,
        &refund,
        &isp.owner,
        body("another reason", &unique("f")),
    )
    .await;
    assert_eq!(other.status, StatusCode::CONFLICT);
    assert_eq!(balance(&app, &isp, customer).await, credit);

    // Revenue keeps only what was used; wallets match the journal.
    assert_eq!(totals(&app, &isp).await, (credit, credit, 150_000 - credit));
}

#[tokio::test]
async fn a_refund_then_a_payment_reversal_does_not_double_count() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    let paid = pay(&app, &isp, customer, 150_000).await;
    let period = period_id(&app, &isp, subscription, 0).await;
    let refunded = call(
        &app,
        Method::POST,
        &format!("/api/periods/{period}/refund"),
        &isp.owner,
        body("service fault", &unique("f")),
    )
    .await;
    assert_eq!(refunded.status, StatusCode::CREATED, "{:?}", refunded.body);

    // Reversing the payment unwinds only what the settlement still holds, so
    // the wallet, revenue and the journal all return to zero.
    let id = paid.body["id"].as_str().unwrap();
    let reversed = call(
        &app,
        Method::POST,
        &format!("/api/payments/{id}/reverse"),
        &isp.owner,
        body("bounced", &unique("r")),
    )
    .await;
    assert_eq!(reversed.status, StatusCode::CREATED, "{:?}", reversed.body);
    assert_eq!(balance(&app, &isp, customer).await, 0);
    assert_eq!(totals(&app, &isp).await, (0, 0, 0));

    // The refunded settlement is reversed, so it cannot be refunded again.
    let late = call(
        &app,
        Method::POST,
        &format!("/api/periods/{period}/refund"),
        &isp.owner,
        body("a different reason", &unique("f")),
    )
    .await;
    assert_eq!(late.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn only_the_last_period_can_be_refunded_and_an_unstarted_one_is_voided_in_full() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = isp_clone_other(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    issue(&app, &isp, subscription).await;
    issue(&app, &isp, subscription).await;
    pay(&app, &isp, customer, 300_000).await;
    let first = period_id(&app, &isp, subscription, 0).await;
    let second = period_id(&app, &isp, subscription, 1).await;

    let early = call(
        &app,
        Method::POST,
        &format!("/api/periods/{first}/refund"),
        &isp.owner,
        body("service fault", &unique("f")),
    )
    .await;
    assert_eq!(early.status, StatusCode::BAD_REQUEST, "{:?}", early.body);

    // The second period has not started: the whole period is credited.
    let preview = app
        .get(
            &format!("/api/periods/{second}/refund-preview"),
            &isp.support,
        )
        .await;
    assert_eq!(preview.body["voids_period"], true);
    assert_eq!(preview.body["credit_minor"], 150_000);
    let done = call(
        &app,
        Method::POST,
        &format!("/api/periods/{second}/refund"),
        &isp.owner,
        body("changed mind", &unique("f")),
    )
    .await;
    assert_eq!(done.status, StatusCode::CREATED, "{:?}", done.body);
    assert_eq!(balance(&app, &isp, customer).await, 150_000);
    let rows = periods(&app, &isp, subscription).await;
    assert_eq!(rows[1]["ends_at"], rows[1]["starts_at"]);

    // Another ISP cannot see or refund it.
    let foreign = call(
        &app,
        Method::POST,
        &format!("/api/periods/{second}/refund"),
        &other.owner,
        body("not yours", &unique("f")),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
}

async fn isp_clone_other(app: &TestApp) -> Isp {
    isp(app).await
}
