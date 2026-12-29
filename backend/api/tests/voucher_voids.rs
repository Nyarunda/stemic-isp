//! Voucher voiding (Phase 7): a void is requested by one person and approved by
//! another (MFA each), refunds exactly face x vouchers voided to the agent's
//! float, books Dr 2400 / Cr 2300 once, never touches a redeemed or expired
//! voucher, and holds up against a simultaneous redemption or approval.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

struct Isp {
    tenant: Uuid,
    /// Owner, with MFA: may do everything, including approving.
    owner: String,
    /// Admin with MFA: may request voids, not approve.
    requester: String,
    /// Finance with MFA: may request and approve.
    finance: String,
    /// No MFA on this session.
    admin_no_mfa: String,
    support: String,
    viewer: String,
}

async fn invited(app: &TestApp, owner: &str, role: &str, mfa: bool) -> String {
    let email = format!("{}@isp.test", unique(role));
    app.invite_member(owner, &email, role).await;
    if mfa {
        app.login_with_mfa(&email, None).await.0
    } else {
        app.login(&email, PASSWORD).await.cookie().unwrap()
    }
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    Isp {
        tenant,
        requester: invited(app, &owner, "admin", true).await,
        finance: invited(app, &owner, "finance", true).await,
        admin_no_mfa: invited(app, &owner, "admin", false).await,
        support: invited(app, &owner, "support", false).await,
        viewer: invited(app, &owner, "viewer", false).await,
        owner,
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

async fn scoped_scalar<T>(app: &TestApp, tenant: Uuid, sql: &str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let value: T = sqlx::query_scalar(sql)
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    value
}

/// An ISP with hotspot on, a portal address, a 10,000 pass, and an agent with
/// 10% commission and 1,000,000 of float. Returns (isp, slug, plan, agent).
async fn setup_isp(app: &TestApp) -> (Isp, String, Uuid, Uuid) {
    let isp = isp(app).await;
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.owner,
        json!({"pppoe_enabled": true, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.owner,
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
        &isp.owner,
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "", "enabled": true}),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let slug = scoped_scalar::<String>(
        app,
        isp.tenant,
        "SELECT slug FROM isp.tenants WHERE id = $1",
    )
    .await;
    let agent = call(
        app,
        Method::POST,
        "/api/agents",
        &isp.owner,
        json!({"name": unique("Kiosk"), "phone": "0700000000", "commission_bp": 1000}),
    )
    .await;
    assert_eq!(agent.status, StatusCode::CREATED, "{:?}", agent.body);
    let agent: Uuid = agent.body["id"].as_str().unwrap().parse().unwrap();
    let top = call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/float"),
        &isp.owner,
        json!({"amount_minor": 1_000_000, "method": "cash", "idempotency_key": unique("topup-key")}),
    )
    .await;
    assert_eq!(top.status, StatusCode::OK, "{:?}", top.body);
    (isp, slug, plan, agent)
}

/// A batch of `quantity`; returns (batch id, face, codes).
async fn batch(
    app: &TestApp,
    isp: &Isp,
    agent: Uuid,
    plan: Uuid,
    quantity: i64,
) -> (Uuid, i64, Vec<String>) {
    let made = call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/batches"),
        &isp.owner,
        json!({"plan_id": plan, "quantity": quantity, "expires_in_days": 30,
               "idempotency_key": unique("batch-key")}),
    )
    .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["batch"]["id"].as_str().unwrap().parse().unwrap();
    let face = made.body["batch"]["face_minor"].as_i64().unwrap();
    let codes = made.body["codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    (id, face, codes)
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

async fn request(
    app: &TestApp,
    cookie: &str,
    agent: Uuid,
    batch: Uuid,
    mut body: Value,
) -> common::Reply {
    body["reason_code"] = json!("printing_fault");
    if body.get("idempotency_key").is_none() {
        body["idempotency_key"] = json!(unique("void-key"));
    }
    call(
        app,
        Method::POST,
        &format!("/api/agents/{agent}/batches/{batch}/voids"),
        cookie,
        body,
    )
    .await
}

fn void_id(reply: &common::Reply) -> Uuid {
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn decide(app: &TestApp, cookie: &str, id: Uuid, action: &str) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/voids/{id}/{action}"),
        cookie,
        json!({}),
    )
    .await
}

async fn float(app: &TestApp, isp: &Isp, agent: Uuid) -> i64 {
    let list = app.get("/api/agents", &isp.owner).await;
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
    scoped_scalar::<i64>(app, isp.tenant, &sql).await
}

async fn batch_counts(app: &TestApp, isp: &Isp, agent: Uuid, batch: Uuid) -> (i64, i64, i64) {
    let list = app
        .get(&format!("/api/agents/{agent}/batches"), &isp.owner)
        .await;
    let found = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == batch.to_string())
        .unwrap()
        .clone();
    (
        found["issued"].as_i64().unwrap(),
        found["redeemed"].as_i64().unwrap(),
        found["voided"].as_i64().unwrap(),
    )
}

#[tokio::test]
async fn an_approved_void_refunds_float_books_once_and_voids_the_codes() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let (batch, face, codes) = batch(&app, &isp, agent, plan, 5).await;
    let commission = (face * 1000 + 5000) / 10_000;
    let used = redeem(&app, &slug, &codes[0], "0712345678").await;
    assert_eq!(used.status, StatusCode::OK, "{:?}", used.body);
    let float_before = float(&app, &isp, agent).await;
    let deferred_before = balance(&app, &isp, "2400").await;
    let revenue_before = balance(&app, &isp, "4100").await;

    let asked = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
    assert_eq!(asked.status, StatusCode::CREATED, "{:?}", asked.body);
    assert_eq!(asked.body["state"], "requested");
    let id = void_id(&asked);
    // Asking moves no money.
    assert_eq!(float(&app, &isp, agent).await, float_before);

    // The requester (an admin) cannot approve; finance can.
    assert_eq!(
        decide(&app, &isp.requester, id, "approve").await.status,
        StatusCode::FORBIDDEN
    );
    let done = decide(&app, &isp.finance, id, "approve").await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["state"], "executed");
    assert_eq!(done.body["voided_count"], 4);
    assert_eq!(done.body["skipped_count"], 1);
    assert_eq!(done.body["refund_minor"], 4 * face);
    assert_eq!(done.body["self_approved"], false);

    assert_eq!(float(&app, &isp, agent).await, float_before + 4 * face);
    assert_eq!(
        balance(&app, &isp, "2400").await,
        deferred_before - 4 * face
    );
    // No revenue, tax or commission moved.
    assert_eq!(balance(&app, &isp, "4100").await, revenue_before);
    assert_eq!(balance(&app, &isp, "5200").await, -commission);
    assert_eq!(batch_counts(&app, &isp, agent, batch).await, (0, 1, 4));

    // A second approval returns the same result and refunds nothing more.
    let again = decide(&app, &isp.owner, id, "approve").await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(again.body["state"], "executed");
    assert_eq!(float(&app, &isp, agent).await, float_before + 4 * face);

    // A voided code is as dead as any unknown code.
    let dead = redeem(&app, &slug, &codes[1], "0722222222").await;
    assert_eq!(dead.status, StatusCode::BAD_REQUEST);

    // Booked once, as Dr 2400 / Cr 2300, with its own entry.
    let lines: Vec<(String, i64, i64)> = {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                tenant_id: Some(isp.tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let rows = sqlx::query_as(
            "SELECT a.code, l.debit_minor, l.credit_minor FROM isp.journal_entries e \
               JOIN isp.journal_lines l ON (l.tenant_id, l.entry_id) = (e.tenant_id, e.id) \
               JOIN isp.accounts a ON (a.tenant_id, a.id) = (l.tenant_id, l.account_id) \
              WHERE e.tenant_id = $1 AND e.idempotency_key = $2 ORDER BY a.code",
        )
        .bind(isp.tenant)
        .bind(format!("voucher-void:{id}"))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows
    };
    assert_eq!(
        lines,
        vec![
            ("2300".to_string(), 0, 4 * face),
            ("2400".to_string(), 4 * face, 0)
        ]
    );

    // The billing report keeps reconciling, and a void is not revenue.
    let day = scoped_scalar::<String>(
        &app,
        isp.tenant,
        "SELECT ((now() AT TIME ZONE 'Africa/Nairobi')::date)::text FROM isp.tenants WHERE id = $1",
    )
    .await;
    let report = app
        .get(
            &format!("/api/reports/billing/vouchers?from={day}&to={day}"),
            &isp.owner,
        )
        .await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    assert_eq!(report.body["reconciled"], true, "{:?}", report.body);
    assert_eq!(report.body["deferred_minor"], 0);
    assert_eq!(report.body["breakage_minor"], 0);
    // The void has its own line and is neither revenue nor breakage.
    assert_eq!(report.body["voided_vouchers"], 4);
    assert_eq!(report.body["voided_minor"], 4 * face);
    assert_eq!(report.body["expected_voided_minor"], 4 * face);
    assert_eq!(
        report.body["recognised_minor"],
        report.body["redeemed_net_minor"]
    );
    let other_day = app
        .get(
            "/api/reports/billing/vouchers?from=2026-01-01&to=2026-01-02",
            &isp.owner,
        )
        .await;
    assert_eq!(other_day.body["voided_vouchers"], 0);
    assert_eq!(other_day.body["voided_minor"], 0);

    // The audit history names who asked and who approved.
    let audited: i64 = scoped_scalar(
        &app,
        isp.tenant,
        "SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 \
           AND action IN ('vouchers.void.requested', 'vouchers.void.executed')",
    )
    .await;
    assert_eq!(audited, 2);
}

#[tokio::test]
async fn partial_voids_skip_or_refuse_used_vouchers_as_asked() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let (batch, face, codes) = batch(&app, &isp, agent, plan, 6).await;
    for (n, code) in codes.iter().take(2).enumerate() {
        let ok = redeem(&app, &slug, code, &format!("07123456{n:02}")).await;
        assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    }
    let float_before = float(&app, &isp, agent).await;

    // A chosen list that includes a redeemed code fails whole (the default).
    let refused = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "codes", "codes": [codes[0], codes[2]]}),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CREATED, "{:?}", refused.body);
    assert_eq!(refused.body["on_conflict"], "fail");
    let id = void_id(&refused);
    let result = decide(&app, &isp.finance, id, "approve").await;
    assert_eq!(result.status, StatusCode::CONFLICT, "{:?}", result.body);
    assert_eq!(float(&app, &isp, agent).await, float_before);
    assert_eq!(batch_counts(&app, &isp, agent, batch).await, (4, 2, 0));
    // A request that can no longer be done is rejected on the spot, with the reason.
    let listed = app
        .get(&format!("/api/agents/{agent}/voids"), &isp.owner)
        .await;
    let row = listed
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id.to_string())
        .unwrap();
    assert_eq!(row["state"], "rejected");
    assert_eq!(row["decision_note"], "chosen_vouchers_used");
    assert_eq!(
        decide(&app, &isp.finance, id, "approve").await.status,
        StatusCode::CONFLICT
    );

    // A pasted list is all or nothing: asking it to skip is refused, and so is
    // asking a whole-batch void to fail.
    let skip_list = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "codes", "codes": [codes[2]], "on_conflict": "skip"}),
    )
    .await;
    assert_eq!(skip_list.status, StatusCode::BAD_REQUEST);
    let fail_all = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "all", "on_conflict": "fail"}),
    )
    .await;
    assert_eq!(fail_all.status, StatusCode::BAD_REQUEST);
    // The database says the same.
    {
        let creator: Uuid = scoped_scalar(
            &app,
            isp.tenant,
            &format!(
                "SELECT created_by FROM isp.agents WHERE tenant_id = $1 AND id = '{agent}'::uuid"
            ),
        )
        .await;
        for (mode, on_conflict) in [("all", "fail"), ("codes", "skip")] {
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
            let wrong = sqlx::query(
                "INSERT INTO isp.voucher_voids (tenant_id, batch_id, agent_id, mode, selected_ids, \
                     on_conflict, reason_code, requested_by, idempotency_key) \
                 VALUES ($1, $2, $3, $4, CASE WHEN $4 = 'codes' THEN ARRAY[gen_random_uuid()] \
                     ELSE '{}'::uuid[] END, $5, 'dispute', $6, $7)",
            )
            .bind(isp.tenant)
            .bind(batch)
            .bind(agent)
            .bind(mode)
            .bind(on_conflict)
            .bind(creator)
            .bind(unique("void-key"))
            .execute(&mut *tx)
            .await;
            assert!(wrong.is_err(), "{mode}/{on_conflict}");
        }
    }

    // By count: two of the four unused.
    let by_count = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "count", "count": 2}),
    )
    .await;
    let done = decide(&app, &isp.finance, void_id(&by_count), "approve").await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["voided_count"], 2);
    assert_eq!(done.body["refund_minor"], 2 * face);

    // The two left are voided by a whole-batch void, which skips the two used.
    let rest = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
    let done = decide(&app, &isp.finance, void_id(&rest), "approve").await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["voided_count"], 2);
    assert_eq!(done.body["skipped_count"], 2);
    assert_eq!(batch_counts(&app, &isp, agent, batch).await, (0, 2, 4));
    assert_eq!(float(&app, &isp, agent).await, float_before + 4 * face);

    // Nothing unused is left: a new request is rejected when decided.
    let empty = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
    let none = decide(&app, &isp.finance, void_id(&empty), "approve").await;
    assert_eq!(none.status, StatusCode::CONFLICT, "{:?}", none.body);
    let listed = app
        .get(&format!("/api/agents/{agent}/voids"), &isp.owner)
        .await;
    assert!(listed.body.as_array().unwrap().iter().any(|v| {
        v["id"] == empty.body["id"]
            && v["state"] == "rejected"
            && v["decision_note"] == "nothing_voidable"
    }));
}

#[tokio::test]
async fn permissions_mfa_and_four_eyes_hold() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    let (batch, _face, _codes) = batch(&app, &isp, agent, plan, 3).await;

    for cookie in [&isp.support, &isp.viewer] {
        let denied = request(&app, cookie, agent, batch, json!({"mode": "all"})).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    // An admin who has not done MFA in this session cannot ask.
    let no_mfa = request(
        &app,
        &isp.admin_no_mfa,
        agent,
        batch,
        json!({"mode": "all"}),
    )
    .await;
    assert_eq!(no_mfa.status, StatusCode::FORBIDDEN);
    // Bad requests: no reason 'other' without a note, wrong mode fields.
    let other = call(
        &app,
        Method::POST,
        &format!("/api/agents/{agent}/batches/{batch}/voids"),
        &isp.requester,
        json!({"mode": "all", "reason_code": "other", "idempotency_key": unique("void-key")}),
    )
    .await;
    assert_eq!(other.status, StatusCode::BAD_REQUEST);
    let mixed = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "all", "count": 2}),
    )
    .await;
    assert_eq!(mixed.status, StatusCode::BAD_REQUEST);

    // Support sees requests, but may not decide them.
    let asked = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
    assert_eq!(asked.status, StatusCode::CREATED, "{:?}", asked.body);
    let id = void_id(&asked);
    let seen = app
        .get(&format!("/api/agents/{agent}/voids"), &isp.support)
        .await;
    assert_eq!(seen.status, StatusCode::OK);
    for cookie in [&isp.support, &isp.viewer, &isp.admin_no_mfa] {
        assert_eq!(
            decide(&app, cookie, id, "approve").await.status,
            StatusCode::FORBIDDEN
        );
    }
    // Only the requester cancels. Finance cannot, and the request survives.
    assert_eq!(
        decide(&app, &isp.finance, id, "cancel").await.status,
        StatusCode::FORBIDDEN
    );

    // Four eyes: finance asks, finance cannot approve its own (others exist).
    let own = request(&app, &isp.finance, agent, batch, json!({"mode": "all"})).await;
    assert_eq!(own.status, StatusCode::CREATED, "{:?}", own.body);
    assert_eq!(
        decide(&app, &isp.finance, void_id(&own), "approve")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    // The owner can approve it, and the requester can cancel the other.
    let ok = decide(&app, &isp.owner, void_id(&own), "approve").await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    let cancelled = decide(&app, &isp.requester, id, "cancel").await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.body);
    assert_eq!(cancelled.body["state"], "cancelled");
    assert_eq!(
        decide(&app, &isp.owner, id, "approve").await.status,
        StatusCode::CONFLICT
    );

    // Asking again with the same key returns the same request.
    let key = unique("void-key");
    let first = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "all", "idempotency_key": key}),
    )
    .await;
    let second = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "all", "idempotency_key": key}),
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED);
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(first.body["id"], second.body["id"]);
    let (other_batch, _, _) = self::batch(&app, &isp, agent, plan, 1).await;
    let clash = request(
        &app,
        &isp.requester,
        agent,
        other_batch,
        json!({"mode": "all", "idempotency_key": key}),
    )
    .await;
    assert_eq!(clash.status, StatusCode::CONFLICT);

    // Another ISP's staff cannot see or decide any of it.
    let (other_isp, ..) = setup_isp(&app).await;
    assert_eq!(
        decide(&app, &other_isp.owner, id, "approve").await.status,
        StatusCode::NOT_FOUND
    );
    let foreign = request(
        &app,
        &other_isp.requester,
        agent,
        batch,
        json!({"mode": "all"}),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_sole_owner_may_approve_their_own_void_recorded_as_self_approved() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let solo = Isp {
        tenant,
        owner: owner.clone(),
        requester: owner.clone(),
        finance: owner.clone(),
        admin_no_mfa: owner.clone(),
        support: owner.clone(),
        viewer: owner.clone(),
    };
    for (method, path, body) in [
        (
            Method::PUT,
            "/api/services",
            json!({"pppoe_enabled": true, "hotspot_enabled": true}),
        ),
        (
            Method::PUT,
            "/api/portal-settings",
            json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
                "care_phone": "", "notice": "", "enabled": true}),
        ),
    ] {
        let reply = call(&app, method, path, &owner, body).await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    }
    let plan = call(
        &app,
        Method::POST,
        "/api/plans",
        &owner,
        json!({"kind": "hotspot", "terms": {"name": unique("Day"), "price_minor": 10_000,
            "duration_minutes": 1440, "down_kbps": 5000, "up_kbps": 2000}}),
    )
    .await;
    let plan: Uuid = plan.body["id"].as_str().unwrap().parse().unwrap();
    let agent = call(
        &app,
        Method::POST,
        "/api/agents",
        &owner,
        json!({"name": unique("Kiosk"), "phone": "0700000000", "commission_bp": 1000}),
    )
    .await;
    let agent: Uuid = agent.body["id"].as_str().unwrap().parse().unwrap();
    let top = call(
        &app,
        Method::POST,
        &format!("/api/agents/{agent}/float"),
        &owner,
        json!({"amount_minor": 100_000, "method": "cash", "idempotency_key": unique("topup-key")}),
    )
    .await;
    assert_eq!(top.status, StatusCode::OK, "{:?}", top.body);
    let (batch, face, _codes) = batch(&app, &solo, agent, plan, 2).await;
    let asked = request(&app, &owner, agent, batch, json!({"mode": "all"})).await;
    assert_eq!(asked.status, StatusCode::CREATED, "{:?}", asked.body);
    let done = decide(&app, &owner, void_id(&asked), "approve").await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["self_approved"], true);
    assert_eq!(done.body["refund_minor"], 2 * face);
}

#[tokio::test]
async fn a_simultaneous_redemption_and_void_have_exactly_one_winner() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    for round in 0..4 {
        let (batch, face, codes) = batch(&app, &isp, agent, plan, 1).await;
        let asked = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
        let id = void_id(&asked);
        let phone = format!("07120000{round:02}");
        let (redeemed, approved) = tokio::join!(
            redeem(&app, &slug, &codes[0], &phone),
            decide(&app, &isp.finance, id, "approve"),
        );
        let redeemed_ok = redeemed.status == StatusCode::OK;
        let void_ok = approved.status == StatusCode::OK;
        assert!(
            redeemed_ok != void_ok,
            "round {round}: redeemed {:?} void {:?} {:?}",
            redeemed.status,
            approved.status,
            approved.body
        );
        let (issued, redeemed_n, voided) = batch_counts(&app, &isp, agent, batch).await;
        assert_eq!(issued, 0);
        assert_eq!(
            (redeemed_n, voided),
            if redeemed_ok { (1, 0) } else { (0, 1) }
        );
        let _ = face;
    }
    // Whoever won, deferred revenue holds only what is still unused: nothing.
    assert_eq!(balance(&app, &isp, "2400").await, 0);

    // Two approvals of one void at once refund once.
    let (batch, face, _codes) = batch(&app, &isp, agent, plan, 3).await;
    let asked = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
    let id = void_id(&asked);
    let before = float(&app, &isp, agent).await;
    let (a, b) = tokio::join!(
        decide(&app, &isp.finance, id, "approve"),
        decide(&app, &isp.owner, id, "approve"),
    );
    assert_eq!(a.status, StatusCode::OK, "{:?}", a.body);
    assert_eq!(b.status, StatusCode::OK, "{:?}", b.body);
    assert_eq!(float(&app, &isp, agent).await, before + 3 * face);
    assert_eq!(balance(&app, &isp, "2400").await, 0);
}

#[tokio::test]
async fn expired_batches_cannot_be_voided_and_the_database_refuses_shortcuts() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    let creator: Uuid = scoped_scalar(
        &app,
        isp.tenant,
        &format!("SELECT created_by FROM isp.agents WHERE tenant_id = $1 AND id = '{agent}'::uuid"),
    )
    .await;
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
             VALUES ($1, $2, $3, $4, 'Old pass', 60, 10000, 0, 10000, 1000, 2, \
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
        for n in 0..2u8 {
            sqlx::query(
                "INSERT INTO isp.vouchers (tenant_id, batch_id, code_hash, last4) \
                 VALUES ($1, $2, $3, 'ABCD')",
            )
            .bind(isp.tenant)
            .bind(old_batch)
            .bind(vec![n + 7; 32])
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }
    let expired = request(
        &app,
        &isp.requester,
        agent,
        old_batch,
        json!({"mode": "all"}),
    )
    .await;
    assert_eq!(expired.status, StatusCode::CONFLICT, "{:?}", expired.body);

    // Even the system worker cannot mark a voucher voided outside a void.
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
    let shortcut = sqlx::query(
        "UPDATE isp.vouchers SET state = 'voided' WHERE tenant_id = $1 AND batch_id = $2",
    )
    .bind(isp.tenant)
    .bind(old_batch)
    .execute(&mut *tx)
    .await;
    assert!(shortcut.is_err());
    drop(tx);

    // A request left open on a batch that has since expired is rejected on
    // approval, not left hanging and not executed.
    let stale = Uuid::new_v4();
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
            "INSERT INTO isp.voucher_voids (tenant_id, id, batch_id, agent_id, mode, on_conflict, \
                 reason_code, requested_by, idempotency_key) \
             VALUES ($1, $2, $3, $4, 'all', 'skip', 'dispute', $5, $6)",
        )
        .bind(isp.tenant)
        .bind(stale)
        .bind(old_batch)
        .bind(agent)
        .bind(creator)
        .bind(unique("void-key"))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let float_before = float(&app, &isp, agent).await;
    let late = decide(&app, &isp.finance, stale, "approve").await;
    assert_eq!(late.status, StatusCode::CONFLICT, "{:?}", late.body);
    let listed = app
        .get(&format!("/api/agents/{agent}/voids"), &isp.owner)
        .await;
    let row = listed
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == stale.to_string())
        .unwrap();
    assert_eq!(row["state"], "rejected");
    assert_eq!(row["decision_note"], "batch_expired");
    assert_eq!(float(&app, &isp, agent).await, float_before);
}

#[tokio::test]
async fn reusing_an_idempotency_key_for_a_different_request_is_refused() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    let (batch, _face, codes) = batch(&app, &isp, agent, plan, 4).await;
    let key = unique("void-key");
    let first = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "count", "count": 2, "idempotency_key": key}),
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    // The identical request is the same request.
    let same = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "count", "count": 2, "idempotency_key": key}),
    )
    .await;
    assert_eq!(same.status, StatusCode::OK);
    assert_eq!(same.body["id"], first.body["id"]);
    // Anything else under that key is a conflict: count, mode, codes, reason,
    // note, policy, requester.
    let other_count = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "count", "count": 3, "idempotency_key": key}),
    )
    .await;
    let other_mode = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "all", "idempotency_key": key}),
    )
    .await;
    let other_codes = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "codes", "codes": [codes[0]], "idempotency_key": key}),
    )
    .await;
    let other_policy = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "count", "count": 2, "on_conflict": "fail", "idempotency_key": key}),
    )
    .await;
    let other_reason = call(
        &app,
        Method::POST,
        &format!("/api/agents/{agent}/batches/{batch}/voids"),
        &isp.requester,
        json!({"mode": "count", "count": 2, "reason_code": "dispute", "idempotency_key": key}),
    )
    .await;
    let other_person = request(
        &app,
        &isp.finance,
        agent,
        batch,
        json!({"mode": "count", "count": 2, "idempotency_key": key}),
    )
    .await;
    for reply in [
        other_count,
        other_mode,
        other_codes,
        other_policy,
        other_reason,
        other_person,
    ] {
        assert_eq!(reply.status, StatusCode::CONFLICT, "{:?}", reply.body);
    }
    // Two lists with different codes are different requests too.
    let list_key = unique("void-key");
    let list = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "codes", "codes": [codes[0], codes[1]], "idempotency_key": list_key}),
    )
    .await;
    assert_eq!(list.status, StatusCode::CREATED, "{:?}", list.body);
    let shuffled = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "codes", "codes": [codes[1], codes[0]], "idempotency_key": list_key}),
    )
    .await;
    assert_eq!(shuffled.status, StatusCode::OK);
    let different = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "codes", "codes": [codes[0], codes[2]], "idempotency_key": list_key}),
    )
    .await;
    assert_eq!(different.status, StatusCode::CONFLICT);
    // Only one request exists for the first key.
    let made: i64 = scoped_scalar(
        &app,
        isp.tenant,
        "SELECT count(*) FROM isp.voucher_voids WHERE tenant_id = $1",
    )
    .await;
    assert_eq!(made, 2);
}

#[tokio::test]
async fn the_books_the_float_and_the_vouchers_agree_for_every_void_and_the_database_checks_it() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, _slug, plan, agent) = setup_isp(&app).await;
    let (batch, face, _codes) = batch(&app, &isp, agent, plan, 4).await;
    let asked = request(
        &app,
        &isp.requester,
        agent,
        batch,
        json!({"mode": "count", "count": 3}),
    )
    .await;
    let id = void_id(&asked);

    // The database refuses to execute a void that is not backed by its items,
    // its float refund and its journal entry; nothing is changed by the try.
    let creator: Uuid = scoped_scalar(
        &app,
        isp.tenant,
        &format!("SELECT created_by FROM isp.agents WHERE tenant_id = $1 AND id = '{agent}'::uuid"),
    )
    .await;
    {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                user_id: Some(creator),
                tenant_id: Some(isp.tenant),
                system_worker: true,
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let forged = sqlx::query(
            "UPDATE isp.voucher_voids SET state = 'executed', decided_by = $3, \
                 voided_count = 3, skipped_count = 0, refund_minor = $4, \
                 journal_entry_id = gen_random_uuid(), float_entry_id = gen_random_uuid(), \
                 decided_at = now() WHERE tenant_id = $1 AND id = $2",
        )
        .bind(isp.tenant)
        .bind(id)
        .bind(creator)
        .bind(3 * face)
        .execute(&mut *tx)
        .await;
        assert!(forged.is_err());
    }
    // An item for a voucher of another batch is refused too.
    let (other_batch, _, _) = self::batch(&app, &isp, agent, plan, 1).await;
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
        let wrong = sqlx::query(
            "INSERT INTO isp.voucher_void_items (tenant_id, void_id, voucher_id) \
             SELECT $1, $2, v.id FROM isp.vouchers v WHERE v.tenant_id = $1 AND v.batch_id = $3",
        )
        .bind(isp.tenant)
        .bind(id)
        .bind(other_batch)
        .execute(&mut *tx)
        .await;
        assert!(wrong.is_err());
    }

    let done = decide(&app, &isp.finance, id, "approve").await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    let second = request(&app, &isp.requester, agent, batch, json!({"mode": "all"})).await;
    let done_two = decide(&app, &isp.owner, void_id(&second), "approve").await;
    assert_eq!(done_two.status, StatusCode::OK, "{:?}", done_two.body);

    let executed: i64 = scoped_scalar(
        &app,
        isp.tenant,
        "SELECT count(*) FROM isp.voucher_void_integrity WHERE tenant_id = $1",
    )
    .await;
    let broken: i64 = scoped_scalar(
        &app,
        isp.tenant,
        "SELECT count(*) FROM isp.voucher_void_integrity WHERE tenant_id = $1 AND NOT consistent",
    )
    .await;
    assert_eq!((executed, broken), (2, 0));
    // Every voided voucher is in exactly one executed void.
    let voided: i64 = scoped_scalar(
        &app,
        isp.tenant,
        "SELECT count(*) FROM isp.vouchers v WHERE v.tenant_id = $1 AND v.state = 'voided' \
            AND (SELECT count(*) FROM isp.voucher_void_items i \
                  WHERE i.tenant_id = v.tenant_id AND i.voucher_id = v.id) <> 1",
    )
    .await;
    assert_eq!(voided, 0);
}
