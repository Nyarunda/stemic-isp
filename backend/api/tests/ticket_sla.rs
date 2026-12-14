//! T4: SLA targets, the due-time clock, pause while waiting for the customer,
//! one-time escalation, the SLA report and what it must never contain.
#![allow(clippy::unwrap_used)]
mod common;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, PASSWORD};
use http_body_util::BodyExt;
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

/// These tests change table-level settings to age tickets, which can deadlock with
/// the others' ticket writes, so they take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixture {
    tenant: Uuid,
    owner: String,
    customer: Value,
    category: Value,
}

async fn fixture(app: &common::TestApp) -> Fixture {
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let customer = app
        .post(
            "/api/customers",
            Some(&owner),
            json!({"name":"Sla Customer","phone":"0712345678"}),
        )
        .await;
    assert_eq!(customer.status, StatusCode::CREATED, "{:?}", customer.body);
    let categories = app.get("/api/tickets/categories", &owner).await;
    Fixture {
        tenant,
        owner,
        customer: customer.body["id"].clone(),
        category: categories.body[0]["id"].clone(),
    }
}

async fn ticket(app: &common::TestApp, f: &Fixture, priority: &str, subject: &str) -> Value {
    let created = app
        .post(
            "/api/tickets",
            Some(&f.owner),
            json!({"subject":subject,"category_id":f.category,"customer_id":f.customer,
                   "priority":priority,"message":"Secret message body"}),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    created.body
}

async fn fetch(app: &common::TestApp, f: &Fixture, id: &Value) -> Value {
    let r = app
        .get(&format!("/api/tickets/{}", id.as_str().unwrap()), &f.owner)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // The detail view wraps the ticket; the list and create views are flat.
    r.body.get("ticket").cloned().unwrap_or(r.body)
}

async fn patch(app: &common::TestApp, f: &Fixture, t: &Value, body: Value) -> Value {
    let mut body = body;
    body["revision"] = t["revision"].clone();
    // A parallel test's table-level change can make the database cancel this request; try again.
    let mut r = None;
    for _ in 0..5 {
        let x = app
            .call(
                Method::PATCH,
                &format!("/api/tickets/{}", t["id"].as_str().unwrap()),
                Some(&f.owner),
                Some(body.clone()),
            )
            .await;
        let retry = x.status == StatusCode::INTERNAL_SERVER_ERROR;
        r = Some(x);
        if !retry {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    let r = r.unwrap();
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body
}

/// GET returning the raw text (a CSV is not JSON).
async fn raw_get(app: &common::TestApp, path: &str, cookie: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn at(v: &Value, key: &str) -> OffsetDateTime {
    OffsetDateTime::parse(v[key].as_str().unwrap(), &Rfc3339).unwrap()
}

/// Moves a ticket's whole timeline into the past, as if `hours` had gone by.
/// The test replaces triggers and policies inside one transaction, so nothing
/// outside it ever sees the change.
async fn age(app: &common::TestApp, id: &Value, hours: i32) {
    // The table-level changes can deadlock with other tests running in parallel; try again.
    for attempt in 0..8 {
        match age_once(app, id, hours).await {
            Ok(()) => return,
            Err(e) if attempt < 7 => {
                eprintln!("retrying age after: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
            Err(e) => panic!("age failed: {e}"),
        }
    }
}

async fn age_once(app: &common::TestApp, id: &Value, hours: i32) -> Result<(), sqlx::Error> {
    let mut tx = app.migrator_pool.begin().await?;
    sqlx::query("ALTER TABLE isp.tickets DISABLE TRIGGER ticket_status_guard")
        .execute(&mut *tx)
        .await?;
    sqlx::query("CREATE POLICY test_age ON isp.tickets FOR ALL TO isp_migrator USING (true) WITH CHECK (true)")
        .execute(&mut *tx)
        .await?;
    let h = format!("{hours} hours");
    sqlx::query(
        "UPDATE isp.tickets SET created_at = created_at - $2::interval, \
         first_response_due_at = first_response_due_at - $2::interval, \
         resolution_due_at = resolution_due_at - $2::interval, \
         sla_paused_at = sla_paused_at - $2::interval WHERE id = $1",
    )
    .bind(id.as_str().unwrap().parse::<Uuid>().unwrap())
    .bind(&h)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DROP POLICY test_age ON isp.tickets")
        .execute(&mut *tx)
        .await?;
    sqlx::query("ALTER TABLE isp.tickets ENABLE TRIGGER ticket_status_guard")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Holds queued notices back a day so a sending pass in another test never picks them up.
async fn postpone(app: &common::TestApp, tenant: Uuid) {
    let scope = Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
    sqlx::query(
        "UPDATE isp.sms_notices SET next_attempt_at = now() + interval '1 day' WHERE tenant_id = $1",
    )
    .bind(tenant)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn notices(app: &common::TestApp, tenant: Uuid) -> Vec<String> {
    let scope = Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT body FROM isp.sms_notices WHERE tenant_id = $1 AND kind = 'ticket_escalation'",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    rows
}

#[tokio::test]
async fn due_times_follow_priority_targets_and_the_settings() {
    let _turn = TURN.lock().await;
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    // Built-in defaults: normal is 4 h to respond and 24 h to resolve.
    let t = ticket(&app, &f, "normal", "Default targets").await;
    assert_eq!(
        at(&t, "first_response_due_at") - at(&t, "created_at"),
        Duration::hours(4)
    );
    assert_eq!(
        at(&t, "resolution_due_at") - at(&t, "created_at"),
        Duration::hours(24)
    );
    assert_eq!(fetch(&app, &f, &t["id"]).await["sla_state"], "ok");

    // A new priority moves both due times by the difference in targets.
    let urgent = patch(&app, &f, &t, json!({"priority":"urgent"})).await;
    assert_eq!(
        at(&urgent, "first_response_due_at") - at(&urgent, "created_at"),
        Duration::minutes(30)
    );
    assert_eq!(
        at(&urgent, "resolution_due_at") - at(&urgent, "created_at"),
        Duration::hours(4)
    );

    // Settings: validation, then new tickets use the ISP's own numbers.
    let current = app.get("/api/tickets/sla", &f.owner).await;
    assert_eq!(current.status, StatusCode::OK, "{:?}", current.body);
    let mut targets = current.body["targets"].clone();
    assert_eq!(targets.as_array().unwrap().len(), 4);
    let put = |targets: Value, phone: Value| {
        let cookie = f.owner.clone();
        let app = &app;
        async move {
            app.call(
                Method::PUT,
                "/api/tickets/sla",
                Some(&cookie),
                Some(json!({"targets":targets,"escalation_phone":phone})),
            )
            .await
        }
    };
    let mut bad = targets.clone();
    bad[0]["first_response_minutes"] = json!(90);
    bad[0]["resolution_minutes"] = json!(60);
    assert_eq!(put(bad, Value::Null).await.status, StatusCode::BAD_REQUEST);
    let mut tiny = targets.clone();
    tiny[0]["first_response_minutes"] = json!(1);
    assert_eq!(put(tiny, Value::Null).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        put(targets.clone(), json!("12345")).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put(json!([]), Value::Null).await.status,
        StatusCode::BAD_REQUEST
    );
    for target in targets.as_array_mut().unwrap() {
        if target["priority"] == "low" {
            target["first_response_minutes"] = json!(10);
            target["resolution_minutes"] = json!(60);
        }
    }
    let saved = put(targets, json!("0712000111")).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["escalation_phone"], "+254712000111");
    let low = ticket(&app, &f, "low", "Own targets").await;
    assert_eq!(
        at(&low, "first_response_due_at") - at(&low, "created_at"),
        Duration::minutes(10)
    );
    assert_eq!(
        at(&low, "resolution_due_at") - at(&low, "created_at"),
        Duration::hours(1)
    );

    // Support staff may read tickets but not the settings or the contact.
    let email = format!("{}@isp.test", unique("support"));
    app.invite_member(&f.owner, &email, "support").await;
    let support = app.login(&email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/tickets/sla", &support).await.status,
        StatusCode::FORBIDDEN
    );
    let denied = app
        .call(
            Method::PUT,
            "/api/tickets/sla",
            Some(&support),
            Some(json!({"targets":current.body["targets"],"escalation_phone":null})),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn waiting_for_the_customer_pauses_the_clock_and_a_reopen_restarts_it() {
    let _turn = TURN.lock().await;
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    let t = ticket(&app, &f, "normal", "Pause me").await;
    let waiting = patch(&app, &f, &t, json!({"status":"pending_customer"})).await;
    assert!(waiting["sla_paused_at"].is_string());
    assert_eq!(waiting["sla_state"], "paused");
    // Two hours pass while we wait; resuming adds them to both due times.
    age(&app, &t["id"], 2).await;
    let before = fetch(&app, &f, &t["id"]).await;
    let resumed = patch(&app, &f, &before, json!({"status":"in_progress"})).await;
    assert!(resumed["sla_paused_at"].is_null());
    assert!(resumed["sla_paused_seconds"].as_i64().unwrap() >= 2 * 3600 - 5);
    let moved = at(&resumed, "resolution_due_at") - at(&before, "resolution_due_at");
    assert!(
        moved >= Duration::minutes(119),
        "due time moved only {moved}"
    );
    assert_eq!(resumed["sla_state"], "ok");

    // Resolved tickets are done; reopening gives a fresh resolution target.
    let done = patch(&app, &f, &resumed, json!({"status":"resolved"})).await;
    assert_eq!(done["sla_state"], "done");
    let reopened = patch(&app, &f, &done, json!({"status":"open"})).await;
    assert!(at(&reopened, "resolution_due_at") > OffsetDateTime::now_utc() + Duration::hours(23));
    assert_eq!(reopened["escalation_level"], 0);
}

#[tokio::test]
async fn a_late_ticket_is_escalated_once_per_level_and_texts_only_its_number() {
    let _turn = TURN.lock().await;
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    let targets = app.get("/api/tickets/sla", &f.owner).await.body["targets"].clone();
    let saved = app
        .call(
            Method::PUT,
            "/api/tickets/sla",
            Some(&f.owner),
            Some(json!({"targets":targets,"escalation_phone":"0712000222"})),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    // Texts go out only when the ISP has SMS switched on.
    let sms = app
        .call(
            Method::PUT,
            "/api/sms/settings",
            Some(&f.owner),
            Some(
                json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null,
                "receipts_enabled": true, "passes_enabled": true, "daily_cap": 200}),
            ),
        )
        .await;
    assert_eq!(sms.status, StatusCode::OK, "{:?}", sms.body);
    let on_time = ticket(&app, &f, "normal", "Fine").await;
    let late = ticket(&app, &f, "high", "Customer Secret Subject").await;
    // High: respond in 1 h, resolve in 8 h. Three hours on, it is late.
    age(&app, &late["id"], 3).await;
    let listed = app.get("/api/tickets?overdue=true", &f.owner).await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    let items = listed.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "only the late ticket is late");
    assert_eq!(items[0]["id"], late["id"]);
    assert_eq!(items[0]["sla_state"], "breached");
    let by_due = app.get("/api/tickets?sort=due", &f.owner).await;
    assert_eq!(
        by_due.body["items"][0]["id"], late["id"],
        "most urgent first"
    );
    let dash = app.get("/api/dashboard/summary", &f.owner).await;
    assert_eq!(dash.body["tickets"]["late"], 1);
    assert_eq!(dash.body["tickets"]["attention"][0]["id"], late["id"]);

    isp_api::ticket_escalation::run(&app.state).await.unwrap();
    let level1 = fetch(&app, &f, &late["id"]).await;
    assert_eq!(level1["escalation_level"], 1);
    assert_eq!(fetch(&app, &f, &on_time["id"]).await["escalation_level"], 0);
    assert!(
        notices(&app, f.tenant).await.is_empty(),
        "no text at level 1"
    );
    // Running again changes nothing.
    isp_api::ticket_escalation::run(&app.state).await.unwrap();
    assert_eq!(fetch(&app, &f, &late["id"]).await["escalation_level"], 1);

    // Past due by a full resolution target (8 h) it escalates again, and texts once.
    age(&app, &late["id"], 9).await;
    isp_api::ticket_escalation::run(&app.state).await.unwrap();
    postpone(&app, f.tenant).await;
    isp_api::ticket_escalation::run(&app.state).await.unwrap();
    postpone(&app, f.tenant).await;
    assert_eq!(fetch(&app, &f, &late["id"]).await["escalation_level"], 2);
    let texts = notices(&app, f.tenant).await;
    assert_eq!(texts.len(), 1, "one text per ticket");
    let number = late["number"].as_i64().unwrap();
    assert_eq!(
        texts[0],
        format!(
            "Stemic: support ticket #{number} is well past its target. Open Support to review."
        )
    );
    assert!(!texts[0].contains("Secret"));

    let events = app
        .get(
            &format!("/api/tickets/{}", late["id"].as_str().unwrap()),
            &f.owner,
        )
        .await
        .body
        .to_string();
    assert_eq!(events.matches("sla_breached").count(), 1);
    assert_eq!(events.matches("\"escalated\"").count(), 1);
    // Escalation notifies; it never changes status, priority or assignee.
    let after = fetch(&app, &f, &late["id"]).await;
    assert_eq!(after["status"], "open");
    assert_eq!(after["priority"], "high");
    assert!(after["assignee_user_id"].is_null());

    // A reopened ticket starts again at level 0.
    let done = patch(&app, &f, &after, json!({"status":"resolved"})).await;
    let reopened = patch(&app, &f, &done, json!({"status":"open"})).await;
    assert_eq!(reopened["escalation_level"], 0);
}

#[tokio::test]
async fn the_sla_report_has_outcomes_and_never_the_message_or_subject() {
    let _turn = TURN.lock().await;
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    let t = ticket(&app, &f, "high", "Private Subject Text").await;
    age(&app, &t["id"], 3).await;
    let now = OffsetDateTime::now_utc();
    let day = |d: OffsetDateTime| format!("{}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day());
    let from = day(now - Duration::days(1));
    let to = day(now + Duration::days(1));
    let (status, text) = raw_get(
        &app,
        &format!("/api/reports/export/sla?from={from}&to={to}"),
        &f.owner,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        text.starts_with("ticket,priority,category,status,created,"),
        "{text}"
    );
    assert!(text.contains(&format!("\n{},high,", t["number"])), "{text}");
    assert!(text.contains(",missed,open"), "{text}");
    for secret in [
        "Private Subject",
        "Secret message",
        "Sla Customer",
        "0712345678",
    ] {
        assert!(!text.contains(secret), "the report leaked {secret}");
    }
    // Another ISP never sees these tickets.
    let other = fixture(&app).await;
    let (_, theirs) = raw_get(
        &app,
        &format!("/api/reports/export/sla?from={from}&to={to}"),
        &other.owner,
    )
    .await;
    assert!(!theirs.contains("high"));
}
