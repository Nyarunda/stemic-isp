//! SMS reminders (Phase 8, slice 3). One test, run in order: the sender claims
//! every ISP's queue, so parallel tests would send each other's notices.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use isp_api::sms::SmsConfig;
use isp_api::sms_notices::{queue_reminders_at, run_once_at};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;
use time::{OffsetDateTime, Time};
use uuid::Uuid;

struct Sender {
    dir: PathBuf,
}

impl Sender {
    fn new() -> (Self, SmsConfig) {
        let dir = std::env::temp_dir().join(format!("sms-notices-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("send");
        let body = format!(
            "#!/bin/sh\necho \"$@\" >> {d}/args\ncat >> {d}/stdin\nif [ -e {d}/fail ]; then exit 1; fi\nexit 0\n",
            d = dir.display()
        );
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = SmsConfig {
            enabled: true,
            command: path.to_string_lossy().into_owned(),
            sender_id: None,
            timeout: Duration::from_secs(5),
            daily_limit: 1000,
            public_daily_limit: 1000,
        };
        (Self { dir }, config)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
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

/// 12:00 Nairobi (09:00 UTC) on the day of `epoch`, shifted by `days`.
fn noon(epoch: i64, days: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(epoch + days * 86_400)
        .unwrap()
        .replace_time(Time::from_hms(9, 0, 0).unwrap())
}

/// 01:00 Nairobi (22:00 UTC the day before).
fn night(at: OffsetDateTime) -> OffsetDateTime {
    at.replace_time(Time::from_hms(22, 0, 0).unwrap())
}

async fn scoped_one<T>(app: &TestApp, tenant: Uuid, sql: &str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            system_worker: true,
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let value = sqlx::query_scalar(sql)
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    value
}

async fn states(app: &TestApp, tenant: Uuid) -> Vec<(String, String, i32, Option<String>)> {
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            system_worker: true,
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows = sqlx::query_as(
        "SELECT kind, state, attempts, last_error FROM isp.sms_notices \
          WHERE tenant_id = $1 ORDER BY created_at, kind",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    rows
}

async fn make_due(app: &TestApp) {
    let mut tx = begin_scoped(&app.app_pool, &Scope::system_worker())
        .await
        .unwrap();
    sqlx::query("UPDATE isp.sms_notices SET next_attempt_at = now() - interval '1 second' WHERE state = 'queued'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn customer(app: &TestApp, admin: &str, phone: &str) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        "/api/customers",
        admin,
        json!({"name": "Wanjiku", "phone": phone, "email": null, "site": "Ruaka", "notes": ""}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn subscribe_and_invoice(app: &TestApp, admin: &str, customer: Uuid, plan: Uuid) -> Uuid {
    let sub = call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/subscription"),
        admin,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(sub.status, StatusCode::CREATED, "{:?}", sub.body);
    issue(app, admin, sub.body["id"].as_str().unwrap()).await
}

async fn issue(app: &TestApp, admin: &str, subscription: &str) -> Uuid {
    let invoice = call(
        app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/invoices"),
        admin,
        json!({}),
    )
    .await;
    assert_eq!(invoice.status, StatusCode::CREATED, "{:?}", invoice.body);
    invoice.body["id"].as_str().unwrap().parse().unwrap()
}

async fn pay(app: &TestApp, admin: &str, customer: Uuid, amount: i64) {
    let reply = call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        admin,
        json!({"amount_minor": amount, "method": "cash", "idempotency_key": unique("k")}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
}

fn settings(daily_cap: i64, due: bool, overdue: bool, expiry: bool) -> Value {
    json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null, "receipts_enabled": false,
        "passes_enabled": false, "daily_cap": daily_cap, "invoice_due_enabled": due,
        "invoice_overdue_enabled": overdue, "expiry_enabled": expiry,
        "due_days_before": 3, "overdue_days_after": 3, "expiry_days_before": 3})
}

#[tokio::test]
async fn reminders_queue_once_skip_paid_and_renewed_and_respect_every_limit() {
    let (sender, config) = Sender::new();
    let Some(app) = common::setup_with_sms(config).await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let admin_email = format!("{}@isp.test", unique("admin"));
    app.invite_member(&owner, &admin_email, "admin").await;
    let admin = app.login(&admin_email, PASSWORD).await.cookie().unwrap();
    let support_email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support_email, "support").await;
    let support = app.login(&support_email, PASSWORD).await.cookie().unwrap();

    let services = call(
        &app,
        Method::PUT,
        "/api/services",
        &admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": false}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = call(
        &app,
        Method::POST,
        "/api/plans",
        &admin,
        json!({"kind": "pppoe", "terms": {"name": unique("Home"), "price_minor": 100_000,
            "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
    )
    .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let plan: Uuid = plan.body["id"].as_str().unwrap().parse().unwrap();

    // Staff settings: the day counts are checked, and a read-only role cannot change them.
    let mut bad = settings(200, true, true, true);
    bad["due_days_before"] = json!(0);
    assert_eq!(
        call(&app, Method::PUT, "/api/sms/settings", &owner, bad)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            Method::PUT,
            "/api/sms/settings",
            &support,
            settings(200, true, true, true)
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let saved = call(
        &app,
        Method::PUT,
        "/api/sms/settings",
        &owner,
        settings(200, true, true, true),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["due_days_before"], 3);
    let provider = call(
        &app,
        Method::PUT,
        "/api/sms/provider",
        &owner,
        json!({"username": "oxyuser", "api_key": "secret-key-123"}),
    )
    .await;
    assert_eq!(provider.status, StatusCode::NO_CONTENT);

    // An invoice coming due is reminded once, however often the scan runs.
    let phone_a = phone();
    let a = customer(&app, &admin, &phone_a).await;
    let invoice = subscribe_and_invoice(&app, &admin, a, plan).await;
    let due: i64 = scoped_one(
        &app,
        tenant,
        &format!("SELECT extract(epoch from due_at)::bigint FROM isp.invoices WHERE id = '{invoice}' AND tenant_id = $1"),
    )
    .await;
    let due_window = noon(due, -2);
    assert_eq!(queue_reminders_at(&app.state, due_window).await.unwrap(), 1);
    assert_eq!(queue_reminders_at(&app.state, due_window).await.unwrap(), 0);

    // Not at night: it waits, and the wait does not use up a try.
    let held = run_once_at(&app.state, night(due_window)).await.unwrap();
    assert_eq!((held.sent, held.retried), (0, 1), "{held:?}");
    assert!(sender.read("args").is_empty());
    let rows = states(&app, tenant).await;
    assert_eq!(
        (rows[0].1.as_str(), rows[0].2, rows[0].3.as_deref()),
        ("queued", 0, Some("quiet_hours"))
    );
    make_due(&app).await;
    let sent = run_once_at(&app.state, due_window).await.unwrap();
    assert_eq!(sent.sent, 1, "{sent:?}");
    let stdin = sender.read("stdin");
    assert!(
        stdin.contains("OxyWiFi: invoice INV-") && stdin.contains("is due on"),
        "{stdin}"
    );

    // Overdue: queued once the invoice is three days late, but if it is paid
    // before the message goes out, nothing is sent.
    let late = noon(due, 4);
    assert_eq!(queue_reminders_at(&app.state, late).await.unwrap(), 1);
    pay(&app, &admin, a, 100_000).await;
    assert_eq!(queue_reminders_at(&app.state, late).await.unwrap(), 0);
    make_due(&app).await;
    let report = run_once_at(&app.state, late).await.unwrap();
    assert_eq!((report.sent, report.skipped), (0, 1), "{report:?}");
    let rows = states(&app, tenant).await;
    assert_eq!(
        (rows[1].0.as_str(), rows[1].1.as_str(), rows[1].3.as_deref()),
        ("invoice_overdue", "skipped", Some("not_needed"))
    );

    // Plan expiry: the paid period ends in about a month. A daily limit reached
    // holds a reminder back (and keeps its tries); it is not lost.
    let ends: i64 = scoped_one(
        &app,
        tenant,
        "SELECT extract(epoch from max(ends_at))::bigint FROM isp.subscription_periods WHERE tenant_id = $1",
    )
    .await;
    let expiring = noon(ends, -2);
    assert_eq!(queue_reminders_at(&app.state, expiring).await.unwrap(), 1);
    assert_eq!(
        call(
            &app,
            Method::PUT,
            "/api/sms/settings",
            &owner,
            settings(1, true, true, true)
        )
        .await
        .status,
        StatusCode::OK
    );
    make_due(&app).await;
    let capped = run_once_at(&app.state, expiring).await.unwrap();
    assert_eq!((capped.sent, capped.retried), (0, 1), "{capped:?}");
    let rows = states(&app, tenant).await;
    assert_eq!(
        (
            rows[2].0.as_str(),
            rows[2].1.as_str(),
            rows[2].2,
            rows[2].3.as_deref()
        ),
        ("subscription_expiry", "queued", 0, Some("daily_cap"))
    );

    // Renewed before it goes out: nothing is sent.
    call(
        &app,
        Method::PUT,
        "/api/sms/settings",
        &owner,
        settings(200, true, true, true),
    )
    .await;
    let sub: String = scoped_one(
        &app,
        tenant,
        "SELECT id::text FROM isp.subscriptions WHERE tenant_id = $1",
    )
    .await;
    issue(&app, &admin, &sub).await;
    pay(&app, &admin, a, 100_000).await;
    make_due(&app).await;
    let report = run_once_at(&app.state, expiring).await.unwrap();
    assert_eq!((report.sent, report.skipped), (0, 1), "{report:?}");

    // An opted-out number and a switched-off category get nothing.
    let phone_b = phone();
    let b = customer(&app, &admin, &phone_b).await;
    let invoice_b = subscribe_and_invoice(&app, &admin, b, plan).await;
    let due_b: i64 = scoped_one(
        &app,
        tenant,
        &format!("SELECT extract(epoch from due_at)::bigint FROM isp.invoices WHERE id = '{invoice_b}' AND tenant_id = $1"),
    )
    .await;
    let opt = call(
        &app,
        Method::PUT,
        "/api/sms/opt-outs",
        &admin,
        json!({"phone": phone_b, "opted_out": true}),
    )
    .await;
    assert_eq!(opt.status, StatusCode::NO_CONTENT);
    assert_eq!(
        queue_reminders_at(&app.state, noon(due_b, -2))
            .await
            .unwrap(),
        0
    );
    call(
        &app,
        Method::PUT,
        "/api/sms/opt-outs",
        &admin,
        json!({"phone": phone_b, "opted_out": false}),
    )
    .await;
    call(
        &app,
        Method::PUT,
        "/api/sms/settings",
        &owner,
        settings(200, false, true, true),
    )
    .await;
    assert_eq!(
        queue_reminders_at(&app.state, noon(due_b, -2))
            .await
            .unwrap(),
        0
    );
    // Back on: queued once, and a closed-over repeat adds nothing.
    call(
        &app,
        Method::PUT,
        "/api/sms/settings",
        &owner,
        settings(200, true, true, true),
    )
    .await;
    assert_eq!(
        queue_reminders_at(&app.state, noon(due_b, -2))
            .await
            .unwrap(),
        1
    );

    // Staff can see reminders by type and status, without any message text.
    let due_list = app
        .call(
            Method::GET,
            "/api/sms/messages?kind=invoice_due&state=sent",
            Some(&support),
            None,
        )
        .await;
    assert_eq!(due_list.status, StatusCode::OK, "{:?}", due_list.body);
    assert_eq!(due_list.body.as_array().unwrap().len(), 1);
    assert!(due_list.body[0].get("body").is_none());
    let skipped = app
        .call(
            Method::GET,
            "/api/sms/messages?kind=invoice_overdue&state=skipped",
            Some(&support),
            None,
        )
        .await;
    assert_eq!(skipped.body.as_array().unwrap().len(), 1);
    assert_eq!(skipped.body[0]["last_error"], "not_needed");
}
