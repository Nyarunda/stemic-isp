//! T5: network incidents from stored router health. Opens only after three bad
//! observations spanning five minutes, resolves after two good ones, counts each
//! observation once, links a ticket that follows the SLA clock, and never leaks
//! router addresses or credentials.
#![allow(clippy::unwrap_used)]
mod common;
use axum::http::{Method, StatusCode};
use common::{unique, PASSWORD};
use isp_api::db::{self, Scope};
use isp_api::network_incidents;
use serde_json::{json, Value};
use uuid::Uuid;

struct Fixture {
    tenant: Uuid,
    owner: String,
}

async fn fixture(app: &common::TestApp) -> Fixture {
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    Fixture {
        tenant,
        owner: app.owner_session(&email).await,
    }
}

async fn router(app: &common::TestApp, f: &Fixture, name: &str, ip: &str) -> (Uuid, i64) {
    let created = app
        .post(
            "/api/routers",
            Some(&f.owner),
            json!({"metadata":{"name":name,"site":"Lab"},
                   "connection":{"management_ip":ip,"api_port":8729,
                                 "tls_fingerprint":"ab".repeat(32),
                                 "username":"lab-reader","password":"test-only router password"}}),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    (
        created.body["id"].as_str().unwrap().parse().unwrap(),
        created.body["revision"].as_i64().unwrap(),
    )
}

/// Stores a new latest observation, captured `minutes_ago` minutes ago.
async fn observe(
    app: &common::TestApp,
    f: &Fixture,
    router: (Uuid, i64),
    result: &str,
    cpu: i16,
    minutes_ago: i32,
) {
    let scope = Scope {
        tenant_id: Some(f.tenant),
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
    let ok = result == "ok";
    sqlx::query(
        "INSERT INTO isp.router_observations (tenant_id, router_id, observation_id, router_revision, \
             trust_revision, captured_at, expires_at, complete, result, cpu_percent, memory_percent, \
             version_major, version_minor, version_patch, interface_count, package_count) \
         VALUES ($1, $2, $3, $4, $4, now() - make_interval(mins => $5), \
                 now() - make_interval(mins => $5) + interval '2 minutes', $6, $7, \
                 CASE WHEN $6 THEN $8 END, CASE WHEN $6 THEN 40::smallint END, \
                 CASE WHEN $6 THEN 7 END, CASE WHEN $6 THEN 16 END, CASE WHEN $6 THEN 2 END, \
                 CASE WHEN $6 THEN 4 END, CASE WHEN $6 THEN 5 END) \
         ON CONFLICT (tenant_id, router_id) DO UPDATE SET observation_id = EXCLUDED.observation_id, \
             captured_at = EXCLUDED.captured_at, expires_at = EXCLUDED.expires_at, \
             complete = EXCLUDED.complete, result = EXCLUDED.result, cpu_percent = EXCLUDED.cpu_percent, \
             memory_percent = EXCLUDED.memory_percent, version_major = EXCLUDED.version_major, \
             version_minor = EXCLUDED.version_minor, version_patch = EXCLUDED.version_patch, \
             interface_count = EXCLUDED.interface_count, package_count = EXCLUDED.package_count",
    )
    .bind(f.tenant)
    .bind(router.0)
    .bind(Uuid::new_v4())
    .bind(router.1)
    .bind(minutes_ago)
    .bind(ok)
    .bind(result)
    .bind(cpu)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    network_incidents::run(&app.state).await.unwrap();
}

async fn incidents(app: &common::TestApp, f: &Fixture, query: &str) -> Value {
    let r = app
        .get(&format!("/api/network/incidents{query}"), &f.owner)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body
}

#[tokio::test]
async fn incidents_open_and_resolve_on_evidence_and_open_a_ticket() {
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    let core = router(&app, &f, "Core", "192.168.88.1").await;

    // Nothing is checking routers yet: say so instead of an empty all-clear.
    let none = incidents(&app, &f, "").await;
    assert_eq!(none["checks_active"], false);
    assert_eq!(none["items"].as_array().unwrap().len(), 0);

    // Old observations say nothing about now and are never counted.
    observe(&app, &f, core, "timeout", 0, 30).await;
    assert_eq!(
        incidents(&app, &f, "").await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Two bad reads are not enough, and neither are three inside five minutes.
    observe(&app, &f, core, "timeout", 0, 8).await;
    observe(&app, &f, core, "timeout", 0, 7).await;
    observe(&app, &f, core, "timeout", 0, 6).await;
    let early = incidents(&app, &f, "").await;
    assert_eq!(early["checks_active"], true);
    assert_eq!(early["items"].as_array().unwrap().len(), 0, "{early}");
    // The same observation is never counted twice.
    network_incidents::run(&app.state).await.unwrap();
    network_incidents::run(&app.state).await.unwrap();
    assert_eq!(
        incidents(&app, &f, "").await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // A fourth read, now five minutes after the first of this run, opens it.
    observe(&app, &f, core, "timeout", 0, 3).await;
    let opened = incidents(&app, &f, "").await;
    let items = opened["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{opened}");
    assert_eq!(items[0]["kind"], "unreachable");
    assert_eq!(items[0]["state"], "open");
    assert_eq!(items[0]["router_name"], "Core");
    assert!(
        items[0]["ticket_id"].is_string(),
        "an automatic ticket is linked"
    );
    let incident = items[0]["id"].as_str().unwrap().to_string();
    let ticket_id = items[0]["ticket_id"].as_str().unwrap().to_string();
    // More bad reads change nothing: still one incident, one ticket.
    observe(&app, &f, core, "timeout", 0, 2).await;
    assert_eq!(
        incidents(&app, &f, "").await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let tickets = app.get("/api/tickets?source=system", &f.owner).await;
    assert_eq!(tickets.body["total"], 1, "{:?}", tickets.body);
    let ticket = &tickets.body["items"][0];
    assert_eq!(ticket["priority"], "high");
    assert_eq!(ticket["source"], "system");
    assert_eq!(ticket["router_id"], core.0.to_string());
    assert!(
        ticket["first_response_due_at"].is_string(),
        "the SLA clock applies"
    );
    assert!(ticket["subject"].as_str().unwrap().contains("Core"));

    // Staff acknowledge once; only people who manage routers may.
    let tech_email = format!("{}@isp.test", unique("tech"));
    app.invite_member(&f.owner, &tech_email, "technician").await;
    let tech = app.login(&tech_email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/network/incidents", &tech).await.status,
        StatusCode::OK
    );
    let denied = app
        .post(
            &format!("/api/network/incidents/{incident}/acknowledge"),
            Some(&tech),
            json!({}),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let ack = app
        .post(
            &format!("/api/network/incidents/{incident}/acknowledge"),
            Some(&f.owner),
            json!({}),
        )
        .await;
    assert_eq!(ack.status, StatusCode::OK, "{:?}", ack.body);
    assert!(ack.body["acknowledged_at"].is_string());
    let again = app
        .post(
            &format!("/api/network/incidents/{incident}/acknowledge"),
            Some(&f.owner),
            json!({}),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    // It already has a ticket, so opening another is refused.
    let second = app
        .post(
            &format!("/api/network/incidents/{incident}/ticket"),
            Some(&f.owner),
            json!({}),
        )
        .await;
    assert_eq!(second.status, StatusCode::CONFLICT);

    // One good read is not enough; two resolve it, with a note on the ticket.
    observe(&app, &f, core, "ok", 10, 1).await;
    assert_eq!(
        incidents(&app, &f, "?state=open").await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    observe(&app, &f, core, "ok", 10, 0).await;
    assert_eq!(
        incidents(&app, &f, "?state=open").await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let resolved = incidents(&app, &f, "?state=resolved").await;
    assert_eq!(resolved["items"][0]["state"], "resolved");
    let detail = app
        .get(&format!("/api/tickets/{ticket_id}"), &f.owner)
        .await;
    assert!(detail.body.to_string().contains("healthy again"));
    assert_eq!(
        detail.body["ticket"]["status"], "open",
        "staff close the ticket"
    );

    // Nothing private reaches staff screens or the ticket.
    let everything = format!("{} {}", incidents(&app, &f, "").await, detail.body);
    for secret in [
        "192.168.88.1",
        &"ab".repeat(32),
        "lab-reader",
        "test-only router password",
    ] {
        assert!(!everything.contains(secret), "leaked {secret}");
    }

    // Another ISP sees none of it.
    let other = fixture(&app).await;
    assert_eq!(
        incidents(&app, &other, "").await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn overload_counts_and_an_isp_can_turn_automatic_tickets_off() {
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    let edge = router(&app, &f, "Edge", "192.168.88.2").await;
    let targets = app.get("/api/tickets/sla", &f.owner).await.body["targets"].clone();
    let off = app
        .call(
            Method::PUT,
            "/api/tickets/sla",
            Some(&f.owner),
            Some(json!({"targets":targets,"escalation_phone":null,"incident_tickets":false})),
        )
        .await;
    assert_eq!(off.status, StatusCode::OK, "{:?}", off.body);
    assert_eq!(off.body["incident_tickets"], false);
    for minutes in [9, 7, 5, 3] {
        observe(&app, &f, edge, "ok", 92, minutes).await;
    }
    let list = incidents(&app, &f, "?state=open").await;
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{list}");
    assert_eq!(items[0]["kind"], "overloaded");
    assert!(
        items[0]["ticket_id"].is_null(),
        "no automatic ticket when turned off"
    );
    assert_eq!(
        app.get("/api/tickets?source=system", &f.owner).await.body["total"],
        0
    );
    let dash = app.get("/api/dashboard/summary", &f.owner).await;
    assert_eq!(dash.body["routers"]["with_incidents"], 1);

    // Staff can still open one by hand, once.
    let id = items[0]["id"].as_str().unwrap();
    let made = app
        .post(
            &format!("/api/network/incidents/{id}/ticket"),
            Some(&f.owner),
            json!({}),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{:?}", made.body);
    assert!(made.body["ticket_number"].is_number());
    let by_hand = app.get("/api/tickets?source=staff", &f.owner).await;
    assert_eq!(by_hand.body["total"], 1);
    assert_eq!(by_hand.body["items"][0]["priority"], "normal");
    let twice = app
        .post(
            &format!("/api/network/incidents/{id}/ticket"),
            Some(&f.owner),
            json!({}),
        )
        .await;
    assert_eq!(twice.status, StatusCode::CONFLICT);
    assert_eq!(
        app.get("/api/network/incidents?state=bogus", &f.owner)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn the_support_line_is_texted_once_when_a_site_goes_down_and_once_when_it_is_back() {
    let Some(app) = common::setup().await else {
        return;
    };
    let f = fixture(&app).await;
    let core = router(&app, &f, "Core", "192.168.88.3").await;
    let notices = || async {
        let scope = Scope {
            tenant_id: Some(f.tenant),
            system_worker: true,
            ..Scope::default()
        };
        let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT phone, body FROM isp.sms_notices WHERE tenant_id = $1 AND kind = 'network_alert' ORDER BY created_at",
        )
        .bind(f.tenant)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows
    };
    // SMS on and a support number set.
    let settings = json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null,
        "receipts_enabled": true, "passes_enabled": true, "daily_cap": 200});
    let saved = app
        .call(
            Method::PUT,
            "/api/sms/settings",
            Some(&f.owner),
            Some(settings),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let targets = app.get("/api/tickets/sla", &f.owner).await.body["targets"].clone();
    let sla = app
        .call(
            Method::PUT,
            "/api/tickets/sla",
            Some(&f.owner),
            Some(json!({"targets":targets,"escalation_phone":"+254712345678","incident_tickets":true})),
        )
        .await;
    assert_eq!(sla.status, StatusCode::OK, "{:?}", sla.body);

    for minutes in [9, 7, 5, 3] {
        observe(&app, &f, core, "timeout", 0, minutes).await;
    }
    let down = notices().await;
    assert_eq!(down.len(), 1, "{down:?}");
    assert_eq!(down[0].0, "+254712345678");
    assert!(down[0].1.contains("Core") && down[0].1.contains("not answering"));
    // More bad reads do not text again.
    observe(&app, &f, core, "timeout", 0, 2).await;
    assert_eq!(notices().await.len(), 1);
    // Two good reads resolve it and send exactly one "back online" text.
    observe(&app, &f, core, "ok", 10, 1).await;
    observe(&app, &f, core, "ok", 10, 0).await;
    let all = notices().await;
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[1].1.contains("back online"));
    // Leave nothing pending for other tests' sender runs to count.
    let scope = Scope {
        tenant_id: Some(f.tenant),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
    sqlx::query(
        "UPDATE isp.sms_notices SET state = 'skipped' WHERE tenant_id = $1 AND state = 'queued'",
    )
    .bind(f.tenant)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
