//! M-Pesa receipts (Phase 6C, slice 2, part A): storage, verification,
//! allocation, the worker and the staff queue. Receipts here are synthetic:
//! nothing in this file assumes Safaricom's wire format.
#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD};
use http_body_util::BodyExt;
use isp_api::db::{self, Scope};
use isp_api::mpesa_receipts::{self, Ingested, NewReceipt, StatusOutcome, StatusResult};
use isp_api::mpesa_status::{
    self, BoxFuture, DarajaTransport, NotWired, StatusRequest, TransportError,
};
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

const PAYBILL: &str = "123456";
const TILL: &str = "765432";

struct Isp {
    tenant: Uuid,
    owner: String,
    /// A second owner: never set the credentials, so may verify by hand.
    owner2: String,
    admin: String,
    support: String,
    viewer: String,
}

async fn session(app: &TestApp, owner: &str, role: &str) -> String {
    let email = format!("{}@isp.test", unique(role));
    app.invite_member(owner, &email, role).await;
    if role == "owner" {
        app.login_with_mfa(&email, None).await.0
    } else {
        app.login(&email, PASSWORD).await.cookie().unwrap()
    }
}

/// An ISP; with `configured`, M-Pesa is switched on for production.
async fn isp(app: &TestApp, configured: bool) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let isp = Isp {
        tenant,
        owner2: session(app, &owner, "owner").await,
        admin: session(app, &owner, "admin").await,
        support: session(app, &owner, "support").await,
        viewer: session(app, &owner, "viewer").await,
        owner,
    };
    if configured {
        configure(app, &isp).await;
        configure_verification(app, &isp).await;
    }
    isp
}

/// What a status question needs besides the settings: the initiator login and Safaricom's
/// certificate. The worker only asks when both are saved. The certificate here is a stand-in
/// (the fake transport never seals anything), stored the way the route stores it.
async fn configure_verification(app: &TestApp, isp: &Isp) {
    let saved = app
        .call(
            Method::PUT,
            "/api/mpesa/initiator/production",
            Some(&isp.owner),
            Some(json!({"initiator_name": "testapi", "initiator_password": "Init-Pass-9x"})),
        )
        .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{:?}", saved.body);
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    isp_api::secrets_store::put(
        &mut tx,
        &app.state.config.keyring,
        isp.tenant,
        &isp_api::mpesa_sealer::certificate_secret_name("production"),
        b"stand-in certificate",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn configure(app: &TestApp, isp: &Isp) {
    let off = app
        .call(
            Method::PUT,
            "/api/mpesa/settings",
            Some(&isp.owner),
            Some(json!({"environment": "production", "enabled": false,
                "paybill_shortcode": PAYBILL, "till_number": TILL})),
        )
        .await;
    assert_eq!(off.status, StatusCode::OK, "{:?}", off.body);
    let credentials = app
        .call(
            Method::PUT,
            "/api/mpesa/credentials/production",
            Some(&isp.owner),
            Some(
                json!({"consumer_key": "KEY-abc123", "consumer_secret": "SECRET-xyz789",
                "passkey": "PASSKEY-q1w2e3"}),
            ),
        )
        .await;
    assert_eq!(
        credentials.status,
        StatusCode::NO_CONTENT,
        "{:?}",
        credentials.body
    );
    let on = app
        .call(
            Method::PUT,
            "/api/mpesa/settings",
            Some(&isp.owner),
            Some(json!({"environment": "production", "enabled": true,
                "paybill_shortcode": PAYBILL, "till_number": TILL})),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
}

struct Customer {
    id: Uuid,
    account: String,
}

async fn customer(app: &TestApp, isp: &Isp) -> Customer {
    let phone = format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999);
    let reply = app
        .post(
            "/api/customers",
            Some(&isp.admin),
            json!({"name": "Wanjiku", "phone": phone, "email": null, "site": "Ruaka", "notes": ""}),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    Customer {
        id: reply.body["id"].as_str().unwrap().parse().unwrap(),
        account: reply.body["account_number"].as_str().unwrap().to_string(),
    }
}

async fn balance(app: &TestApp, isp: &Isp, customer: &Customer) -> i64 {
    let reply = app
        .get(
            &format!("/api/customers/{}/wallet", customer.id),
            &isp.support,
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.body["balance_minor"].as_i64().unwrap()
}

fn worker(tenant: Uuid) -> Scope {
    Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    }
}

async fn count(app: &TestApp, tenant: Uuid, sql: &str) -> i64 {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(tenant))
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar(sql)
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    n
}

async fn payments(app: &TestApp, tenant: Uuid) -> i64 {
    count(
        app,
        tenant,
        "SELECT count(*) FROM isp.payments WHERE tenant_id = $1 AND method = 'mpesa'",
    )
    .await
}

async fn journal_entries(app: &TestApp, tenant: Uuid) -> i64 {
    count(
        app,
        tenant,
        "SELECT count(*) FROM isp.journal_entries WHERE tenant_id = $1",
    )
    .await
}

struct Receipt {
    id: Uuid,
    trans_id: String,
    amount: i64,
    shortcode: String,
    environment: String,
}

fn new_receipt(
    environment: &str,
    shortcode: &str,
    amount: i64,
    bill_ref: Option<&str>,
) -> NewReceipt {
    let mut hash = [0u8; 32];
    hash[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    NewReceipt {
        environment: environment.into(),
        shortcode: shortcode.into(),
        trans_id: format!(
            "T{}",
            &Uuid::new_v4().simple().to_string().to_uppercase()[..9]
        ),
        trans_time: OffsetDateTime::now_utc() - Duration::minutes(1),
        amount_minor: amount,
        bill_ref: bill_ref.map(str::to_string),
        msisdn_hint: None,
        payload_sha256: hash,
    }
}

async fn ingest(app: &TestApp, tenant: Uuid, receipt: &NewReceipt) -> Ingested {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(tenant))
        .await
        .unwrap();
    let outcome = mpesa_receipts::ingest(&mut tx, tenant, receipt)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    outcome
}

async fn store(
    app: &TestApp,
    isp: &Isp,
    environment: &str,
    shortcode: &str,
    amount: i64,
    bill_ref: Option<&str>,
) -> Receipt {
    let receipt = new_receipt(environment, shortcode, amount, bill_ref);
    let Ingested::Stored(id) = ingest(app, isp.tenant, &receipt).await else {
        panic!("expected a new receipt");
    };
    Receipt {
        id,
        trans_id: receipt.trans_id,
        amount,
        shortcode: shortcode.into(),
        environment: environment.into(),
    }
}

fn good_status(isp: &Isp, receipt: &Receipt) -> StatusResult {
    StatusResult {
        tenant_id: isp.tenant,
        environment: receipt.environment.clone(),
        receipt_no: receipt.trans_id.clone(),
        amount_minor: receipt.amount,
        shortcode: receipt.shortcode.clone(),
        success: true,
    }
}

async fn apply_status(
    app: &TestApp,
    isp: &Isp,
    receipt: &Receipt,
    result: &StatusResult,
) -> StatusOutcome {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let outcome = mpesa_receipts::apply_status_result(&mut tx, isp.tenant, receipt.id, result)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    outcome
}

async fn verified(app: &TestApp, isp: &Isp, receipt: &Receipt) {
    let outcome = apply_status(app, isp, receipt, &good_status(isp, receipt)).await;
    assert_eq!(outcome, StatusOutcome::Verified);
}

/// (verification, allocation, hold_reason, attempts, last_error)
async fn state_of(
    app: &TestApp,
    isp: &Isp,
    receipt: &Receipt,
) -> (String, String, Option<String>, i32, Option<String>) {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let row = sqlx::query_as(
        "SELECT verification, allocation, hold_reason, attempts, last_error \
           FROM isp.mpesa_receipts WHERE tenant_id = $1 AND id = $2",
    )
    .bind(isp.tenant)
    .bind(receipt.id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    row
}

async fn make_due(app: &TestApp, isp: &Isp, receipt: &Receipt) {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET next_attempt_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(isp.tenant)
    .bind(receipt.id)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// Runs worker passes until the receipt leaves "unmatched" or `rounds` pass.
/// Other tests share the database, so one pass may serve other ISPs first.
async fn work_until_settled(app: &TestApp, isp: &Isp, receipt: &Receipt, rounds: usize) {
    for _ in 0..rounds {
        make_due(app, isp, receipt).await;
        mpesa_receipts::run_once(&app.state).await.unwrap();
        if state_of(app, isp, receipt).await.1 != "unmatched" {
            return;
        }
    }
}

async fn assign(
    app: &TestApp,
    cookie: &str,
    receipt: &Receipt,
    customer: &Customer,
) -> common::Reply {
    app.post(
        &format!("/api/mpesa/receipts/{}/assign", receipt.id),
        Some(cookie),
        json!({"customer_id": customer.id, "reason": "Customer confirmed by phone"}),
    )
    .await
}

async fn staff_verify(app: &TestApp, cookie: &str, receipt: &Receipt) -> common::Reply {
    app.post(
        &format!("/api/mpesa/receipts/{}/verify", receipt.id),
        Some(cookie),
        json!({"evidence": "M-Pesa statement line 14, downloaded from the portal",
               "reason": "Callback received; status query unavailable"}),
    )
    .await
}

// ---------------------------------------------------------------------------

#[tokio::test]
async fn paybill_receipts_are_matched_by_account_number_and_credit_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    // The customer typed spaces into the account number.
    let typed = format!("{} {}", &customer.account[..3], &customer.account[3..]);
    let receipt = store(&app, &isp, "production", PAYBILL, 250_000, Some(&typed)).await;
    verified(&app, &isp, &receipt).await;

    work_until_settled(&app, &isp, &receipt, 5).await;

    let state = state_of(&app, &isp, &receipt).await;
    assert_eq!(
        (state.0.as_str(), state.1.as_str()),
        ("verified", "matched")
    );
    assert_eq!(payments(&app, isp.tenant).await, 1);
    assert_eq!(balance(&app, &isp, &customer).await, 250_000);
    let detail = app
        .get(&format!("/api/mpesa/receipts/{}", receipt.id), &isp.support)
        .await;
    assert_eq!(detail.status, StatusCode::OK, "{:?}", detail.body);
    assert_eq!(detail.body["receipt"]["customer_id"], json!(customer.id));
    let actions: Vec<&str> = detail.body["trail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["action"].as_str().unwrap())
        .collect();
    assert!(actions.contains(&"mpesa.receipt.verify"), "{actions:?}");
    assert!(actions.contains(&"mpesa.receipt.allocate"), "{actions:?}");
}

#[tokio::test]
async fn concurrent_workers_cannot_allocate_one_receipt_twice() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        120_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &receipt).await;

    for _ in 0..5 {
        make_due(&app, &isp, &receipt).await;
        let (a, b, c) = tokio::join!(
            mpesa_receipts::run_once(&app.state),
            mpesa_receipts::run_once(&app.state),
            mpesa_receipts::run_once(&app.state),
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
        if state_of(&app, &isp, &receipt).await.1 == "matched" {
            break;
        }
    }
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "matched");
    assert_eq!(payments(&app, isp.tenant).await, 1);
    assert_eq!(balance(&app, &isp, &customer).await, 120_000);

    // Staff racing each other on another receipt also pay once.
    let second = store(&app, &isp, "production", PAYBILL, 80_000, None).await;
    verified(&app, &isp, &second).await;
    let (x, y, z) = tokio::join!(
        assign(&app, &isp.admin, &second, &customer),
        assign(&app, &isp.admin, &second, &customer),
        assign(&app, &isp.owner, &second, &customer),
    );
    for reply in [&x, &y, &z] {
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    }
    let fresh = [&x, &y, &z]
        .iter()
        .filter(|reply| reply.body["already"] == json!(false))
        .count();
    assert_eq!(fresh, 1, "exactly one request creates the payment");
    assert_eq!(payments(&app, isp.tenant).await, 2);
    assert_eq!(balance(&app, &isp, &customer).await, 200_000);
}

#[tokio::test]
async fn duplicate_receipts_cannot_create_more_payments() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let mut again = new_receipt("production", PAYBILL, 50_000, Some(&customer.account));
    let first = ingest(&app, isp.tenant, &again).await;
    let Ingested::Stored(id) = first else {
        panic!("first sighting is stored");
    };
    // The same receipt delivered again, even with a different payload hash.
    again.payload_sha256[31] ^= 1;
    assert_eq!(
        ingest(&app, isp.tenant, &again).await,
        Ingested::Duplicate(id)
    );
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1"
        )
        .await,
        1
    );

    let receipt = Receipt {
        id,
        trans_id: again.trans_id.clone(),
        amount: 50_000,
        shortcode: PAYBILL.into(),
        environment: "production".into(),
    };
    verified(&app, &isp, &receipt).await;
    let one = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(one.status, StatusCode::OK, "{:?}", one.body);
    let two = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(two.status, StatusCode::OK, "{:?}", two.body);
    assert_eq!(two.body["already"], json!(true));
    assert_eq!(payments(&app, isp.tenant).await, 1);
    assert_eq!(balance(&app, &isp, &customer).await, 50_000);
    // After allocation the receipt is still a duplicate, never a second payment.
    assert_eq!(
        ingest(&app, isp.tenant, &again).await,
        Ingested::Duplicate(id)
    );
    assert_eq!(payments(&app, isp.tenant).await, 1);
}

#[tokio::test]
async fn conflicting_receipts_are_quarantined_and_never_overwrite() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let original = new_receipt("production", PAYBILL, 10_000, Some("1234567"));
    let Ingested::Stored(id) = ingest(&app, isp.tenant, &original).await else {
        panic!("stored");
    };

    let mut other = original.clone();
    other.amount_minor = 99_900;
    other.payload_sha256[0] ^= 0xff;
    let outcome = ingest(&app, isp.tenant, &other).await;
    let Ingested::Conflict { receipt_id, .. } = outcome else {
        panic!("expected a conflict, got {outcome:?}");
    };
    assert_eq!(receipt_id, id);
    // The same disagreement again is one quarantine row with a higher count.
    ingest(&app, isp.tenant, &other).await;

    let detail = app
        .get(&format!("/api/mpesa/receipts/{id}"), &isp.support)
        .await;
    assert_eq!(detail.body["receipt"]["amount_minor"], json!(10_000));
    let conflicts = app.get("/api/mpesa/conflicts", &isp.support).await;
    assert_eq!(conflicts.status, StatusCode::OK, "{:?}", conflicts.body);
    let rows = conflicts.body.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["seen_count"], json!(2));
    assert_eq!(rows[0]["incoming_amount_minor"], json!(99_900));
    assert_eq!(rows[0]["state"], "open");
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_alerts WHERE tenant_id = $1 \
              AND kind = 'receipt_conflict'"
        )
        .await,
        1,
        "one alert, however often the conflict repeats"
    );

    // The database refuses to change what a receipt says.
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let edit = sqlx::query("UPDATE isp.mpesa_receipts SET amount_minor = 1 WHERE tenant_id = $1")
        .bind(isp.tenant)
        .execute(&mut *tx)
        .await;
    assert!(edit.is_err(), "amount is immutable");
    drop(tx);
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let delete = sqlx::query("DELETE FROM isp.mpesa_receipts WHERE tenant_id = $1")
        .bind(isp.tenant)
        .execute(&mut *tx)
        .await;
    assert!(delete.is_err(), "receipts are never deleted");
    drop(tx);

    // Only a verifier resolves it; the receipt is untouched either way.
    let admin = app
        .post(
            &format!(
                "/api/mpesa/conflicts/{}/resolve",
                rows[0]["id"].as_str().unwrap()
            ),
            Some(&isp.admin),
            json!({"reason": "Checked the statement"}),
        )
        .await;
    assert_eq!(admin.status, StatusCode::FORBIDDEN, "{:?}", admin.body);
    let resolved = app
        .post(
            &format!(
                "/api/mpesa/conflicts/{}/resolve",
                rows[0]["id"].as_str().unwrap()
            ),
            Some(&isp.owner2),
            json!({"reason": "Statement shows the original amount"}),
        )
        .await;
    assert_eq!(resolved.status, StatusCode::OK, "{:?}", resolved.body);
    let detail = app
        .get(&format!("/api/mpesa/receipts/{id}"), &isp.support)
        .await;
    assert_eq!(detail.body["receipt"]["amount_minor"], json!(10_000));
}

#[tokio::test]
async fn unverified_receipts_cannot_credit_wallets() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        70_000,
        Some(&customer.account),
    )
    .await;

    let refused = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    for _ in 0..2 {
        make_due(&app, &isp, &receipt).await;
        mpesa_receipts::run_once(&app.state).await.unwrap();
    }
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "unmatched");
    assert_eq!(payments(&app, isp.tenant).await, 0);
    assert_eq!(balance(&app, &isp, &customer).await, 0);

    // Even straight SQL cannot mark an unverified receipt matched.
    let recorded = app
        .post(
            &format!("/api/customers/{}/payments", customer.id),
            Some(&isp.admin),
            json!({"amount_minor": 70_000, "method": "mpesa",
                   "external_ref": receipt.trans_id, "idempotency_key": unique("hand")}),
        )
        .await;
    assert_eq!(recorded.status, StatusCode::CREATED, "{:?}", recorded.body);
    let payment: Uuid = recorded.body["id"].as_str().unwrap().parse().unwrap();
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let forced = sqlx::query(
        "UPDATE isp.mpesa_receipts SET allocation = 'matched', customer_id = $3, \
             payment_id = $4, matched_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(isp.tenant)
    .bind(receipt.id)
    .bind(customer.id)
    .bind(payment)
    .execute(&mut *tx)
    .await;
    assert!(forced.is_err(), "matched needs verified");
}

#[tokio::test]
async fn sandbox_receipts_never_reach_the_journal() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "sandbox",
        PAYBILL,
        90_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &receipt).await;
    let entries = journal_entries(&app, isp.tenant).await;

    let assigned = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(
        assigned.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        assigned.body
    );
    let by_hand = staff_verify(&app, &isp.owner2, &receipt).await;
    assert_eq!(
        by_hand.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        by_hand.body
    );

    // The dry run notes who it would have gone to, and nothing else.
    work_until_settled(&app, &isp, &receipt, 3).await;
    let simulated: Option<Uuid> = {
        let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
            .await
            .unwrap();
        let value = sqlx::query_scalar(
            "SELECT simulated_customer_id FROM isp.mpesa_receipts WHERE tenant_id = $1 AND id = $2",
        )
        .bind(isp.tenant)
        .bind(receipt.id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        value
    };
    assert_eq!(simulated, Some(customer.id));
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "unmatched");
    assert_eq!(payments(&app, isp.tenant).await, 0);
    assert_eq!(journal_entries(&app, isp.tenant).await, entries);
    assert_eq!(balance(&app, &isp, &customer).await, 0);

    // The database refuses a payment link on a sandbox receipt.
    let recorded = app
        .post(
            &format!("/api/customers/{}/payments", customer.id),
            Some(&isp.admin),
            json!({"amount_minor": 90_000, "method": "mpesa",
                   "external_ref": receipt.trans_id, "idempotency_key": unique("hand")}),
        )
        .await;
    assert_eq!(recorded.status, StatusCode::CREATED, "{:?}", recorded.body);
    let payment: Uuid = recorded.body["id"].as_str().unwrap().parse().unwrap();
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let forced = sqlx::query(
        "UPDATE isp.mpesa_receipts SET allocation = 'matched', customer_id = $3, \
             payment_id = $4, matched_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(isp.tenant)
    .bind(receipt.id)
    .bind(customer.id)
    .bind(payment)
    .execute(&mut *tx)
    .await;
    assert!(forced.is_err(), "sandbox receipts never carry a payment");
}

#[tokio::test]
async fn other_isps_cannot_see_or_allocate_a_receipt() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app, true).await;
    let b = isp(&app, true).await;
    let customer_a = customer(&app, &a).await;
    let customer_b = customer(&app, &b).await;
    let receipt_a = store(&app, &a, "production", PAYBILL, 30_000, None).await;
    verified(&app, &a, &receipt_a).await;
    let receipt_b = store(&app, &b, "production", PAYBILL, 40_000, None).await;
    verified(&app, &b, &receipt_b).await;

    let seen = app
        .get(&format!("/api/mpesa/receipts/{}", receipt_a.id), &b.admin)
        .await;
    assert_eq!(seen.status, StatusCode::NOT_FOUND, "{:?}", seen.body);
    let list = app.get("/api/mpesa/receipts", &b.admin).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let ids: Vec<&str> = list.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![receipt_b.id.to_string()]);

    // Neither another ISP's receipt nor another ISP's customer can be used.
    let foreign_receipt = assign(&app, &b.admin, &receipt_a, &customer_b).await;
    assert_eq!(
        foreign_receipt.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        foreign_receipt.body
    );
    let foreign_customer = assign(&app, &b.admin, &receipt_b, &customer_a).await;
    assert_eq!(
        foreign_customer.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        foreign_customer.body
    );
    assert_eq!(payments(&app, a.tenant).await, 0);
    assert_eq!(payments(&app, b.tenant).await, 0);
    assert_eq!(state_of(&app, &b, &receipt_b).await.1, "unmatched");
}

#[tokio::test]
async fn unauthorized_staff_cannot_verify_or_allocate() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(&app, &isp, "production", PAYBILL, 20_000, None).await;

    // An admin can record payments, but verifying is a separate permission.
    assert_eq!(
        staff_verify(&app, &isp.admin, &receipt).await.status,
        StatusCode::FORBIDDEN
    );
    verified(&app, &isp, &receipt).await;
    for cookie in [&isp.support, &isp.viewer] {
        let reply = assign(&app, cookie, &receipt, &customer).await;
        assert!(
            reply.status == StatusCode::FORBIDDEN,
            "{:?} {:?}",
            reply.status,
            reply.body
        );
        for action in ["hold", "release", "dismiss"] {
            let reply = app
                .post(
                    &format!("/api/mpesa/receipts/{}/{action}", receipt.id),
                    Some(cookie),
                    json!({"reason": "trying my luck"}),
                )
                .await;
            assert_eq!(
                reply.status,
                StatusCode::FORBIDDEN,
                "{action}: {:?}",
                reply.body
            );
        }
    }
    // Reading needs billing.read: support has it, a viewer does not.
    assert_eq!(
        app.get("/api/mpesa/receipts", &isp.support).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/mpesa/receipts", &isp.viewer).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "unmatched");
    assert_eq!(payments(&app, isp.tenant).await, 0);
}

#[tokio::test]
async fn separation_of_duties_cannot_be_bypassed() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(&app, &isp, "production", PAYBILL, 45_000, None).await;

    // Whoever set the M-Pesa credentials cannot verify a receipt.
    let recorder = staff_verify(&app, &isp.owner, &receipt).await;
    assert_eq!(recorder.status, StatusCode::CONFLICT, "{:?}", recorder.body);
    assert_eq!(state_of(&app, &isp, &receipt).await.0, "pending");

    // Evidence and a reason are mandatory.
    let thin = app
        .post(
            &format!("/api/mpesa/receipts/{}/verify", receipt.id),
            Some(&isp.owner2),
            json!({"evidence": "", "reason": "Looked fine to me"}),
        )
        .await;
    assert_eq!(thin.status, StatusCode::BAD_REQUEST, "{:?}", thin.body);
    let no_reason = app
        .post(
            &format!("/api/mpesa/receipts/{}/verify", receipt.id),
            Some(&isp.owner2),
            json!({"evidence": "Statement line 4", "reason": "  "}),
        )
        .await;
    assert_eq!(
        no_reason.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        no_reason.body
    );

    // A different verifier with evidence succeeds, once.
    let done = staff_verify(&app, &isp.owner2, &receipt).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(
        staff_verify(&app, &isp.owner2, &receipt).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(state_of(&app, &isp, &receipt).await.0, "verified");

    // The verifier cannot also assign it. Someone else can.
    let same_person = assign(&app, &isp.owner2, &receipt, &customer).await;
    assert_eq!(
        same_person.status,
        StatusCode::CONFLICT,
        "{:?}",
        same_person.body
    );
    assert_eq!(payments(&app, isp.tenant).await, 0);
    let other = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(other.status, StatusCode::OK, "{:?}", other.body);
    assert_eq!(balance(&app, &isp, &customer).await, 45_000);
}

#[tokio::test]
async fn an_interrupted_allocation_rolls_back_completely() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(&app, &isp, "production", PAYBILL, 66_000, None).await;
    verified(&app, &isp, &receipt).await;
    let entries = journal_entries(&app, isp.tenant).await;

    // Allocate, then lose the transaction before commit.
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let outcome = mpesa_receipts::allocate(
        &mut tx,
        &app.state,
        isp.tenant,
        receipt.id,
        customer.id,
        mpesa_receipts::Actor::default(),
        None,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, mpesa_receipts::Allocated::Matched { .. }));
    tx.rollback().await.unwrap();

    assert_eq!(state_of(&app, &isp, &receipt).await.1, "unmatched");
    assert_eq!(payments(&app, isp.tenant).await, 0);
    assert_eq!(journal_entries(&app, isp.tenant).await, entries);
    assert_eq!(balance(&app, &isp, &customer).await, 0);

    // The retry then completes exactly once.
    let done = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(payments(&app, isp.tenant).await, 1);
    assert_eq!(balance(&app, &isp, &customer).await, 66_000);
}

#[tokio::test]
async fn a_failed_reconciliation_resumes_safely_and_parks_after_too_many_tries() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        33_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &receipt).await;
    let entries = journal_entries(&app, isp.tenant).await;

    // Make payments fail for this ISP only.
    let name = format!("t{}", isp.tenant.simple());
    for sql in [
        format!(
            "CREATE FUNCTION isp.{name}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF NEW.tenant_id = '{}' THEN RAISE EXCEPTION 'blocked for test'; END IF; \
             RETURN NEW; END $$",
            isp.tenant
        ),
        format!(
            "CREATE TRIGGER {name} BEFORE INSERT ON isp.payments \
             FOR EACH ROW EXECUTE FUNCTION isp.{name}()"
        ),
    ] {
        sqlx::query(&sql).execute(&app.migrator_pool).await.unwrap();
    }

    // Other tests share the database and run their own passes, which may take
    // this receipt first; so look at the receipt, not at one pass's report.
    let mut state = state_of(&app, &isp, &receipt).await;
    for _ in 0..10 {
        if state.3 >= 1 {
            break;
        }
        make_due(&app, &isp, &receipt).await;
        mpesa_receipts::run_once(&app.state).await.unwrap();
        state = state_of(&app, &isp, &receipt).await;
    }
    assert_eq!(state.1, "unmatched");
    assert!(state.3 >= 1, "an attempt was counted");
    assert_eq!(state.4.as_deref(), Some("allocation_failed"));
    assert_eq!(payments(&app, isp.tenant).await, 0);
    assert_eq!(journal_entries(&app, isp.tenant).await, entries);
    assert_eq!(balance(&app, &isp, &customer).await, 0);

    // The fault clears; the next pass picks up where it was and pays once.
    sqlx::query(&format!("DROP TRIGGER {name} ON isp.payments"))
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    sqlx::query(&format!("DROP FUNCTION isp.{name}()"))
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    work_until_settled(&app, &isp, &receipt, 5).await;
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "matched");
    assert_eq!(payments(&app, isp.tenant).await, 1);
    assert_eq!(balance(&app, &isp, &customer).await, 33_000);

    // A receipt that keeps failing is parked for staff, with one alert.
    let stubborn = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        11_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &stubborn).await;
    let name2 = format!("u{}", isp.tenant.simple());
    for sql in [
        format!(
            "CREATE FUNCTION isp.{name2}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF NEW.tenant_id = '{}' THEN RAISE EXCEPTION 'blocked for test'; END IF; \
             RETURN NEW; END $$",
            isp.tenant
        ),
        format!(
            "CREATE TRIGGER {name2} BEFORE INSERT ON isp.payments \
             FOR EACH ROW EXECUTE FUNCTION isp.{name2}()"
        ),
    ] {
        sqlx::query(&sql).execute(&app.migrator_pool).await.unwrap();
    }
    {
        let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
            .await
            .unwrap();
        sqlx::query("UPDATE isp.mpesa_receipts SET attempts = $3 WHERE tenant_id = $1 AND id = $2")
            .bind(isp.tenant)
            .bind(stubborn.id)
            .bind(mpesa_receipts::MAX_ATTEMPTS - 1)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let mut parked = state_of(&app, &isp, &stubborn).await;
    for _ in 0..10 {
        if parked.1 == "held" {
            break;
        }
        make_due(&app, &isp, &stubborn).await;
        mpesa_receipts::run_once(&app.state).await.unwrap();
        parked = state_of(&app, &isp, &stubborn).await;
    }
    assert_eq!(parked.1, "held");
    assert_eq!(parked.2.as_deref(), Some("retries_exhausted"));
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_alerts WHERE tenant_id = $1 \
              AND kind = 'retries_exhausted'"
        )
        .await,
        1
    );
    sqlx::query(&format!("DROP TRIGGER {name2} ON isp.payments"))
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    sqlx::query(&format!("DROP FUNCTION isp.{name2}()"))
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    // Staff can release it once the fault is gone, and it then allocates.
    let released = app
        .post(
            &format!("/api/mpesa/receipts/{}/release", stubborn.id),
            Some(&isp.admin),
            json!({"reason": "Database fault cleared"}),
        )
        .await;
    assert_eq!(released.status, StatusCode::OK, "{:?}", released.body);
    work_until_settled(&app, &isp, &stubborn, 5).await;
    assert_eq!(state_of(&app, &isp, &stubborn).await.1, "matched");
    assert_eq!(payments(&app, isp.tenant).await, 2);
}

#[tokio::test]
async fn missing_configuration_cannot_enable_production_processing() {
    let Some(app) = common::setup().await else {
        return;
    };
    // M-Pesa never configured for this ISP.
    let isp = isp(&app, false).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        15_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &receipt).await;

    work_until_settled(&app, &isp, &receipt, 3).await;
    let state = state_of(&app, &isp, &receipt).await;
    assert_eq!(state.1, "held");
    assert_eq!(state.2.as_deref(), Some("integration_disabled"));
    assert_eq!(payments(&app, isp.tenant).await, 0);

    // Staff cannot push it through either, and cannot release it into a void.
    let held_assign = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(
        held_assign.status,
        StatusCode::CONFLICT,
        "{:?}",
        held_assign.body
    );
    let released = app
        .post(
            &format!("/api/mpesa/receipts/{}/release", receipt.id),
            Some(&isp.admin),
            json!({"reason": "Trying to release it"}),
        )
        .await;
    assert_eq!(released.status, StatusCode::OK, "{:?}", released.body);
    let still = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(still.status, StatusCode::CONFLICT, "{:?}", still.body);
    assert_eq!(payments(&app, isp.tenant).await, 0);

    // Switching on without credentials is refused, so configuration is the gate.
    let on = app
        .call(
            Method::PUT,
            "/api/mpesa/settings",
            Some(&isp.owner),
            Some(json!({"environment": "production", "enabled": true,
                "paybill_shortcode": PAYBILL, "till_number": null})),
        )
        .await;
    assert!(!on.status.is_success(), "{:?}", on.body);

    // A receipt for a shortcode that is not this ISP's is not processed even
    // when M-Pesa is on.
    let configured = isp_configured_other_shortcode(&app).await;
    let foreign = store(&app, &configured, "production", "999999", 5_000, None).await;
    verified(&app, &configured, &foreign).await;
    let customer = self::customer(&app, &configured).await;
    let refused = assign(&app, &configured.admin, &foreign, &customer).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
}

async fn isp_configured_other_shortcode(app: &TestApp) -> Isp {
    isp(app, true).await
}

#[tokio::test]
async fn till_receipts_are_matched_by_a_person_never_automatically() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    // Even with the account number in the reference, a Till is not matched by the worker.
    let receipt = store(
        &app,
        &isp,
        "production",
        TILL,
        28_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &receipt).await;
    work_until_settled(&app, &isp, &receipt, 3).await;
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "unmatched");
    assert_eq!(payments(&app, isp.tenant).await, 0);

    let done = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(balance(&app, &isp, &customer).await, 28_000);
}

#[tokio::test]
async fn a_status_answer_must_establish_all_five_facts() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;

    type Tweak = fn(&mut StatusResult);
    let tweaks: [(&str, Tweak); 6] = [
        ("amount", |r| r.amount_minor += 100),
        ("shortcode", |r| r.shortcode = "999999".into()),
        ("reference", |r| r.receipt_no = "ZZZZZZZZZZ".into()),
        ("unsuccessful", |r| r.success = false),
        ("environment", |r| r.environment = "sandbox".into()),
        ("isp", |r| r.tenant_id = Uuid::new_v4()),
    ];
    for (what, tweak) in tweaks {
        let receipt = store(
            &app,
            &isp,
            "production",
            PAYBILL,
            12_000,
            Some(&customer.account),
        )
        .await;
        let mut result = good_status(&isp, &receipt);
        tweak(&mut result);
        let outcome = apply_status(&app, &isp, &receipt, &result).await;
        assert_eq!(outcome, StatusOutcome::Failed, "{what}");
        let state = state_of(&app, &isp, &receipt).await;
        assert_eq!(state.0, "failed", "{what}");
        assert_eq!(state.1, "held", "{what}");
        // The worker leaves it alone and staff cannot allocate it.
        make_due(&app, &isp, &receipt).await;
        mpesa_receipts::run_once(&app.state).await.unwrap();
        let refused = assign(&app, &isp.admin, &receipt, &customer).await;
        assert_eq!(
            refused.status,
            StatusCode::CONFLICT,
            "{what}: {:?}",
            refused.body
        );
        // A held receipt whose verification failed cannot just be released.
        let released = app
            .post(
                &format!("/api/mpesa/receipts/{}/release", receipt.id),
                Some(&isp.admin),
                json!({"reason": "Releasing without evidence"}),
            )
            .await;
        assert_eq!(
            released.status,
            StatusCode::CONFLICT,
            "{what}: {:?}",
            released.body
        );
    }
    assert_eq!(payments(&app, isp.tenant).await, 0);
    assert_eq!(balance(&app, &isp, &customer).await, 0);
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_alerts WHERE tenant_id = $1 \
              AND kind = 'verification_failed'"
        )
        .await,
        6
    );

    // The right answer verifies, and repeating it changes nothing.
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        12_000,
        Some(&customer.account),
    )
    .await;
    let good = good_status(&isp, &receipt);
    assert_eq!(
        apply_status(&app, &isp, &receipt, &good).await,
        StatusOutcome::Verified
    );
    assert_eq!(
        apply_status(&app, &isp, &receipt, &good).await,
        StatusOutcome::AlreadyVerified
    );
}

#[tokio::test]
async fn a_failed_receipt_can_be_verified_by_a_person_then_released_and_allocated() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        19_000,
        Some(&customer.account),
    )
    .await;
    let mut result = good_status(&isp, &receipt);
    result.amount_minor = 1_000;
    assert_eq!(
        apply_status(&app, &isp, &receipt, &result).await,
        StatusOutcome::Failed
    );

    let done = staff_verify(&app, &isp.owner2, &receipt).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(state_of(&app, &isp, &receipt).await.0, "verified");
    let released = app
        .post(
            &format!("/api/mpesa/receipts/{}/release", receipt.id),
            Some(&isp.admin),
            json!({"reason": "Verified against the statement"}),
        )
        .await;
    assert_eq!(released.status, StatusCode::OK, "{:?}", released.body);
    work_until_settled(&app, &isp, &receipt, 5).await;
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "matched");
    assert_eq!(balance(&app, &isp, &customer).await, 19_000);
}

#[tokio::test]
async fn hold_and_dismiss_never_move_money_and_keep_the_row() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(&app, &isp, "production", PAYBILL, 9_000, None).await;
    verified(&app, &isp, &receipt).await;

    let short = app
        .post(
            &format!("/api/mpesa/receipts/{}/hold", receipt.id),
            Some(&isp.admin),
            json!({"reason": "x"}),
        )
        .await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST, "{:?}", short.body);
    let held = app
        .post(
            &format!("/api/mpesa/receipts/{}/hold", receipt.id),
            Some(&isp.admin),
            json!({"reason": "Waiting for the customer to call"}),
        )
        .await;
    assert_eq!(held.status, StatusCode::OK, "{:?}", held.body);
    assert_eq!(
        assign(&app, &isp.admin, &receipt, &customer).await.status,
        StatusCode::CONFLICT,
        "a held receipt must be released first"
    );
    let dismissed = app
        .post(
            &format!("/api/mpesa/receipts/{}/dismiss", receipt.id),
            Some(&isp.admin),
            json!({"reason": "Paid to the wrong business, customer notified"}),
        )
        .await;
    assert_eq!(dismissed.status, StatusCode::OK, "{:?}", dismissed.body);
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "dismissed");
    assert_eq!(payments(&app, isp.tenant).await, 0);
    // A dismissed receipt is history: it cannot be reopened or allocated.
    assert_eq!(
        assign(&app, &isp.admin, &receipt, &customer).await.status,
        StatusCode::CONFLICT
    );
    let list = app
        .get("/api/mpesa/receipts?state=dismissed", &isp.support)
        .await;
    assert_eq!(list.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(list.body["total"], 1);
    let bad_filter = app
        .get("/api/mpesa/receipts?state=nonsense", &isp.support)
        .await;
    assert_eq!(bad_filter.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn reconciliation_totals_agree_with_the_journal() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let receipt = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        410_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &receipt).await;

    let before: Value = app
        .get("/api/mpesa/reconciliation", &isp.support)
        .await
        .body;
    assert_eq!(before["verified_unallocated"], json!(1), "{before:?}");
    assert!(before["exceptions"]
        .as_array()
        .unwrap()
        .contains(&json!("verified_receipts_unallocated")));

    let done = assign(&app, &isp.admin, &receipt, &customer).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    let after: Value = app
        .get("/api/mpesa/reconciliation", &isp.support)
        .await
        .body;
    assert_eq!(after["matched_minor"], json!(410_000), "{after:?}");
    assert_eq!(after["payments_minor"], json!(410_000));
    assert_eq!(after["journal_1020_minor"], json!(410_000));
    assert_eq!(after["verified_unallocated"], json!(0));
    assert!(
        after["exceptions"].as_array().unwrap().is_empty(),
        "{after:?}"
    );

    let bad = app
        .get("/api/mpesa/reconciliation?from=yesterday", &isp.support)
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_owner_is_texted_once_an_hour_about_a_conflict() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let settings = |phone: &str| {
        json!({"environment": "production", "enabled": true, "paybill_shortcode": PAYBILL,
               "till_number": TILL, "alert_phone": phone})
    };
    let bad = app
        .call(
            Method::PUT,
            "/api/mpesa/settings",
            Some(&isp.owner),
            Some(settings("12345")),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.body);
    let set = app
        .call(
            Method::PUT,
            "/api/mpesa/settings",
            Some(&isp.owner),
            Some(settings("0712345678")),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    assert_eq!(set.body["alert_phone"], "+254712345678");

    let original = new_receipt("production", PAYBILL, 10_000, Some("1234567"));
    ingest(&app, isp.tenant, &original).await;
    let mut other = original.clone();
    other.amount_minor = 20_000;
    other.payload_sha256[0] ^= 0xff;
    ingest(&app, isp.tenant, &other).await;
    let mut again = other.clone();
    again.payload_sha256[1] ^= 0xff;
    ingest(&app, isp.tenant, &again).await;
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.sms_notices WHERE tenant_id = $1 AND kind = 'mpesa_alert' \
               AND phone = '+254712345678'"
        )
        .await,
        1,
        "one text per kind and reference per hour"
    );
    // Test binaries share one database; leave no queued notice for the next one.
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE isp.sms_notices SET state = 'skipped', last_error = 'test' \
          WHERE tenant_id = $1 AND kind = 'mpesa_alert'",
    )
    .bind(isp.tenant)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn the_receipt_list_pages_searches_and_filters_on_the_server() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let other = isp_configured_other_shortcode(&app).await;

    // 130 receipts, so well past any first page, plus one for another ISP.
    let mut made = Vec::new();
    for n in 0..130i64 {
        let bill_ref = if n == 3 { Some("ACCT-OLDEST") } else { None };
        made.push(store(&app, &isp, "sandbox", PAYBILL, 1_000 + n, bill_ref).await);
    }
    store(&app, &other, "sandbox", PAYBILL, 1_000, Some("ACCT-OLDEST")).await;

    let first = app.get("/api/mpesa/receipts", &isp.support).await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    assert_eq!(first.body["total"], 130);
    assert_eq!(first.body["limit"], 50);
    let page_one: Vec<String> = first.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(page_one.len(), 50);
    // Newest first: the last stored receipt leads.
    assert_eq!(page_one[0], made[129].id.to_string());

    // Walking every page returns each receipt exactly once, in a stable order.
    let mut seen = Vec::new();
    let mut offset = 0;
    loop {
        let page = app
            .get(
                &format!("/api/mpesa/receipts?limit=25&offset={offset}"),
                &isp.support,
            )
            .await;
        let items = page.body["items"].as_array().unwrap();
        if items.is_empty() {
            break;
        }
        seen.extend(items.iter().map(|r| r["id"].as_str().unwrap().to_string()));
        offset += 25;
    }
    assert_eq!(seen.len(), 130);
    let mut unique_ids = seen.clone();
    unique_ids.sort();
    unique_ids.dedup();
    assert_eq!(unique_ids.len(), 130);
    assert_eq!(&seen[..50], &page_one[..]);

    // An old receipt is found by search although it is far beyond the first page.
    let found = app
        .get("/api/mpesa/receipts?search=oldest", &isp.support)
        .await;
    assert_eq!(found.body["total"], 1);
    assert_eq!(found.body["items"][0]["id"], made[3].id.to_string());
    // A wildcard typed by a person is a literal, never "match everything".
    let wildcard = app
        .get("/api/mpesa/receipts?search=%25", &isp.support)
        .await;
    assert_eq!(wildcard.body["total"], 0);
    // Amounts match as money.
    let by_amount = app
        .get("/api/mpesa/receipts?search=11.05", &isp.support)
        .await;
    assert_eq!(by_amount.body["total"], 1);
    assert_eq!(by_amount.body["items"][0]["amount_minor"], 1_105);
    // Filters apply before paging; the total follows the filter.
    let none = app
        .get("/api/mpesa/receipts?state=matched&limit=25", &isp.support)
        .await;
    assert_eq!(none.body["total"], 0);
    assert!(none.body["items"].as_array().unwrap().is_empty());
    // Limits are clamped and bad searches refused.
    let clamped = app
        .get("/api/mpesa/receipts?limit=100000&offset=-5", &isp.support)
        .await;
    assert_eq!(clamped.body["limit"], 100);
    assert_eq!(clamped.body["offset"], 0);
    let long = "x".repeat(65);
    let too_long = app
        .get(&format!("/api/mpesa/receipts?search={long}"), &isp.support)
        .await;
    assert_eq!(too_long.status, StatusCode::BAD_REQUEST);

    // Another ISP never sees these receipts or counts them.
    let theirs = app
        .get("/api/mpesa/receipts?search=oldest", &other.support)
        .await;
    assert_eq!(theirs.body["total"], 1);
    assert_ne!(theirs.body["items"][0]["id"], made[3].id.to_string());
}

/// A confirmation as Safaricom's server would send it: no cookie, no Origin,
/// arriving from `peer`.
async fn callback(app: &TestApp, path: &str, peer: &str, body: String) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::new(
            peer.parse().unwrap(),
            4000,
        )));
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn confirmation(trans_id: &str, amount: &str, account: &str) -> String {
    json!({
        "TransID": trans_id, "TransTime": "20260101123000", "TransAmount": amount,
        "BusinessShortCode": PAYBILL, "BillRefNumber": account,
        "MSISDN": "254700000000", "FirstName": "Synthetic"
    })
    .to_string()
}

async fn new_token(app: &TestApp, cookie: &str, environment: &str) -> String {
    let made = app
        .call(
            Method::POST,
            &format!("/api/mpesa/callbacks/{environment}/token"),
            Some(cookie),
            None,
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{:?}", made.body);
    made.body["confirmation_path"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_callback_intake_is_gated_stored_and_never_credits() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let other = isp_configured_other_shortcode(&app).await;
    const SAFARICOM: &str = "198.51.100.7";
    const STRANGER: &str = "203.0.113.9";

    // Only the owner manages callbacks.
    for cookie in [&isp.admin, &isp.support, &isp.viewer] {
        let refused = app
            .call(
                Method::POST,
                "/api/mpesa/callbacks/sandbox/token",
                Some(cookie),
                None,
            )
            .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    }
    let sandbox_path = new_token(&app, &isp.owner, "sandbox").await;
    let production_path = new_token(&app, &isp.owner, "production").await;
    let status = app.get("/api/mpesa/callbacks", &isp.owner).await;
    assert_eq!(status.body["sandbox_token_set"], true);
    assert_eq!(status.body["production_token_set"], true);
    assert_eq!(status.body["allowed_ips"].as_array().unwrap().len(), 0);
    // The token is never shown again.
    let token = sandbox_path.split('/').nth(5).unwrap().to_string();
    assert!(!status.body.to_string().contains(&token));

    // Sandbox: the token alone admits; the receipt is stored, pending, practice only.
    let (code, body) = callback(
        &app,
        &sandbox_path,
        STRANGER,
        confirmation("SBX1234567", "1500.50", "1042"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body:?}");
    assert_eq!(body["ResultCode"], 0);
    let stored = |sql: &'static str| count(&app, isp.tenant, sql);
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1 AND environment = 'sandbox' AND verification = 'pending' AND amount_minor = 150050").await,
        1
    );
    // The payer's phone number is not kept.
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1 AND msisdn_hint IS NOT NULL").await,
        0
    );
    // A retry is answered the same and stores nothing more.
    let (again, _) = callback(
        &app,
        &sandbox_path,
        STRANGER,
        confirmation("SBX1234567", "1500.50", "1042"),
    )
    .await;
    assert_eq!(again, StatusCode::OK);
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1").await,
        1
    );
    // The same number with other facts is quarantined; the first copy stands.
    let (clash, _) = callback(
        &app,
        &sandbox_path,
        STRANGER,
        confirmation("SBX1234567", "99.00", "1042"),
    )
    .await;
    assert_eq!(clash, StatusCode::OK);
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipt_conflicts WHERE tenant_id = $1").await,
        1
    );
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1 AND amount_minor = 150050").await,
        1
    );

    // Wrong, malformed and foreign tokens all look the same.
    let wrong = sandbox_path.replace(&token, &"0".repeat(64));
    for path in [
        wrong,
        sandbox_path.replace(&token, "not-a-token"),
        sandbox_path.replace(&isp.tenant.to_string(), &other.tenant.to_string()),
    ] {
        let (code, _) =
            callback(&app, &path, STRANGER, confirmation("SBX7654321", "10", "1")).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{path}");
    }

    // Production is refused until the owner lists Safaricom's addresses.
    let (code, _) = callback(
        &app,
        &production_path,
        SAFARICOM,
        confirmation("PRD1234567", "500", "1042"),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1 AND environment = 'production'").await,
        0
    );
    for bad in [
        json!({"ips": []}),
        json!({"ips": ["0.0.0.0/0"]}),
        json!({"ips": ["10.0.0.0/8"]}),
        json!({"ips": ["nonsense"]}),
    ] {
        let refused = app
            .call(
                Method::PUT,
                "/api/mpesa/callbacks/allowed-ips",
                Some(&isp.owner),
                Some(bad),
            )
            .await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{:?}",
            refused.body
        );
    }
    let put = app
        .call(
            Method::PUT,
            "/api/mpesa/callbacks/allowed-ips",
            Some(&isp.owner),
            Some(json!({"ips": ["198.51.100.0/24"]})),
        )
        .await;
    assert_eq!(put.status, StatusCode::NO_CONTENT, "{:?}", put.body);
    let (code, _) = callback(
        &app,
        &production_path,
        STRANGER,
        confirmation("PRD1234567", "500", "1042"),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let (code, _) = callback(
        &app,
        &production_path,
        SAFARICOM,
        confirmation("PRD1234567", "500", "1042"),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    // Stored as a claim only: pending, unmatched, no payment, no journal entry.
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1 AND environment = 'production' AND verification = 'pending' AND allocation = 'unmatched'").await,
        1
    );
    assert_eq!(payments(&app, isp.tenant).await, 0);
    let entries_before = journal_entries(&app, isp.tenant).await;

    // Unreadable confirmations store nothing.
    for body in [
        "{}".to_string(),
        "nope".to_string(),
        confirmation("SBX2222222", "1.234", "1"),
    ] {
        let (code, _) = callback(&app, &sandbox_path, STRANGER, body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }
    let (code, _) = callback(&app, &sandbox_path, STRANGER, "x".repeat(20_000)).await;
    assert_eq!(code, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        stored("SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1").await,
        2
    );
    assert_eq!(journal_entries(&app, isp.tenant).await, entries_before);

    // Every refusal and receipt is on the audit trail, and no token is.
    assert!(
        stored("SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 AND action = 'mpesa.callback.rejected'").await >= 2
    );
    assert!(
        stored("SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 AND action = 'mpesa.callback.received'").await >= 3
    );
    let production_token = production_path.split('/').nth(5).unwrap().to_string();
    for secret in [&token, &production_token] {
        let leaked: i64 = {
            let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
                .await
                .unwrap();
            let n = sqlx::query_scalar("SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 AND (details::text LIKE '%' || $2 || '%' OR coalesce(target_id::text, '') LIKE '%' || $2 || '%')")
                .bind(isp.tenant)
                .bind(secret)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.rollback().await.unwrap();
            n
        };
        assert_eq!(leaked, 0);
    }
    // The other ISP saw none of it.
    assert_eq!(
        count(
            &app,
            other.tenant,
            "SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1"
        )
        .await,
        0
    );
}

/// A stand-in for Safaricom's side: it records what would be sent.
struct Recorder {
    sent: std::sync::Mutex<Vec<StatusRequest>>,
    refuse: std::sync::atomic::AtomicBool,
}

impl DarajaTransport for Recorder {
    fn is_wired(&self) -> bool {
        true
    }
    fn send_status_request<'a>(
        &'a self,
        request: &'a StatusRequest,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(TransportError::Failed("refused".into()));
            }
            self.sent.lock().unwrap().push(request.clone());
            Ok(())
        })
    }
}

/// The newest question about a receipt: its id and state.
async fn question(app: &TestApp, tenant: Uuid, receipt: Uuid) -> Option<(Uuid, String)> {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(tenant))
        .await
        .unwrap();
    let row = sqlx::query_as(
        "SELECT id, state FROM isp.mpesa_status_requests WHERE receipt_id = $1 \
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(receipt)
    .fetch_optional(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    row
}

/// Runs the worker until it has dealt with this receipt (other tests' receipts
/// share the database and may be asked about first).
async fn ask(
    app: &TestApp,
    transport: &dyn DarajaTransport,
    tenant: Uuid,
    receipt: Uuid,
) -> (Uuid, String) {
    for _ in 0..60 {
        mpesa_status::request_statuses(&app.state.pool, transport)
            .await
            .unwrap();
        if let Some(found) = question(app, tenant, receipt).await {
            return found;
        }
    }
    panic!("the receipt was never asked about");
}

fn answer(receipt_no: &str, amount_minor: i64, shortcode: &str) -> String {
    json!({"Result": {"ResultCode": 0, "ResultParameters": {"ResultParameter": [
        {"Key": "ReceiptNo", "Value": receipt_no},
        {"Key": "Amount", "Value": format!("{}.{:02}", amount_minor / 100, amount_minor % 100)},
        {"Key": "ShortCode", "Value": shortcode},
    ]}}})
    .to_string()
}

async fn verification_of(app: &TestApp, tenant: Uuid, receipt: Uuid) -> String {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(tenant))
        .await
        .unwrap();
    let state: String =
        sqlx::query_scalar("SELECT verification FROM isp.mpesa_receipts WHERE id = $1")
            .bind(receipt)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.rollback().await.unwrap();
    state
}

#[tokio::test]
async fn a_status_question_is_asked_once_and_only_a_gated_complete_answer_verifies() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    const SAFARICOM: &str = "198.51.100.7";
    const STRANGER: &str = "203.0.113.9";
    let production_path = new_token(&app, &isp.owner, "production").await;
    let sandbox_path = new_token(&app, &isp.owner, "sandbox").await;
    let put = app
        .call(
            Method::PUT,
            "/api/mpesa/callbacks/allowed-ips",
            Some(&isp.owner),
            Some(json!({"ips": ["198.51.100.0/24"]})),
        )
        .await;
    assert_eq!(put.status, StatusCode::NO_CONTENT);
    let base = production_path
        .trim_end_matches("/confirmation")
        .to_string();
    let sandbox_base = sandbox_path.trim_end_matches("/confirmation").to_string();

    let good = store(&app, &isp, "production", PAYBILL, 250_000, Some("1")).await;
    let wrong_amount = store(&app, &isp, "production", PAYBILL, 300_000, Some("2")).await;
    let refused = store(&app, &isp, "production", PAYBILL, 400_000, Some("3")).await;

    // A build without a wired transport asks nothing.
    let none = mpesa_status::request_statuses(&app.state.pool, &NotWired)
        .await
        .unwrap();
    assert_eq!(none, mpesa_status::Report::default());
    assert!(question(&app, isp.tenant, good.id).await.is_none());

    // With a transport, each receipt is asked about once, then left alone.
    let transport = Recorder {
        sent: Default::default(),
        refuse: Default::default(),
    };
    let (good_q, state) = ask(&app, &transport, isp.tenant, good.id).await;
    assert_eq!(state, "sent");
    let (wrong_q, _) = ask(&app, &transport, isp.tenant, wrong_amount.id).await;
    let (refused_q, _) = ask(&app, &transport, isp.tenant, refused.id).await;
    for _ in 0..3 {
        mpesa_status::request_statuses(&app.state.pool, &transport)
            .await
            .unwrap();
    }
    let mine = |receipt_no: &str| {
        transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.tenant_id == isp.tenant && r.receipt_no == receipt_no)
            .count()
    };
    assert_eq!(mine(&good.trans_id), 1);
    assert_eq!(mine(&wrong_amount.trans_id), 1);

    // The answer is refused unless it comes with the token, from the allowed
    // address, for a real open question, and in the right environment.
    let body = answer(&good.trans_id, 250_000, PAYBILL);
    let at = |base: &str, id: Uuid| format!("{base}/status/{id}");
    let (code, _) = callback(&app, &at(&base, good_q), STRANGER, body.clone()).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let token = base.split('/').nth(5).unwrap().to_string();
    let (code, _) = callback(
        &app,
        &at(&base.replace(&token, &"0".repeat(64)), good_q),
        SAFARICOM,
        body.clone(),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = callback(&app, &at(&base, Uuid::new_v4()), SAFARICOM, body.clone()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = callback(&app, &at(&sandbox_base, good_q), STRANGER, body.clone()).await;
    assert_eq!(
        code,
        StatusCode::FORBIDDEN,
        "a sandbox token cannot answer a production question"
    );
    let (code, _) = callback(&app, &at(&base, good_q), SAFARICOM, "{}".into()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let partial = json!({"Result": {"ResultCode": 0}}).to_string();
    let (code, _) = callback(&app, &at(&base, good_q), SAFARICOM, partial).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(verification_of(&app, isp.tenant, good.id).await, "pending");

    // The complete, agreeing answer verifies the receipt, once.
    let (code, ack) = callback(&app, &at(&base, good_q), SAFARICOM, body.clone()).await;
    assert_eq!(code, StatusCode::OK, "{ack:?}");
    assert_eq!(verification_of(&app, isp.tenant, good.id).await, "verified");
    assert_eq!(
        question(&app, isp.tenant, good.id).await.unwrap().1,
        "answered"
    );
    let (code, _) = callback(&app, &at(&base, good_q), SAFARICOM, body).await;
    assert_eq!(
        code,
        StatusCode::NOT_FOUND,
        "an answered question cannot be answered again"
    );

    // An answer that disagrees on any fact fails the receipt instead.
    let (code, _) = callback(
        &app,
        &at(&base, wrong_q),
        SAFARICOM,
        answer(&wrong_amount.trans_id, 1, PAYBILL),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        verification_of(&app, isp.tenant, wrong_amount.id).await,
        "failed"
    );
    // So does Safaricom saying it does not know the transaction.
    let declined = json!({"Result": {"ResultCode": 2001}}).to_string();
    let (code, _) = callback(&app, &at(&base, refused_q), SAFARICOM, declined).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        verification_of(&app, isp.tenant, refused.id).await,
        "failed"
    );

    // A transport that cannot send leaves a failed question and a pending receipt.
    let unlucky = store(&app, &isp, "production", PAYBILL, 500_000, Some("4")).await;
    transport
        .refuse
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (_, state) = ask(&app, &transport, isp.tenant, unlucky.id).await;
    assert_eq!(state, "failed");
    assert_eq!(
        verification_of(&app, isp.tenant, unlucky.id).await,
        "pending"
    );
    // Nothing was credited by any of this.
    assert_eq!(payments(&app, isp.tenant).await, 0);
}

// STK fixtures use the normal plan API and worker-scoped order inserts.
// No payment transport, verification shortcut, or real entitlement is used.
async fn stk_fixture(app: &TestApp, isp: &Isp) -> (Uuid, Uuid, String) {
    let services = app
        .call(
            Method::PUT,
            "/api/services",
            Some(&isp.owner),
            Some(json!({"pppoe_enabled":false,"hotspot_enabled":true})),
        )
        .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = app
        .post(
            "/api/plans",
            Some(&isp.owner),
            json!({
                "kind":"hotspot","terms":{"name":"STK test pass","price_minor":10000,
                "duration_minutes":60,"down_kbps":1000,"up_kbps":1000}
            }),
        )
        .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let plan_id: Uuid = plan.body["id"].as_str().unwrap().parse().unwrap();
    let order = Uuid::new_v4();
    let request = Uuid::new_v4();
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    sqlx::query("INSERT INTO isp.hotspot_orders
        (tenant_id,id,plan_id,plan_name,duration_minutes,net_minor,tax_minor,gross_minor,phone,idempotency_key)
        VALUES ($1,$2,$3,'STK test pass',60,10000,0,10000,'+254712345678',$4)")
        .bind(isp.tenant).bind(order).bind(plan_id).bind(order.to_string())
        .execute(&mut *tx).await.unwrap();
    let reference: String = sqlx::query_scalar(
        "INSERT INTO isp.mpesa_stk_requests
         (tenant_id,id,order_id,amount_minor,phone_hint,shortcode,idempotency_key)
         VALUES ($1,$2,$3,10000,'5678',$4,$5) RETURNING account_reference",
    )
    .bind(isp.tenant)
    .bind(request)
    .bind(order)
    .bind(PAYBILL)
    .bind(request.to_string())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE isp.mpesa_stk_requests SET state='expired' WHERE tenant_id=$1 AND id=$2")
        .bind(isp.tenant)
        .bind(request)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (order, request, reference)
}

#[tokio::test]
async fn stk_expired_verified_sandbox_receipt_simulates_once_without_money_or_pass() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, false).await;
    let (order, _, reference) = stk_fixture(&app, &isp).await;
    let before = journal_entries(&app, isp.tenant).await;
    let receipt = store(&app, &isp, "sandbox", PAYBILL, 10000, Some(&reference)).await;
    verified(&app, &isp, &receipt).await;
    for _ in 0..5 {
        make_due(&app, &isp, &receipt).await;
        mpesa_receipts::run_once(&app.state).await.unwrap();
    }
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_simulated_fulfilments WHERE tenant_id=$1"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.hotspot_passes WHERE tenant_id=$1"
        )
        .await,
        0
    );
    assert_eq!(journal_entries(&app, isp.tenant).await, before);
    assert_eq!(payments(&app, isp.tenant).await, 0);
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let status: String =
        sqlx::query_scalar("SELECT status FROM isp.hotspot_orders WHERE tenant_id=$1 AND id=$2")
            .bind(isp.tenant)
            .bind(order)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(status, "pending");
}

#[tokio::test]
async fn stk_production_receipt_matching_reference_stays_on_production_path() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, false).await;
    let (order, request, reference) = stk_fixture(&app, &isp).await;
    let receipt = store(&app, &isp, "production", PAYBILL, 10000, Some(&reference)).await;
    verified(&app, &isp, &receipt).await;
    work_until_settled(&app, &isp, &receipt, 5).await;
    assert_eq!(state_of(&app, &isp, &receipt).await.1, "held");
    assert_eq!(
        state_of(&app, &isp, &receipt).await.2.as_deref(),
        Some("integration_disabled")
    );
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_simulated_fulfilments WHERE tenant_id=$1"
        )
        .await,
        0
    );
    let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
        .await
        .unwrap();
    let untouched: (String, Option<Uuid>) = sqlx::query_as(
        "SELECT state,receipt_id FROM isp.mpesa_stk_requests WHERE tenant_id=$1 AND id=$2",
    )
    .bind(isp.tenant)
    .bind(request)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(untouched, ("expired".into(), None));
    // Arrange all other guard predicates, then challenge the database itself.
    sqlx::query("UPDATE isp.mpesa_receipts SET allocation='unmatched',hold_reason=NULL WHERE tenant_id=$1 AND id=$2")
        .bind(isp.tenant).bind(receipt.id).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE isp.mpesa_stk_requests SET state='answered',receipt_id=$3 WHERE tenant_id=$1 AND id=$2")
        .bind(isp.tenant).bind(request).bind(receipt.id).execute(&mut *tx).await.unwrap();
    let err = sqlx::query(
        "INSERT INTO isp.mpesa_simulated_fulfilments (tenant_id,order_id,request_id,receipt_id)
        VALUES ($1,$2,$3,$4)",
    )
    .bind(isp.tenant)
    .bind(order)
    .bind(request)
    .bind(receipt.id)
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23514")
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn stk_wrong_amount_shortcode_reference_and_pending_receipts_never_simulate() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, false).await;
    let (_, _, reference) = stk_fixture(&app, &isp).await;
    let foreign = store(&app, &isp, "sandbox", PAYBILL, 10000, Some("000000000000")).await;
    let wrong_amount = store(&app, &isp, "sandbox", PAYBILL, 9900, Some(&reference)).await;
    let wrong_shortcode = store(&app, &isp, "sandbox", TILL, 10000, Some(&reference)).await;
    let pending = store(&app, &isp, "sandbox", PAYBILL, 10000, Some(&reference)).await;
    for receipt in [&foreign, &wrong_amount, &wrong_shortcode] {
        verified(&app, &isp, receipt).await;
    }
    for _ in 0..5 {
        for receipt in [&foreign, &wrong_amount, &wrong_shortcode, &pending] {
            make_due(&app, &isp, receipt).await;
        }
        mpesa_receipts::run_once(&app.state).await.unwrap();
    }
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_simulated_fulfilments WHERE tenant_id=$1"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id=$1 AND allocation='unmatched'"
        )
        .await,
        4
    );
}

#[tokio::test]
async fn stk_callback_requires_admission_and_never_verifies_by_itself() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, false).await;
    let (_, request, _) = stk_fixture(&app, &isp).await;
    let sandbox = new_token(&app, &isp.owner, "sandbox").await;
    let production = new_token(&app, &isp.owner, "production").await;
    let path = format!(
        "{}/stk/{request}",
        sandbox.trim_end_matches("/confirmation")
    );
    let prod_path = format!(
        "{}/stk/{request}",
        production.trim_end_matches("/confirmation")
    );
    let token = sandbox.split('/').nth(5).unwrap();
    let bad_path = path.replace(token, &"0".repeat(64));
    let empty = json!({"Body":{"stkCallback":{
        "CheckoutRequestID":"mock-checkout-1","ResultCode":0,
        "CallbackMetadata":{"Item":[]}
    }}})
    .to_string();
    let peer = "203.0.113.9";
    assert_eq!(
        callback(&app, &bad_path, peer, empty.clone()).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        callback(&app, &prod_path, peer, empty.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(callback(&app, &path, peer, empty).await.0, StatusCode::OK);
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id=$1"
        )
        .await,
        0
    );
    let claim = json!({"Body":{"stkCallback":{
        "CheckoutRequestID":"mock-checkout-1","ResultCode":0,
        "CallbackMetadata":{"Item":[
            {"Name":"MpesaReceiptNumber","Value":"STK1234567"},
            {"Name":"Amount","Value":100},
            {"Name":"TransactionDate","Value":20260101123000_i64}
        ]}
    }}})
    .to_string();
    for _ in 0..2 {
        assert_eq!(
            callback(&app, &path, peer, claim.clone()).await.0,
            StatusCode::OK
        );
    }
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id=$1 AND verification='pending'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &app,
            isp.tenant,
            "SELECT count(*) FROM isp.mpesa_simulated_fulfilments WHERE tenant_id=$1"
        )
        .await,
        0
    );
}

/// GET returning the raw text (a CSV is not JSON).
async fn raw_get(
    app: &TestApp,
    path: &str,
    cookie: &str,
) -> (StatusCode, header::HeaderMap, String) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test]
async fn the_mpesa_report_and_csv_export_agree_and_stay_private() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let customer = customer(&app, &isp).await;
    let matched = store(
        &app,
        &isp,
        "production",
        PAYBILL,
        250_000,
        Some(&customer.account),
    )
    .await;
    verified(&app, &isp, &matched).await;
    work_until_settled(&app, &isp, &matched, 5).await;
    let waiting = store(&app, &isp, "production", PAYBILL, 10_000, None).await;
    let sandbox = store(&app, &isp, "sandbox", PAYBILL, 777, None).await;

    let today = OffsetDateTime::now_utc().date();
    let range = format!(
        "from={}&to={}",
        today - Duration::days(1),
        today + Duration::days(1)
    );
    let report = app
        .get(&format!("/api/reports/mpesa?{range}"), &isp.support)
        .await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    assert_eq!(report.body["environment"], "production");
    assert_eq!(report.body["totals"]["receipts"], 2);
    assert_eq!(report.body["totals"]["amount_minor"], 260_000);
    assert_eq!(report.body["totals"]["matched"], 1);
    assert_eq!(report.body["totals"]["matched_amount_minor"], 250_000);
    assert_eq!(report.body["totals"]["unmatched"], 1);
    assert_eq!(report.body["waiting_for_staff"]["receipts"], 1);
    assert_eq!(report.body["waiting_for_staff"]["amount_minor"], 10_000);
    let day_total: i64 = report.body["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["amount_minor"].as_i64().unwrap())
        .sum();
    assert_eq!(day_total, 260_000);

    // Sandbox is its own report and never adds to production.
    let sand = app
        .get(
            &format!("/api/reports/mpesa?{range}&environment=sandbox"),
            &isp.support,
        )
        .await;
    assert_eq!(sand.body["totals"]["receipts"], 1);
    assert_eq!(sand.body["totals"]["amount_minor"], 777);

    // Bad input is refused; unknown export kinds do not exist; no session, no data.
    for bad in [
        format!("/api/reports/mpesa?{range}&environment=live"),
        "/api/reports/mpesa?from=2026-02-02&to=2026-02-01".to_string(),
        "/api/reports/mpesa?from=nope&to=2026-02-01".to_string(),
    ] {
        assert_eq!(
            app.get(&bad, &isp.support).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    let (status, ..) = raw_get(
        &app,
        &format!("/api/reports/export/secrets?{range}"),
        &isp.support,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_ne!(
        app.call(
            Method::GET,
            &format!("/api/reports/mpesa?{range}"),
            None,
            None
        )
        .await
        .status,
        StatusCode::OK
    );

    // The CSV: right type, attachment, totals in KES, and nothing identifying.
    let (status, headers, csv) = raw_get(
        &app,
        &format!("/api/reports/export/mpesa?{range}"),
        &isp.support,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{csv}");
    assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .starts_with("attachment; filename=\"mpesa-production-"));
    assert!(csv.starts_with("day,environment,receipts,amount_kes,matched_amount_kes\r\n"));
    assert!(csv.contains("total,production,2,2600.00,2500.00"), "{csv}");
    for private in [
        &matched.trans_id,
        &waiting.trans_id,
        &sandbox.trans_id,
        &customer.account,
    ] {
        assert!(!csv.contains(private.as_str()), "export leaked {private}");
    }
    for kind in ["billing", "vouchers", "hotspot"] {
        let (status, headers, body) = raw_get(
            &app,
            &format!("/api/reports/export/{kind}?{range}"),
            &isp.support,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        assert!(!body.is_empty());
    }
}

#[tokio::test]
async fn the_validation_address_accepts_without_storing_and_keeps_the_secret_rule() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let path = new_token(&app, &isp.owner, "sandbox").await;
    let base = path.trim_end_matches("/confirmation").to_string();

    let (status, body) = callback(
        &app,
        &format!("{base}/validation"),
        "198.51.100.7",
        confirmation("VAL1", "100.00", "A"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ResultCode"], 0);

    let wrong = base.replacen(
        base.rsplit('/').next().unwrap_or_default(),
        &"0".repeat(64),
        1,
    );
    let (status, _) = callback(
        &app,
        &format!("{wrong}/validation"),
        "198.51.100.7",
        confirmation("VAL2", "100.00", "A"),
    )
    .await;
    assert_ne!(status, StatusCode::OK);
}

async fn requests_for(app: &TestApp, tenant: Uuid, receipt: Uuid) -> i64 {
    let mut tx = db::begin_scoped(&app.app_pool, &worker(tenant))
        .await
        .unwrap();
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.mpesa_status_requests WHERE receipt_id = $1")
            .bind(receipt)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.rollback().await.unwrap();
    n
}

#[tokio::test]
async fn nothing_is_asked_until_the_initiator_login_and_certificate_are_saved() {
    let Some(app) = common::setup().await else {
        return;
    };
    // M-Pesa is switched on, but neither the initiator login nor the certificate is saved.
    let isp = isp(&app, false).await;
    configure(&app, &isp).await;
    let receipt = store(&app, &isp, "production", PAYBILL, 150_000, Some("9")).await;
    let transport = Recorder {
        sent: Default::default(),
        refuse: Default::default(),
    };
    for _ in 0..3 {
        mpesa_status::request_statuses(&app.state.pool, &transport)
            .await
            .unwrap();
    }
    assert_eq!(requests_for(&app, isp.tenant, receipt.id).await, 0);
    assert!(transport
        .sent
        .lock()
        .unwrap()
        .iter()
        .all(|r| r.tenant_id != isp.tenant));
}

#[tokio::test]
async fn receipts_with_no_questions_left_do_not_crowd_out_newer_ones_and_are_raised_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app, true).await;
    let mut spent = Vec::new();
    for i in 0..22 {
        let r = store(
            &app,
            &isp,
            "production",
            PAYBILL,
            100_000 + i,
            Some(&format!("s{i}")),
        )
        .await;
        // Use up the question budget with answered-and-failed questions.
        let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
            .await
            .unwrap();
        for _ in 0..mpesa_status::MAX_QUESTIONS {
            sqlx::query(
                "INSERT INTO isp.mpesa_status_requests (tenant_id, receipt_id, state) \
                 VALUES ($1, $2, 'failed')",
            )
            .bind(isp.tenant)
            .bind(r.id)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        spent.push(r);
    }
    let fresh = store(&app, &isp, "production", PAYBILL, 999_000, Some("new")).await;
    let transport = Recorder {
        sent: Default::default(),
        refuse: Default::default(),
    };
    // Other tests' receipts share the database, so allow a few rounds for the new one.
    let (_, state) = ask(&app, &transport, isp.tenant, fresh.id).await;
    assert_eq!(state, "sent");
    for r in &spent {
        assert_eq!(requests_for(&app, isp.tenant, r.id).await, 5);
    }
    // Each spent receipt is raised to a person exactly once, however many rounds pass.
    for _ in 0..4 {
        mpesa_status::request_statuses(&app.state.pool, &transport)
            .await
            .unwrap();
    }
    for r in spent.iter().take(3) {
        let mut tx = db::begin_scoped(&app.app_pool, &worker(isp.tenant))
            .await
            .unwrap();
        let occurrences: i32 = sqlx::query_scalar(
            "SELECT occurrences FROM isp.mpesa_alerts \
              WHERE tenant_id = $1 AND kind = 'verification_failed' AND reference = $2",
        )
        .bind(isp.tenant)
        .bind(&r.trans_id)
        .fetch_optional(&mut *tx)
        .await
        .unwrap()
        .unwrap_or(0);
        tx.rollback().await.unwrap();
        assert!(occurrences <= 1, "raised {occurrences} times");
    }
}
