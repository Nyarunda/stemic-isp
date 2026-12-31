//! Agent vouchers (Phase 7, slice 1): float and batches are books-backed, codes
//! are shown once and redeem exactly once (also under concurrency), wrong guesses
//! are limited, staff permissions and tenant isolation hold, and a redemption
//! is only an access intent.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

struct Isp {
    tenant: Uuid,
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

/// An ISP with hotspot on, a portal address, a 10,000 pass, and an agent with
/// 10% commission and 100,000 of float. Returns (isp, slug, plan, agent).
async fn setup_isp(app: &TestApp) -> (Isp, String, Uuid, Uuid) {
    let isp = isp(app).await;
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "hotspot", "terms": {"name": unique("Day"), "price_minor": 10_000,
            "duration_minutes": 1440, "down_kbps": 5000, "up_kbps": 2000}}),
    )
    .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let plan: Uuid = plan.body["id"].as_str().unwrap().parse().unwrap();
    let saved = call(
        app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "", "enabled": true}),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let slug =
        scoped_scalar::<String>(app, &isp, "SELECT slug FROM isp.tenants WHERE id = $1").await;
    let agent = call(
        app,
        Method::POST,
        "/api/agents",
        &isp.admin,
        json!({"name": unique("Kiosk"), "phone": "0700000000", "commission_bp": 1000}),
    )
    .await;
    assert_eq!(agent.status, StatusCode::CREATED, "{:?}", agent.body);
    let agent: Uuid = agent.body["id"].as_str().unwrap().parse().unwrap();
    let top = top_up(app, &isp, agent, 100_000, &unique("topup-key")).await;
    assert_eq!(top.status, StatusCode::OK, "{:?}", top.body);
    (isp, slug, plan, agent)
}

async fn scoped_scalar<T>(app: &TestApp, isp: &Isp, sql: &str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let value: T = sqlx::query_scalar(sql)
        .bind(isp.tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    value
}

async fn top_up(app: &TestApp, isp: &Isp, agent: Uuid, amount: i64, key: &str) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/float"),
        &isp.admin,
        json!({"amount_minor": amount, "method": "cash", "idempotency_key": key}),
    )
    .await
}

async fn batch(
    app: &TestApp,
    isp: &Isp,
    agent: Uuid,
    plan: Uuid,
    quantity: i64,
    key: &str,
) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/batches"),
        &isp.admin,
        json!({"plan_id": plan, "quantity": quantity, "expires_in_days": 30, "idempotency_key": key}),
    )
    .await
}

async fn redeem(app: &TestApp, slug: &str, code: &str, phone: &str) -> common::Reply {
    app.call(
        Method::POST,
        &format!("/api/public/portal/{slug}/vouchers/redeem"),
        None,
        Some(json!({"code": code, "phone": phone})),
    )
    .await
}

async fn float(app: &TestApp, isp: &Isp, agent: Uuid) -> i64 {
    let list = app.get("/api/agents", &isp.admin).await;
    list.body
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == agent.to_string())
        .unwrap()["float_minor"]
        .as_i64()
        .unwrap()
}

async fn balance(app: &TestApp, isp: &Isp, code: &str) -> i64 {
    let sql = format!(
        "SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
           JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id \
          WHERE l.tenant_id = $1 AND a.code = '{code}'"
    );
    scoped_scalar::<i64>(app, isp, &sql).await
}

#[tokio::test]
async fn a_batch_is_paid_from_float_and_redeems_once_with_commission_and_books() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    assert_eq!(float(&app, &isp, agent).await, 100_000);
    assert_eq!(balance(&app, &isp, "2300").await, 100_000);

    let key = unique("batch-key");
    let made = batch(&app, &isp, agent, plan, 3, &key).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let face = made.body["batch"]["face_minor"].as_i64().unwrap();
    let codes: Vec<String> = made.body["codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    assert_eq!(codes.len(), 3);
    assert_eq!(float(&app, &isp, agent).await, 100_000 - 3 * face);
    assert_eq!(balance(&app, &isp, "2400").await, 3 * face);

    // Codes are not stored, only hashes; the same request cannot mint more.
    let stored: i64 = scoped_scalar(
        &app,
        &isp,
        "SELECT count(*) FROM isp.vouchers WHERE tenant_id = $1 AND position('-' IN last4) = 0",
    )
    .await;
    assert_eq!(stored, 3);
    let repeat = batch(&app, &isp, agent, plan, 3, &key).await;
    assert_eq!(repeat.status, StatusCode::CONFLICT);
    assert!(repeat.body.get("codes").is_none());
    // More than the float covers is refused and nothing changes.
    let too_big = batch(&app, &isp, agent, plan, 500, &unique("batch-key")).await;
    assert_eq!(too_big.status, StatusCode::CONFLICT);
    assert_eq!(float(&app, &isp, agent).await, 100_000 - 3 * face);

    // First redemption works (lower case, no dashes are fine); second fails.
    let typed = codes[0].replace('-', "").to_lowercase();
    let ok = redeem(&app, &slug, &typed, "0712345678").await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    assert_eq!(ok.body["duration_minutes"], 1440);
    let again = redeem(&app, &slug, &codes[0], "0722222222").await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    let commission = (face * 1000 + 5000) / 10_000;
    assert_eq!(
        float(&app, &isp, agent).await,
        100_000 - 3 * face + commission
    );
    assert_eq!(balance(&app, &isp, "2400").await, 2 * face);
    assert_eq!(
        balance(&app, &isp, "2300").await,
        100_000 - 3 * face + commission
    );
    assert_eq!(
        balance(&app, &isp, "4100").await + balance(&app, &isp, "2200").await,
        face
    );
    assert_eq!(balance(&app, &isp, "5200").await, -commission);
    let passes: i64 = scoped_scalar(
        &app,
        &isp,
        "SELECT count(*) FROM isp.hotspot_passes WHERE tenant_id = $1 AND voucher_id IS NOT NULL \
           AND state = 'awaiting_activation'",
    )
    .await;
    assert_eq!(passes, 1);
    let batches = app
        .get(&format!("/api/agents/{agent}/batches"), &isp.admin)
        .await;
    assert_eq!(batches.body[0]["issued"], 2);
    assert_eq!(batches.body[0]["redeemed"], 1);

    // The batch's own list shows last four characters and state, never a phone or a full code.
    let batch_id = batches.body[0]["id"].as_str().unwrap().to_string();
    let listed = app
        .get(
            &format!("/api/agents/{agent}/batches/{batch_id}/vouchers"),
            &isp.admin,
        )
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    let rows = listed.body.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.iter().filter(|r| r["state"] == "redeemed").count(), 1);
    assert!(rows.iter().all(|r| r["last4"].as_str().unwrap().len() == 4));
    assert!(rows
        .iter()
        .all(|r| r.get("phone").is_none() && r.get("redeemed_phone").is_none()));
    assert_eq!(
        app.get(
            &format!("/api/agents/{agent}/batches/{batch_id}/vouchers"),
            &isp.viewer
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // The statement lists every float line with a running balance, and the totals add up to the float.
    let statement = app
        .get(&format!("/api/agents/{agent}/statement"), &isp.admin)
        .await;
    assert_eq!(statement.status, StatusCode::OK, "{:?}", statement.body);
    assert_eq!(statement.body["topups_minor"], 100_000);
    assert_eq!(statement.body["batches_minor"], 3 * face);
    assert_eq!(statement.body["commission_minor"], commission);
    assert_eq!(statement.body["refunds_minor"], 0);
    assert_eq!(
        statement.body["float_minor"],
        100_000 - 3 * face + commission
    );
    let lines = statement.body["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["balance_minor"], statement.body["float_minor"]);
    assert_eq!(lines[2]["kind"], "topup");
    assert_eq!(lines[2]["balance_minor"], 100_000);
    // Another ISP's agent id is not found, and the viewer role cannot read it.
    let other = isp_second(&app).await;
    assert_eq!(
        app.get(&format!("/api/agents/{agent}/statement"), &other.admin)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("/api/agents/{agent}/statement"), &isp.viewer)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn simultaneous_redemptions_of_one_code_succeed_exactly_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let made = batch(&app, &isp, agent, plan, 1, &unique("batch-key")).await;
    let code = made.body["codes"][0].as_str().unwrap().to_string();
    let (a, b, c, d) = tokio::join!(
        redeem(&app, &slug, &code, "0711111111"),
        redeem(&app, &slug, &code, "0722222222"),
        redeem(&app, &slug, &code, "0733333333"),
        redeem(&app, &slug, &code, "0744444444"),
    );
    let wins = [a, b, c, d]
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    assert_eq!(wins, 1);
    let passes: i64 = scoped_scalar(
        &app,
        &isp,
        "SELECT count(*) FROM isp.hotspot_passes WHERE tenant_id = $1 AND voucher_id IS NOT NULL",
    )
    .await;
    assert_eq!(passes, 1);
}

#[tokio::test]
async fn guessing_is_limited_and_every_refusal_looks_the_same() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let made = batch(&app, &isp, agent, plan, 1, &unique("batch-key")).await;
    let code = made.body["codes"][0].as_str().unwrap().to_string();
    let unknown = redeem(&app, &slug, "AAAA-BBBB-CCCC", "0755555555").await;
    let malformed = redeem(&app, &slug, "nonsense", "0755555555").await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown.body, malformed.body);
    for _ in 0..3 {
        redeem(&app, &slug, "AAAA-BBBB-CCCC", "0755555555").await;
    }
    // Five failures: this phone is locked out even with a valid code.
    let locked = redeem(&app, &slug, &code, "0755555555").await;
    assert_eq!(locked.status, StatusCode::TOO_MANY_REQUESTS);
    // Another phone is unaffected.
    let other = redeem(&app, &slug, &code, "0766666666").await;
    assert_eq!(other.status, StatusCode::OK, "{:?}", other.body);
}

#[tokio::test]
async fn staff_permissions_and_isolation_hold() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    // Support may look, not change; viewer sees nothing.
    assert_eq!(
        app.get("/api/agents", &isp.support).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/agents", &isp.viewer).await.status,
        StatusCode::FORBIDDEN
    );
    let denied = call(
        &app,
        Method::POST,
        "/api/agents",
        &isp.support,
        json!({"name": "x", "commission_bp": 100}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let denied = call(
        &app,
        Method::POST,
        &format!("/api/agents/{agent}/batches"),
        &isp.support,
        json!({"plan_id": plan, "quantity": 1, "expires_in_days": 30, "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    // Bad input is refused.
    let bad = call(
        &app,
        Method::POST,
        &format!("/api/agents/{agent}/float"),
        &isp.admin,
        json!({"amount_minor": 1000, "method": "mpesa", "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST); // M-Pesa needs a reference
    assert_eq!(
        batch(&app, &isp, agent, plan, 0, &unique("k")).await.status,
        StatusCode::BAD_REQUEST
    );
    // The same top-up key with another amount is a conflict, with the same amount it repeats.
    let key = unique("topup-key");
    assert_eq!(
        top_up(&app, &isp, agent, 5_000, &key).await.status,
        StatusCode::OK
    );
    assert_eq!(
        top_up(&app, &isp, agent, 5_000, &key).await.status,
        StatusCode::OK
    );
    assert_eq!(
        top_up(&app, &isp, agent, 6_000, &key).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(float(&app, &isp, agent).await, 105_000);

    // Another ISP sees none of it and cannot touch this agent.
    let other = isp_second(&app).await;
    let list = app.get("/api/agents", &other.admin).await;
    assert_eq!(list.body.as_array().unwrap().len(), 0);
    let top = top_up(&app, &other, agent, 1_000, &unique("topup-key")).await;
    assert_eq!(top.status, StatusCode::NOT_FOUND);
    let stolen = batch(&app, &other, agent, plan, 1, &unique("k")).await;
    assert_eq!(stolen.status, StatusCode::NOT_FOUND);
}

async fn isp_second(app: &TestApp) -> Isp {
    isp(app).await
}

#[tokio::test]
async fn expired_batches_expire_their_unused_vouchers_and_book_breakage_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    // A live batch made normally must be left alone.
    let live = batch(&app, &isp, agent, plan, 2, &unique("live-key")).await;
    assert_eq!(live.status, StatusCode::CREATED, "{:?}", live.body);

    // An already-expired batch of three, written straight to the database (a real
    // batch cannot be backdated).
    let tenant_scope = Scope {
        tenant_id: Some(isp.tenant),
        ..Scope::default()
    };
    let creator: Uuid = {
        let mut tx = db::begin_scoped(&app.app_pool, &tenant_scope)
            .await
            .unwrap();
        let id = sqlx::query_scalar(
            "SELECT created_by FROM isp.agents WHERE tenant_id = $1 AND id = $2",
        )
        .bind(isp.tenant)
        .bind(agent)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    };
    let old_batch = Uuid::new_v4();
    {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                user_id: Some(creator),
                tenant_id: Some(isp.tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO isp.voucher_batches (tenant_id, id, agent_id, plan_id, plan_name, \
                 duration_minutes, net_minor, tax_minor, face_minor, commission_bp, quantity, \
                 expires_at, idempotency_key, created_by) \
             VALUES ($1, $2, $3, $4, 'Old pass', 60, 10000, 0, 10000, 1000, 3, \
                 now() - interval '1 day', $5, $6)",
        )
        .bind(isp.tenant)
        .bind(old_batch)
        .bind(agent)
        .bind(plan)
        .bind(unique("old-batch"))
        .bind(creator)
        .execute(&mut *tx)
        .await
        .unwrap();
        for n in 0..3u8 {
            sqlx::query(
                "INSERT INTO isp.vouchers (tenant_id, batch_id, code_hash, last4) \
                 VALUES ($1, $2, $3, 'ABCD')",
            )
            .bind(isp.tenant)
            .bind(old_batch)
            .bind(vec![n + 1; 32])
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }

    // The database refuses to expire a voucher of a batch that is still running.
    {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                tenant_id: Some(isp.tenant),
                system_worker: true,
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let refused = sqlx::query(
            "UPDATE isp.vouchers SET state = 'expired' WHERE tenant_id = $1 AND batch_id <> $2",
        )
        .bind(isp.tenant)
        .bind(old_batch)
        .execute(&mut *tx)
        .await;
        assert!(refused.is_err());
    }

    // Other tests run the same sweep at the same time and may take this batch
    // first, so the count of this call proves nothing; the batch's state does.
    for _ in 0..10 {
        isp_api::voucher_expiry::expire_due(&app.state)
            .await
            .unwrap();
        let left: i64 = scoped_scalar(
            &app,
            &isp,
            "SELECT count(*) FROM isp.vouchers WHERE tenant_id = $1 AND state = 'issued' \
                AND batch_id IN (SELECT id FROM isp.voucher_batches WHERE expires_at < now())",
        )
        .await;
        if left == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    // Again: nothing left to do for this batch, and no second journal entry.
    isp_api::voucher_expiry::expire_due(&app.state)
        .await
        .unwrap();

    let mut tx = db::begin_scoped(&app.app_pool, &tenant_scope)
        .await
        .unwrap();
    let states: Vec<(String, i64)> = sqlx::query_as(
        "SELECT state, count(*) FROM isp.vouchers WHERE tenant_id = $1 AND batch_id = $2 GROUP BY state",
    )
    .bind(isp.tenant)
    .bind(old_batch)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(states, vec![("expired".to_string(), 3)]);
    let live_issued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.vouchers WHERE tenant_id = $1 AND batch_id <> $2 AND state = 'issued'",
    )
    .bind(isp.tenant)
    .bind(old_batch)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(live_issued, 2);
    let lines: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT a.code, l.debit_minor, l.credit_minor FROM isp.journal_entries e \
           JOIN isp.journal_lines l ON (l.tenant_id, l.entry_id) = (e.tenant_id, e.id) \
           JOIN isp.accounts a ON (a.tenant_id, a.id) = (l.tenant_id, l.account_id) \
          WHERE e.tenant_id = $1 AND e.idempotency_key = $2 ORDER BY a.code",
    )
    .bind(isp.tenant)
    .bind(format!("voucher-expiry:{old_batch}"))
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        lines,
        vec![
            ("2400".to_string(), 30_000, 0),
            ("4950".to_string(), 0, 30_000)
        ]
    );
    tx.commit().await.unwrap();

    // Staff see the expired count on the batch.
    let batches = app
        .get(&format!("/api/agents/{agent}/batches"), &isp.admin)
        .await;
    let old = batches
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == old_batch.to_string())
        .unwrap();
    assert_eq!(
        (old["issued"].as_i64(), old["expired"].as_i64()),
        (Some(0), Some(3))
    );
}

async fn voucher_report(app: &TestApp, cookie: &str, from: &str, to: &str) -> common::Reply {
    app.get(
        &format!("/api/reports/billing/vouchers?from={from}&to={to}"),
        cookie,
    )
    .await
}

async fn days_around_today(app: &TestApp, isp: &Isp) -> (String, String) {
    let day = |offset: &str| {
        format!("SELECT CASE WHEN $1::uuid IS NULL THEN NULL ELSE (now()::date {offset})::text END")
    };
    (
        scoped_scalar::<String>(app, isp, &day("- 1")).await,
        scoped_scalar::<String>(app, isp, &day("+ 1")).await,
    )
}

#[tokio::test]
async fn the_voucher_report_separates_streams_reconciles_and_stays_in_its_range() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let made = batch(&app, &isp, agent, plan, 3, &unique("report-key")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let face = made.body["batch"]["face_minor"].as_i64().unwrap();
    let code = made.body["codes"][0].as_str().unwrap().to_string();
    let ok = redeem(&app, &slug, &code, "0712345678").await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    let commission = (face * 1000 + 5000) / 10_000;
    let (from, to) = days_around_today(&app, &isp).await;

    let report = voucher_report(&app, &isp.admin, &from, &to).await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    let r = &report.body;
    assert_eq!(r["sold_vouchers"], 3);
    assert_eq!(r["sales_minor"], 3 * face);
    assert_eq!(r["redeemed_vouchers"], 1);
    assert_eq!(r["released_minor"], face);
    assert_eq!(r["commission_minor"], commission);
    let net = r["redeemed_net_minor"].as_i64().unwrap();
    assert_eq!(net + r["redeemed_tax_minor"].as_i64().unwrap(), face);
    assert_eq!(r["breakage_minor"], 0);
    assert_eq!(r["recognised_minor"], net);
    assert_eq!(r["deferred_minor"], 2 * face);
    assert_eq!(r["deferred_expected_minor"], 2 * face);
    assert_eq!(r["reconciled"], true);

    // Redemption revenue is already in the main report's revenue; nothing is
    // added for the vouchers a second time.
    let main = app
        .get(
            &format!("/api/reports/billing?from={from}&to={to}"),
            &isp.admin,
        )
        .await;
    assert_eq!(main.body["revenue_minor"], net);

    // A range without those days is empty, but the balance is still "now".
    let past = voucher_report(&app, &isp.admin, "2026-01-01", "2026-01-02").await;
    assert_eq!(past.body["sold_vouchers"], 0);
    assert_eq!(past.body["sales_minor"], 0);
    assert_eq!(past.body["recognised_minor"], 0);
    assert_eq!(past.body["deferred_minor"], 2 * face);
    assert_eq!(past.body["reconciled"], true);

    // Another ISP sees none of it; roles and bad ranges are enforced.
    let (other, ..) = setup_isp(&app).await;
    let theirs = voucher_report(&app, &other.admin, &from, &to).await;
    assert_eq!(theirs.body["sales_minor"], 0);
    assert_eq!(theirs.body["deferred_minor"], 0);
    assert_eq!(
        voucher_report(&app, &isp.viewer, &from, &to).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        voucher_report(&app, &isp.admin, &to, &from).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn breakage_is_reported_once_from_the_expiry_entry_and_a_mismatch_is_flagged() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    let scope = Scope {
        tenant_id: Some(isp.tenant),
        ..Scope::default()
    };
    let creator: Uuid = {
        let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
        let id = sqlx::query_scalar(
            "SELECT created_by FROM isp.agents WHERE tenant_id = $1 AND id = $2",
        )
        .bind(isp.tenant)
        .bind(agent)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    };
    // An already-expired batch of three, written straight to the database; it
    // has no issue entry, so the books and vouchers disagree on deferred revenue.
    let old_batch = Uuid::new_v4();
    {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                user_id: Some(creator),
                tenant_id: Some(isp.tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO isp.voucher_batches (tenant_id, id, agent_id, plan_id, plan_name, \
                 duration_minutes, net_minor, tax_minor, face_minor, commission_bp, quantity, \
                 expires_at, idempotency_key, created_by) \
             VALUES ($1, $2, $3, $4, 'Old pass', 60, 10000, 0, 10000, 1000, 3, \
                 now() - interval '1 day', $5, $6)",
        )
        .bind(isp.tenant)
        .bind(old_batch)
        .bind(agent)
        .bind(plan)
        .bind(unique("old-batch"))
        .bind(creator)
        .execute(&mut *tx)
        .await
        .unwrap();
        for n in 0..3u8 {
            sqlx::query(
                "INSERT INTO isp.vouchers (tenant_id, batch_id, code_hash, last4) \
                 VALUES ($1, $2, $3, 'ABCD')",
            )
            .bind(isp.tenant)
            .bind(old_batch)
            .bind(vec![n + 1; 32])
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }
    isp_api::voucher_expiry::expire_due(&app.state)
        .await
        .unwrap();
    isp_api::voucher_expiry::expire_due(&app.state)
        .await
        .unwrap();

    let (from, to) = days_around_today(&app, &isp).await;
    let report = voucher_report(&app, &isp.admin, &from, &to).await;
    let r = &report.body;
    assert_eq!(r["expired_vouchers"], 3);
    assert_eq!(r["breakage_minor"], 30_000);
    assert_eq!(r["expected_breakage_minor"], 30_000);
    assert_eq!(r["recognised_minor"], 30_000);
    // Breakage is income of its own: not in the main report's revenue, no tax.
    let main = app
        .get(
            &format!("/api/reports/billing?from={from}&to={to}"),
            &isp.admin,
        )
        .await;
    assert_eq!(main.body["revenue_minor"], 0);
    assert_eq!(main.body["tax_minor"], 0);
    // The missing issue entry shows up instead of being hidden.
    assert_eq!(r["deferred_minor"], -30_000);
    assert_eq!(r["deferred_expected_minor"], 0);
    assert_eq!(r["reconciled"], false);
    // Outside the range there is no breakage.
    let past = voucher_report(&app, &isp.admin, "2026-01-01", "2026-01-02").await;
    assert_eq!(past.body["breakage_minor"], 0);
}
