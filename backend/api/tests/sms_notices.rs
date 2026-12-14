//! SMS receipts (Phase 8, slice 1). One test, run in order, because the worker
//! claims every ISP's queue and parallel tests would send each other's notices.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use isp_api::sms::SmsConfig;
use isp_api::sms_notices::run_once;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;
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

async fn notice_states(app: &TestApp, tenant: Uuid) -> Vec<(String, String, i32)> {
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
        "SELECT kind, state, attempts FROM isp.sms_notices WHERE tenant_id = $1 ORDER BY created_at",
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

async fn pay(app: &TestApp, admin: &str, customer: &str, amount: i64, key: &str) -> common::Reply {
    call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/payments"),
        admin,
        json!({"amount_minor": amount, "method": "cash", "idempotency_key": key}),
    )
    .await
}

#[tokio::test]
async fn receipts_queue_with_the_payment_send_once_and_never_block_it() {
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

    let customer = call(
        &app,
        Method::POST,
        "/api/customers",
        &admin,
        json!({"name": "Test Customer", "phone": "0712345678", "email": null, "site": "A", "notes": ""}),
    )
    .await;
    assert_eq!(customer.status, StatusCode::CREATED, "{:?}", customer.body);
    let customer = customer.body["id"].as_str().unwrap().to_string();

    // Nothing is queued until the ISP turns notices on.
    assert_eq!(
        pay(&app, &admin, &customer, 100_000, &unique("pay-key"))
            .await
            .status,
        StatusCode::CREATED
    );
    assert!(notice_states(&app, tenant).await.is_empty());

    // Support may look but not change; settings are validated.
    let settings = json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null,
        "receipts_enabled": true, "passes_enabled": true, "daily_cap": 200});
    assert_eq!(
        call(
            &app,
            Method::PUT,
            "/api/sms/settings",
            &support,
            settings.clone()
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/sms/settings", &support).await.status,
        StatusCode::OK
    );
    let mut bad = settings.clone();
    bad["brand"] = json!("Bad;Name");
    assert_eq!(
        call(&app, Method::PUT, "/api/sms/settings", &owner, bad)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    let saved = call(&app, Method::PUT, "/api/sms/settings", &owner, settings).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);

    // Enabled but no provider login yet: the notice is skipped, the payment is fine.
    assert_eq!(
        pay(&app, &admin, &customer, 100_000, &unique("pay-key"))
            .await
            .status,
        StatusCode::CREATED
    );
    let report = run_once(&app.state).await.unwrap();
    assert_eq!(report.skipped, 1, "{report:?}");
    assert!(sender.read("args").is_empty());

    // The provider login is write-only.
    let provider = call(
        &app,
        Method::PUT,
        "/api/sms/provider",
        &owner,
        json!({"username": "oxyuser", "api_key": "secret-key-123"}),
    )
    .await;
    assert_eq!(
        provider.status,
        StatusCode::NO_CONTENT,
        "{:?}",
        provider.body
    );
    let overview = app.get("/api/sms/settings", &owner).await;
    assert_eq!(overview.body["provider_configured"], true);
    assert!(!overview.body.to_string().contains("secret-key-123"));

    // A receipt is sent once, with the login on stdin only, never in arguments.
    let key = unique("pay-key");
    assert_eq!(
        pay(&app, &admin, &customer, 150_000, &key).await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        pay(&app, &admin, &customer, 150_000, &key).await.status,
        StatusCode::OK
    );
    let report = run_once(&app.state).await.unwrap();
    assert_eq!(report.sent, 1, "{report:?}");
    let stdin = sender.read("stdin");
    assert!(
        stdin.starts_with("AT_USERNAME=oxyuser\nAT_API_KEY=secret-key-123\n\n"),
        "{stdin}"
    );
    assert!(stdin.contains("OxyWiFi: received KES 1,500.00"), "{stdin}");
    let args = sender.read("args");
    assert!(args.contains("--to +254712345678") && args.contains("--stdin-credentials"));
    assert!(!args.contains("secret-key-123") && !args.contains("oxyuser"));
    assert_eq!(run_once(&app.state).await.unwrap(), Default::default());

    // A number that opted out gets nothing.
    let out = call(
        &app,
        Method::PUT,
        "/api/sms/opt-outs",
        &admin,
        json!({"phone": "0712345678", "opted_out": true}),
    )
    .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT, "{:?}", out.body);
    let before = notice_states(&app, tenant).await.len();
    assert_eq!(
        pay(&app, &admin, &customer, 20_000, &unique("pay-key"))
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(notice_states(&app, tenant).await.len(), before);
    call(
        &app,
        Method::PUT,
        "/api/sms/opt-outs",
        &admin,
        json!({"phone": "0712345678", "opted_out": false}),
    )
    .await;

    // A failing provider never fails the payment; three tries, then 'failed'.
    std::fs::write(sender.dir.join("fail"), "").unwrap();
    assert_eq!(
        pay(&app, &admin, &customer, 30_000, &unique("pay-key"))
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(run_once(&app.state).await.unwrap().retried, 1);
    make_due(&app).await;
    assert_eq!(run_once(&app.state).await.unwrap().retried, 1);
    make_due(&app).await;
    assert_eq!(run_once(&app.state).await.unwrap().failed, 1);
    let states = notice_states(&app, tenant).await;
    let last = states.last().unwrap();
    assert_eq!((last.1.as_str(), last.2), ("failed", 3));
    std::fs::remove_file(sender.dir.join("fail")).unwrap();

    // Staff see messages (no text), filter them, and can send a failed one again.
    let all = app
        .call(Method::GET, "/api/sms/messages", Some(&support), None)
        .await;
    assert_eq!(all.status, StatusCode::OK, "{:?}", all.body);
    assert!(all.body.as_array().unwrap().len() >= 2);
    let failed = app
        .call(
            Method::GET,
            "/api/sms/messages?state=failed&kind=payment_receipt",
            Some(&support),
            None,
        )
        .await;
    let failed_rows = failed.body.as_array().unwrap();
    assert_eq!(failed_rows.len(), 1, "{:?}", failed.body);
    assert!(failed_rows[0].get("body").is_none());
    assert_eq!(failed_rows[0]["last_error"], "provider");
    assert_eq!(failed_rows[0]["can_resend"], true);
    let notice_id = failed_rows[0]["id"].as_str().unwrap().to_string();
    let bad_filter = app
        .call(
            Method::GET,
            "/api/sms/messages?state=nonsense",
            Some(&support),
            None,
        )
        .await;
    assert_eq!(bad_filter.status, StatusCode::BAD_REQUEST);
    let none_old = app
        .call(
            Method::GET,
            "/api/sms/messages?to=2001-01-01",
            Some(&support),
            None,
        )
        .await;
    assert_eq!(none_old.body.as_array().unwrap().len(), 0);
    let path = format!("/api/sms/messages/{notice_id}/resend");
    let denied = app
        .call(Method::POST, &path, Some(&support), Some(json!({})))
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{:?}", denied.body);
    // The provider gave no clear answer: it may have been delivered, so confirm first.
    let unconfirmed = app
        .call(Method::POST, &path, Some(&admin), Some(json!({})))
        .await;
    assert_eq!(unconfirmed.status, StatusCode::CONFLICT);
    // An opted-out number is never messaged again.
    call(
        &app,
        Method::PUT,
        "/api/sms/opt-outs",
        &admin,
        json!({"phone": "0712345678", "opted_out": true}),
    )
    .await;
    let blocked = app
        .call(
            Method::POST,
            &path,
            Some(&admin),
            Some(json!({"confirm_possible_duplicate": true})),
        )
        .await;
    assert_eq!(blocked.status, StatusCode::CONFLICT, "{:?}", blocked.body);
    call(
        &app,
        Method::PUT,
        "/api/sms/opt-outs",
        &admin,
        json!({"phone": "0712345678", "opted_out": false}),
    )
    .await;
    let resent = app
        .call(
            Method::POST,
            &path,
            Some(&admin),
            Some(json!({"confirm_possible_duplicate": true})),
        )
        .await;
    assert_eq!(resent.status, StatusCode::ACCEPTED, "{:?}", resent.body);
    // Already queued: a second click cannot queue it twice.
    let again = app
        .call(
            Method::POST,
            &path,
            Some(&admin),
            Some(json!({"confirm_possible_duplicate": true})),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);
    assert_eq!(run_once(&app.state).await.unwrap().sent, 1);
    let states = notice_states(&app, tenant).await;
    assert_eq!(states.last().unwrap().1, "sent");
    let sent = app
        .call(
            Method::GET,
            "/api/sms/messages?state=sent",
            Some(&support),
            None,
        )
        .await;
    let resent_row = sent
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == notice_id)
        .unwrap();
    assert_eq!(resent_row["resends"], 1);

    // A hotspot pass bought on the portal queues its own confirmation.
    let services = call(
        &app,
        Method::PUT,
        "/api/services",
        &admin,
        json!({"pppoe_enabled": false, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = call(
        &app,
        Method::POST,
        "/api/plans",
        &admin,
        json!({"kind": "hotspot", "terms": {"name": unique("Hour"), "price_minor": 2000,
            "duration_minutes": 60, "down_kbps": 5000, "up_kbps": 2000}}),
    )
    .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &admin,
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "0700 000 000", "notice": "", "enabled": true}),
    )
    .await;
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let slug: String = sqlx::query_scalar("SELECT slug FROM isp.tenants WHERE id = $1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let order = app
        .call(
            Method::POST,
            &format!("/api/public/portal/{slug}/orders"),
            None,
            Some(json!({"plan_id": plan.body["id"], "phone": "0799000111", "idempotency_key": unique("sale-key")})),
        )
        .await;
    assert_eq!(order.status, StatusCode::CREATED, "{:?}", order.body);
    let id = order.body["id"].as_str().unwrap();
    let paid = app
        .call(
            Method::POST,
            &format!("/api/public/portal/{slug}/orders/{id}/mock-pay"),
            None,
            None,
        )
        .await;
    assert_eq!(paid.status, StatusCode::OK, "{:?}", paid.body);
    assert_eq!(run_once(&app.state).await.unwrap().sent, 1);
    let stdin = sender.read("stdin");
    assert!(
        stdin.contains("your 1 hour pass is recorded") && stdin.contains("Help 0700 000 000"),
        "{stdin}"
    );
}
