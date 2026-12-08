//! Payment reversal (Phase 6B-2c): compensating records only, later
//! settlements unwound newest first, periods voided, invoices reopened and
//! re-settled, repeats and conflicts, permissions and isolation.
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

async fn payment_id(reply: &common::Reply) -> String {
    reply.body["id"].as_str().unwrap().to_string()
}

fn reverse_body(reason: &str, key: &str) -> Value {
    json!({"reason": reason, "idempotency_key": key})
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

#[tokio::test]
async fn a_simple_reversal_debits_the_wallet_once_and_is_idempotent() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let paid = pay(&app, &isp, customer, 80_000).await;
    let id = payment_id(&paid).await;
    let path = format!("/api/payments/{id}/reverse");

    // Only the reverse permission may do it, with a real reason.
    for cookie in [&isp.admin, &isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            &path,
            cookie,
            reverse_body("customer disputed", &unique("r")),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    let short = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        reverse_body("x", &unique("r")),
    )
    .await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);

    let key = unique("r");
    let done = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        reverse_body("customer disputed", &key),
    )
    .await;
    assert_eq!(done.status, StatusCode::CREATED, "{:?}", done.body);
    assert_eq!(done.body["unwound_settlements"], 0);
    assert_eq!(balance(&app, &isp, customer).await, 0);

    // The same request again returns the original; a different one conflicts.
    let again = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        reverse_body("customer disputed", &key),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(again.body["id"], done.body["id"]);
    let other = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        reverse_body("a different reason", &unique("r")),
    )
    .await;
    assert_eq!(other.status, StatusCode::CONFLICT);
    assert_eq!(balance(&app, &isp, customer).await, 0);

    // History: payment then reversal, ending at zero; the journal agrees.
    let movements = app
        .get(
            &format!("/api/customers/{customer}/wallet/movements"),
            &isp.support,
        )
        .await;
    let rows = movements.body.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["kind"], "reversal");
    assert_eq!(rows[0]["balance_after_minor"], 0);
    assert_eq!(totals(&app, &isp).await, (0, 0, 0));
}

#[tokio::test]
async fn reversal_unwinds_later_settlements_voids_periods_and_reopens_invoices() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let one = issue(&app, &isp, subscription).await;
    let two = issue(&app, &isp, subscription).await;
    let first = pay(&app, &isp, customer, 100_000).await;
    pay(&app, &isp, customer, 100_000).await;
    assert_eq!(invoice(&app, &isp, &one["id"]).await["settled"], true);
    assert_eq!(invoice(&app, &isp, &two["id"]).await["settled"], true);
    assert_eq!(periods(&app, &isp, subscription).await.len(), 2);

    // Reversing the first payment: the wallet is empty, so the newest
    // settlement (invoice two) is unwound to fund the debit.
    let id = payment_id(&first).await;
    let done = call(
        &app,
        Method::POST,
        &format!("/api/payments/{id}/reverse"),
        &isp.owner,
        reverse_body("duplicate entry", &unique("r")),
    )
    .await;
    assert_eq!(done.status, StatusCode::CREATED, "{:?}", done.body);
    assert_eq!(done.body["unwound_settlements"], 1);
    assert_eq!(balance(&app, &isp, customer).await, 0);
    assert_eq!(invoice(&app, &isp, &one["id"]).await["settled"], true);
    assert_eq!(invoice(&app, &isp, &two["id"]).await["settled"], false);
    // The second period has not started yet, so it is voided: it grants nothing.
    let rows = periods(&app, &isp, subscription).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["ends_at"], rows[1]["starts_at"]);

    // Reversing it again is refused; new money re-settles invoice two as a
    // new attempt with a fresh period.
    let twice = call(
        &app,
        Method::POST,
        &format!("/api/payments/{id}/reverse"),
        &isp.owner,
        reverse_body("a different reason", &unique("r")),
    )
    .await;
    assert_eq!(twice.status, StatusCode::CONFLICT);
    let repeat = call(
        &app,
        Method::POST,
        &format!("/api/payments/{id}/reverse"),
        &isp.owner,
        reverse_body("duplicate entry", &unique("r")),
    )
    .await;
    assert_eq!(repeat.status, StatusCode::OK);
    assert_eq!(repeat.body["id"], done.body["id"]);
    pay(&app, &isp, customer, 100_000).await;
    assert_eq!(invoice(&app, &isp, &two["id"]).await["settled"], true);
    assert_eq!(periods(&app, &isp, subscription).await.len(), 3);

    // Wallets, the journal and revenue all agree: two invoices' revenue.
    assert_eq!(totals(&app, &isp).await, (0, 0, 200_000));
}

#[tokio::test]
async fn a_reversal_the_wallet_cannot_cover_is_refused_and_isps_are_isolated() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app).await;
    let b = isp(&app).await;
    let customer = customer(&app, &a).await;
    let paid = pay(&app, &a, customer, 50_000).await;
    let id = payment_id(&paid).await;
    // Staff take the money out with an adjustment; nothing is left to debit.
    let debit = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer}/wallet/adjustments"),
        &a.owner,
        json!({"amount_minor": -50_000, "reason": "cash refunded by hand", "idempotency_key": unique("a")}),
    )
    .await;
    assert_eq!(debit.status, StatusCode::CREATED, "{:?}", debit.body);
    let path = format!("/api/payments/{id}/reverse");
    let refused = call(
        &app,
        Method::POST,
        &path,
        &a.owner,
        reverse_body("reverse it", &unique("r")),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(balance(&app, &a, customer).await, 0);
    let foreign = call(
        &app,
        Method::POST,
        &path,
        &b.owner,
        reverse_body("not yours", &unique("r")),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(totals(&app, &a).await, (0, 0, 0));
}
