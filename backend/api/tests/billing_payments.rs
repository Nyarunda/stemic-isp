//! Payments and wallets (Phase 6B-1): permissions, validation, idempotency,
//! concurrent duplicates, the finance limit, never-negative wallets,
//! reconciliation with the journal and isolation between ISPs.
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

fn payment(amount: i64, method: &str, reference: Option<&str>, key: &str) -> Value {
    json!({"amount_minor": amount, "method": method, "external_ref": reference, "idempotency_key": key})
}

async fn balance(app: &TestApp, isp: &Isp, customer: Uuid) -> i64 {
    let reply = app
        .get(&format!("/api/customers/{customer}/wallet"), &isp.support)
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.body["balance_minor"].as_i64().unwrap()
}

#[tokio::test]
async fn recording_a_payment_credits_the_wallet_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let path = format!("/api/customers/{customer}/payments");

    // A new customer has an empty wallet.
    assert_eq!(balance(&app, &isp, customer).await, 0);

    let first = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        payment(150_000, "mpesa", Some("SGH7K2L9QA"), &unique("k")),
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    assert_eq!(first.body["amount_minor"], 150_000);
    assert_eq!(balance(&app, &isp, customer).await, 150_000);

    // The same request again is a replay: the original comes back, nothing
    // is credited twice. (A different key with the same receipt is the same.)
    let key = unique("k");
    let created = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        payment(5_000, "cash", None, &key),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let replay = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        payment(5_000, "cash", None, &key),
    )
    .await;
    assert_eq!(replay.status, StatusCode::OK);
    assert_eq!(replay.body["id"], created.body["id"]);
    let same_receipt = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        payment(150_000, "mpesa", Some("SGH7K2L9QA"), &unique("k")),
    )
    .await;
    assert_eq!(same_receipt.status, StatusCode::OK);
    assert_eq!(same_receipt.body["id"], first.body["id"]);
    assert_eq!(balance(&app, &isp, customer).await, 155_000);

    // A key or receipt reused for a different payment is refused.
    for body in [
        payment(6_000, "cash", None, &key),
        payment(151_000, "mpesa", Some("SGH7K2L9QA"), &unique("k")),
        payment(150_000, "mpesa", Some("SGH7K2L9QA"), &key),
    ] {
        let reply = call(&app, Method::POST, &path, &isp.admin, body).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{:?}", reply.body);
    }
    assert_eq!(balance(&app, &isp, customer).await, 155_000);

    // The history shows both payments, newest first, with running balances.
    let movements = app
        .get(
            &format!("/api/customers/{customer}/wallet/movements"),
            &isp.support,
        )
        .await;
    assert_eq!(movements.status, StatusCode::OK);
    let rows = movements.body.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["balance_after_minor"], 155_000);
    assert_eq!(rows[0]["kind"], "payment");
    assert_eq!(rows[1]["balance_after_minor"], 150_000);
    let listed = app
        .get(
            &format!("/api/payments?customer_id={customer}"),
            &isp.support,
        )
        .await;
    assert_eq!(listed.body.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn payments_are_validated_and_permissioned() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let path = format!("/api/customers/{customer}/payments");

    for (body, label) in [
        (payment(0, "cash", None, &unique("k")), "zero"),
        (payment(-5, "cash", None, &unique("k")), "negative"),
        (
            payment(1_000_000_000_001, "cash", None, &unique("k")),
            "too large",
        ),
        (payment(100, "card", None, &unique("k")), "unknown method"),
        (
            payment(100, "mpesa", None, &unique("k")),
            "mpesa without receipt",
        ),
        (
            payment(100, "bank", Some("   "), &unique("k")),
            "blank reference",
        ),
        (payment(100, "cash", None, ""), "empty key"),
        (
            json!({"amount_minor": 100, "method": "cash", "idempotency_key": unique("k"), "customer_id": customer}),
            "unknown field",
        ),
    ] {
        let reply = call(&app, Method::POST, &path, &isp.admin, body).await;
        assert!(
            matches!(
                reply.status,
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "{label}: {:?}",
            reply.body
        );
    }
    // Money cannot arrive from the future.
    let future = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        json!({"amount_minor": 100, "method": "cash", "idempotency_key": unique("k"),
               "received_at": "2099-01-01T00:00:00Z"}),
    )
    .await;
    assert_eq!(future.status, StatusCode::BAD_REQUEST, "{:?}", future.body);

    // Unknown customer.
    let missing = call(
        &app,
        Method::POST,
        &format!("/api/customers/{}/payments", Uuid::new_v4()),
        &isp.admin,
        payment(100, "cash", None, &unique("k")),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // Read-only roles cannot record; support may read, a viewer may not.
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            &path,
            cookie,
            payment(100, "cash", None, &unique("k")),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        app.get(&format!("/api/customers/{customer}/wallet"), &isp.support)
            .await
            .status,
        StatusCode::OK
    );
    for path in [
        format!("/api/customers/{customer}/wallet"),
        format!("/api/customers/{customer}/wallet/movements"),
        "/api/payments".to_string(),
    ] {
        assert_eq!(
            app.get(&path, &isp.viewer).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(balance(&app, &isp, customer).await, 0);
}

#[tokio::test]
async fn racing_duplicates_credit_the_wallet_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let path = format!("/api/customers/{customer}/payments");
    let key = unique("race");

    let send = || {
        call(
            &app,
            Method::POST,
            &path,
            &isp.admin,
            payment(7_000, "mpesa", Some("RACE000001"), &key),
        )
    };
    let (r1, r2, r3, r4, r5, r6) = tokio::join!(send(), send(), send(), send(), send(), send());
    let replies = [r1, r2, r3, r4, r5, r6];
    let created = replies
        .iter()
        .filter(|r| r.status == StatusCode::CREATED)
        .count();
    let replayed = replies
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    assert_eq!(
        created,
        1,
        "{:?}",
        replies.iter().map(|r| r.status).collect::<Vec<_>>()
    );
    // Anything that lost the race either replayed the winner or was told to retry.
    assert!(replayed + created >= 1);
    for reply in &replies {
        assert!(
            matches!(
                reply.status,
                StatusCode::CREATED | StatusCode::OK | StatusCode::CONFLICT
            ),
            "{:?}",
            reply.body
        );
    }
    assert_eq!(balance(&app, &isp, customer).await, 7_000);
}

#[tokio::test]
async fn adjustments_need_a_reason_an_owner_above_the_limit_and_never_overdraw() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let path = format!("/api/customers/{customer}/wallet/adjustments");
    let pay = format!("/api/customers/{customer}/payments");
    call(
        &app,
        Method::POST,
        &pay,
        &isp.admin,
        payment(10_000, "cash", None, &unique("k")),
    )
    .await;

    // The finance limit defaults to 0: only an owner may adjust. Staff without
    // the permission cannot even ask.
    let denied = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        json!({"amount_minor": 500, "reason": "goodwill credit", "idempotency_key": unique("a")}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{:?}", denied.body);

    // Reason is mandatory; zero is meaningless.
    for body in [
        json!({"amount_minor": 500, "reason": "ok", "idempotency_key": unique("a")}),
        json!({"amount_minor": 0, "reason": "nothing", "idempotency_key": unique("a")}),
    ] {
        let reply = call(&app, Method::POST, &path, &isp.owner, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    }

    let key = unique("a");
    let credit = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        json!({"amount_minor": 2_500, "reason": "goodwill credit", "idempotency_key": key}),
    )
    .await;
    assert_eq!(credit.status, StatusCode::CREATED, "{:?}", credit.body);
    assert_eq!(balance(&app, &isp, customer).await, 12_500);
    let replay = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        json!({"amount_minor": 2_500, "reason": "goodwill credit", "idempotency_key": key}),
    )
    .await;
    assert_eq!(replay.status, StatusCode::OK);
    assert_eq!(replay.body["id"], credit.body["id"]);
    let changed = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        json!({"amount_minor": 2_600, "reason": "goodwill credit", "idempotency_key": key}),
    )
    .await;
    assert_eq!(changed.status, StatusCode::CONFLICT);

    // A debit the wallet cannot cover fails and changes nothing.
    let overdraw = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        json!({"amount_minor": -12_501, "reason": "correction", "idempotency_key": unique("a")}),
    )
    .await;
    assert_eq!(
        overdraw.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        overdraw.body
    );
    assert_eq!(balance(&app, &isp, customer).await, 12_500);
    let debit = call(
        &app,
        Method::POST,
        &path,
        &isp.owner,
        json!({"amount_minor": -12_500, "reason": "correction", "idempotency_key": unique("a")}),
    )
    .await;
    assert_eq!(debit.status, StatusCode::CREATED, "{:?}", debit.body);
    assert_eq!(balance(&app, &isp, customer).await, 0);
}

#[tokio::test]
async fn wallets_reconcile_with_the_journal_and_isolate_isps() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app).await;
    let b = isp(&app).await;
    let customer_a = customer(&app, &a).await;
    for amount in [1_000, 2_000, 3_000] {
        let reply = call(
            &app,
            Method::POST,
            &format!("/api/customers/{customer_a}/payments"),
            &a.admin,
            payment(amount, "bank", Some(&unique("ref")), &unique("k")),
        )
        .await;
        assert_eq!(reply.status, StatusCode::CREATED);
    }

    // Wallet balances equal the "Customer wallets" account in the journal.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(a.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let (wallets, ledger): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT coalesce(sum(balance_minor), 0)::bigint FROM isp.wallets WHERE tenant_id = $1), \
                (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                   JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                  WHERE l.tenant_id = $1 AND x.code = '2100')",
    )
    .bind(a.tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!((wallets, ledger), (6_000, 6_000));
    // The receipt reference is not copied into the audit log.
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 AND action = 'payments.record' \
         AND details::text ILIKE '%ref%'",
    )
    .bind(a.tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
    tx.commit().await.unwrap();

    // The other ISP can neither see nor pay into this customer.
    assert_eq!(
        app.get(&format!("/api/customers/{customer_a}/wallet"), &b.admin)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let foreign = call(
        &app,
        Method::POST,
        &format!("/api/customers/{customer_a}/payments"),
        &b.admin,
        payment(100, "cash", None, &unique("k")),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    let theirs = app.get("/api/payments", &b.admin).await;
    assert_eq!(theirs.body.as_array().unwrap().len(), 0);
}
