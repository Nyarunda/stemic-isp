//! Whole-lifecycle billing check (Phase 6B): tax settings, issue, pay, renew by
//! the clock, refund, reverse and suspend. After every step the money agrees:
//! wallets equal the wallet liability in the journal, and the journal balances.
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

async fn period_id(app: &TestApp, isp: &Isp, subscription: Uuid, index: usize) -> String {
    periods(app, isp, subscription).await[index]["period_id"]
        .as_str()
        .unwrap()
        .to_string()
}

struct Books {
    wallets: i64,
    liability: i64,
    revenue: i64,
    tax: i64,
    debits: i64,
    credits: i64,
}

async fn books(app: &TestApp, isp: &Isp) -> Books {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let row: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT coalesce(sum(balance_minor), 0)::bigint FROM isp.wallets WHERE tenant_id = $1), \
                (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                   JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                  WHERE l.tenant_id = $1 AND x.code = '2100'), \
                (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                   JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                  WHERE l.tenant_id = $1 AND x.code = '4100'), \
                (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                   JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                  WHERE l.tenant_id = $1 AND x.code = '2200'), \
                (SELECT coalesce(sum(debit_minor), 0)::bigint FROM isp.journal_lines WHERE tenant_id = $1), \
                (SELECT coalesce(sum(credit_minor), 0)::bigint FROM isp.journal_lines WHERE tenant_id = $1)",
    )
    .bind(isp.tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Books {
        wallets: row.0,
        liability: row.1,
        revenue: row.2,
        tax: row.3,
        debits: row.4,
        credits: row.5,
    }
}

/// The money agrees after every step.
async fn agrees(app: &TestApp, isp: &Isp, step: &str) -> Books {
    let b = books(app, isp).await;
    assert_eq!(b.wallets, b.liability, "wallets vs liability after {step}");
    assert_eq!(b.debits, b.credits, "journal balances after {step}");
    assert!(b.wallets >= 0, "wallet never negative after {step}");
    b
}

#[tokio::test]
async fn the_whole_billing_lifecycle_keeps_the_books_straight() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let configured = call(
        &app,
        Method::PUT,
        "/api/billing/settings",
        &isp.owner,
        json!({"invoice_lead_days": 5, "max_prepaid_periods": 12,
            "finance_adjust_limit_minor": 0, "auto_suspend_days": 2,
            "time_zone": "Africa/Nairobi", "tax_mode": "exclusive", "tax_rate_bp": 1600,
            "tax_name": "VAT", "tax_registration": ""}),
    )
    .await;
    assert_eq!(configured.status, StatusCode::OK, "{:?}", configured.body);

    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 100_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let first = issue(&app, &isp, subscription).await;
    assert_eq!(first["gross_minor"], 116_000);
    agrees(&app, &isp, "issuing").await;

    // Two months of money: the first invoice is paid, the rest waits in the wallet.
    let paid = pay(&app, &isp, customer, 232_000).await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    let payment_id = paid.body["id"].as_str().unwrap().to_string();
    let b = agrees(&app, &isp, "first payment").await;
    assert_eq!((b.wallets, b.revenue, b.tax), (116_000, 100_000, 16_000));

    // The clock renews from the wallet.
    let ran = billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 27 * DAY)
        .await
        .unwrap();
    assert_eq!((ran.invoiced, ran.failed), (1, 0));
    let b = agrees(&app, &isp, "renewal").await;
    assert_eq!((b.wallets, b.revenue, b.tax), (0, 200_000, 32_000));
    assert_eq!(periods(&app, &isp, subscription).await.len(), 2);

    // Refund the renewal that has not started: everything comes back.
    let last = period_id(&app, &isp, subscription, 1).await;
    let refunded = call(
        &app,
        Method::POST,
        &format!("/api/periods/{last}/refund"),
        &isp.owner,
        json!({"reason": "Customer left early", "idempotency_key": unique("r")}),
    )
    .await;
    assert_eq!(refunded.status, StatusCode::CREATED, "{:?}", refunded.body);
    let b = agrees(&app, &isp, "refund").await;
    assert_eq!((b.wallets, b.revenue, b.tax), (116_000, 100_000, 16_000));

    // Reversing the payment unwinds what it paid for, whatever is left.
    let reversed = call(
        &app,
        Method::POST,
        &format!("/api/payments/{payment_id}/reverse"),
        &isp.owner,
        json!({"reason": "Cheque bounced", "idempotency_key": unique("v")}),
    )
    .await;
    assert_eq!(reversed.status, StatusCode::CREATED, "{:?}", reversed.body);
    agrees(&app, &isp, "reversal").await;

    // With nothing paid, a late clock pass suspends the customer, and a
    // payment brings them back.
    billing_clock::run_tenant_at(&app.app_pool, isp.tenant, 90 * DAY)
        .await
        .unwrap();
    agrees(&app, &isp, "late clock").await;
    let again = pay(&app, &isp, customer, 500_000).await;
    assert_eq!(again.status, StatusCode::CREATED, "{:?}", again.body);
    agrees(&app, &isp, "final payment").await;
}
