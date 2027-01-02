//! RADIUS authorization (roadmap 20): off without a token, refuses everything
//! that is not a redeemed voucher used by its first device, starts the clock
//! once, never grants more on reconnect, and stays inside one ISP.
#![allow(clippy::unwrap_used, dead_code)]

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD, RADIUS_TOKEN};
use http_body_util::BodyExt;
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use tower::ServiceExt;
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
            "duration_minutes": 5, "down_kbps": 5000, "up_kbps": 2000}}),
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

async fn ask(app: &TestApp, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/radius/authorize")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .router
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn login(nas: &str, code: &str, mac: &str) -> Value {
    json!({"username": code, "password": code, "calling_station_id": mac,
        "nas_identifier": nas})
}

async fn grants(app: &TestApp, tenant: Uuid) -> i64 {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.hotspot_access_grants")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

async fn redeemed_code(app: &TestApp, isp: &Isp, slug: &str, plan: Uuid, agent: Uuid) -> String {
    let made = batch(app, isp, agent, plan, 1, &unique("radius-batch")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let code = made.body["codes"][0].as_str().unwrap().to_string();
    let r = redeem(app, slug, &code, "0711222333").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    code
}

#[tokio::test]
async fn a_redeemed_voucher_logs_in_once_keeps_its_end_time_and_binds_to_its_device() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let code = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let mac = "AA:BB:CC:00:11:22";

    // Not issued a token: refused. No token configured would be 404 (not testable here).
    let (s, _) = ask(&app, Some("wrong-token"), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = ask(&app, None, login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(grants(&app, isp.tenant).await, 0);

    // First login starts the clock: five minutes minus the safety margin.
    let (s, body) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    let first = body["reply:Session-Timeout"]["value"][0].as_i64().unwrap();
    assert_eq!(first, 5 * 60 - 30);
    assert_eq!(grants(&app, isp.tenant).await, 1);

    // The same device again: only what is left, never more, and still one grant.
    let (s, body) = ask(
        &app,
        Some(RADIUS_TOKEN),
        login(&nas, &code.to_lowercase(), "aa-bb-cc-00-11-22"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    assert!(body["reply:Session-Timeout"]["value"][0].as_i64().unwrap() <= first);
    assert_eq!(grants(&app, isp.tenant).await, 1);

    // Another device cannot use the same pass.
    let (s, _) = ask(
        &app,
        Some(RADIUS_TOKEN),
        login(&nas, &code, "de:ad:be:ef:00:01"),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unredeemed_wrong_or_foreign_codes_and_bad_requests_are_all_refused_alike() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let (other, ..) = setup_isp(&app).await;
    let other_nas = nas_for(&app, &other.owner, other.tenant).await;
    let made = batch(&app, &isp, agent, plan, 1, &unique("radius-batch")).await;
    let unredeemed = made.body["codes"][0].as_str().unwrap().to_string();
    let code = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let mac = "AA:BB:CC:00:11:33";

    let mut answers = Vec::new();
    for body in [
        login(&nas, &unredeemed, mac),
        login(&nas, "ABCDEFGHJKMN", mac),
        // A router that does not exist, and another ISP's router, are not ours.
        login(
            &format!("stemic-{}-{}", isp.tenant, Uuid::new_v4()),
            &code,
            mac,
        ),
        login(
            &format!(
                "stemic-{}-{}",
                isp.tenant,
                other_nas
                    .rsplit_once('-')
                    .map(|_| &other_nas[other_nas.len() - 36..])
                    .unwrap()
            ),
            &code,
            mac,
        ),
        // A real code, but presented to another ISP.
        login(&other_nas, &code, mac),
        // Not a tenant address, not a device address, password differs from user.
        json!({"username": code, "password": code, "calling_station_id": mac, "nas_identifier": "router-1"}),
        login(&nas, &code, "not-a-mac"),
        json!({"username": code, "password": "ABCDEFGHJKMN", "calling_station_id": mac,
            "nas_identifier": nas}),
    ] {
        let (s, b) = ask(&app, Some(RADIUS_TOKEN), body).await;
        answers.push((s, b));
    }
    for a in &answers {
        assert_eq!(a, &(StatusCode::UNAUTHORIZED, json!({"error": "refused"})));
    }
    assert_eq!(grants(&app, isp.tenant).await, 0);
    assert_eq!(grants(&app, other.tenant).await, 0);

    // Guessing from one device is cut off, even for a good code afterwards.
    let spam = "AA:BB:CC:99:99:99";
    for _ in 0..10 {
        ask(&app, Some(RADIUS_TOKEN), login(&nas, "ABCDEFGHJKMN", spam)).await;
    }
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, spam)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);
    let _ = PASSWORD;
}

async fn paid_order(app: &TestApp, slug: &str, plan: Uuid, phone: &str) -> String {
    let base = format!("/api/public/portal/{slug}");
    let created = app
        .call(
            Method::POST,
            &format!("{base}/orders"),
            None,
            Some(
                json!({"plan_id": plan, "phone": phone, "idempotency_key": unique("radius-order")}),
            ),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap().to_string();
    let paid = app
        .call(
            Method::POST,
            &format!("{base}/orders/{id}/mock-pay"),
            None,
            None,
        )
        .await;
    assert_eq!(paid.status, StatusCode::OK, "{:?}", paid.body);
    id
}

#[tokio::test]
async fn a_paid_portal_order_gets_a_code_that_logs_in_with_the_plan_speeds() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, _) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let (other, other_slug, ..) = setup_isp(&app).await;
    let other_nas = nas_for(&app, &other.owner, other.tenant).await;
    let base = format!("/api/public/portal/{slug}");

    // Unpaid: no code.
    let pending = app
        .call(
            Method::POST,
            &format!("{base}/orders"),
            None,
            Some(json!({"plan_id": plan, "phone": "0712 555 001", "idempotency_key": unique("radius-order")})),
        )
        .await;
    let pending_id = pending.body["id"].as_str().unwrap().to_string();
    let none = app
        .call(
            Method::POST,
            &format!("{base}/orders/{pending_id}/access-code"),
            None,
            None,
        )
        .await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);

    let order = paid_order(&app, &slug, plan, "0712 555 002").await;
    // Another ISP's portal cannot hand out this order's code.
    let foreign = app
        .call(
            Method::POST,
            &format!("/api/public/portal/{other_slug}/orders/{order}/access-code"),
            None,
            None,
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    let first = app
        .call(
            Method::POST,
            &format!("{base}/orders/{order}/access-code"),
            None,
            None,
        )
        .await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    let code1 = first.body["code"].as_str().unwrap().to_string();
    let second = app
        .call(
            Method::POST,
            &format!("{base}/orders/{order}/access-code"),
            None,
            None,
        )
        .await;
    let code2 = second.body["code"].as_str().unwrap().to_string();
    assert_ne!(code1, code2);

    let mac = "AA:BB:CC:00:22:44";
    // The replaced code no longer works; the new one does, with the plan's speeds.
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code1, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, body) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code2, mac)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    // Time starts at payment for a portal order, so a login moments after paying gets
    // the full five minutes less the margin (give or take rounding).
    let t = body["reply:Session-Timeout"]["value"][0].as_i64().unwrap();
    assert!((268..=272).contains(&t), "{t}");
    assert_eq!(body["reply:Mikrotik-Rate-Limit"]["value"][0], "2000k/5000k");
    // The same code does not work for another ISP's routers.
    let (s, _) = ask(
        &app,
        Some(RADIUS_TOKEN),
        login(&other_nas, &code2, "AA:BB:CC:00:22:55"),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Once the pass is in use, its code can no longer be replaced.
    let locked = app
        .call(
            Method::POST,
            &format!("{base}/orders/{order}/access-code"),
            None,
            None,
        )
        .await;
    assert_eq!(locked.status, StatusCode::CONFLICT);

    // Before use, a lost code can be replaced a few times, then it stops.
    let order2 = paid_order(&app, &slug, plan, "0712 555 003").await;
    let mut last = StatusCode::OK;
    for _ in 0..6 {
        last = app
            .call(
                Method::POST,
                &format!("{base}/orders/{order2}/access-code"),
                None,
                None,
            )
            .await
            .status;
    }
    assert_eq!(last, StatusCode::CONFLICT);
}

/// The router identifier a real router would send, for a router this ISP added.
async fn nas_for(app: &TestApp, cookie: &str, tenant: Uuid) -> String {
    let octet = 1 + (Uuid::new_v4().as_u128() % 250) as u8;
    let reply = app
        .post(
            "/api/routers",
            Some(cookie),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {
                    "management_ip": format!("10.9.0.{octet}"), "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32),
                    "username": "lab-reader", "password": "test-only password"
                }
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    format!("stemic-{tenant}-{}", reply.body["id"].as_str().unwrap())
}

#[tokio::test]
async fn router_preview_is_text_only_carries_the_identity_and_no_secret() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app).await;
    let nas = nas_for(&app, &a.owner, a.tenant).await;
    let router = nas.rsplit('-').take(5).collect::<Vec<_>>();
    let router_id = format!(
        "{}-{}-{}-{}-{}",
        router[4], router[3], router[2], router[1], router[0]
    );
    let r = app
        .get(
            &format!("/api/routers/{router_id}/radius-preview?radius_address=10.0.0.5"),
            &a.owner,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["preview_only"], true);
    assert_eq!(r.body["nas_identifier"], nas);
    let text = r.body["text"].as_str().unwrap();
    assert!(text.contains(&nas) && text.contains("address=10.0.0.5"));
    assert!(text.contains("<SHARED_SECRET>"));
    assert!(!text.contains("test-only password"));
    // Another ISP cannot preview this router.
    let b = isp(&app).await;
    let other = app
        .get(
            &format!("/api/routers/{router_id}/radius-preview"),
            &b.owner,
        )
        .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
}

async fn account_hotspot(app: &TestApp, body: Value) -> StatusCode {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/radius/account")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {RADIUS_TOKEN}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    app.router.clone().oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn staff_see_who_is_online_end_sessions_and_block_a_device() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (mine, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &mine.owner, mine.tenant).await;
    let code = redeemed_code(&app, &mine, &slug, plan, agent).await;
    let mac = "AA:BB:CC:00:11:22";
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);
    let s = account_hotspot(
        &app,
        json!({"status": "Start", "session_id": "hs-1", "username": code,
               "nas_identifier": nas, "calling_station_id": mac,
               "input_octets": 10, "output_octets": 20, "session_seconds": 5}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Everyone who can read customers sees the session; no device address is ever shown.
    let online = call(&app, Method::GET, "/api/online", &mine.viewer, Value::Null).await;
    assert_eq!(online.status, StatusCode::OK, "{:?}", online.body);
    let item = &online.body["items"][0];
    assert_eq!(item["kind"], "hotspot");
    assert_eq!(item["session_id"], "hs-1");
    assert_eq!(item["device"].as_str().unwrap().len(), 8);
    assert!(!online.body.to_string().to_lowercase().contains("aa:bb"));

    // Only staff who manage customers can end a session or block.
    let denied = call(
        &app,
        Method::POST,
        "/api/online/hs-1/end",
        &mine.viewer,
        json!({}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let end = call(
        &app,
        Method::POST,
        "/api/online/hs-1/end",
        &mine.admin,
        json!({}),
    )
    .await;
    assert_eq!(end.status, StatusCode::OK, "{:?}", end.body);
    assert_eq!(end.body["queued"], 1);
    let unknown = call(
        &app,
        Method::POST,
        "/api/online/nope/end",
        &mine.admin,
        json!({}),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    // Block the device behind the session: refused at the next login, listed without its address.
    let blocked = call(
        &app,
        Method::POST,
        "/api/blocked-devices",
        &mine.admin,
        json!({"session_id": "hs-1", "note": "rogue"}),
    )
    .await;
    assert_eq!(blocked.status, StatusCode::CREATED, "{:?}", blocked.body);
    let id = blocked.body["id"].as_str().unwrap().to_string();
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = ask(
        &app,
        Some(RADIUS_TOKEN),
        login(&nas, &code, "aa-bb-cc-00-11-22"),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let typed = call(
        &app,
        Method::POST,
        "/api/blocked-devices",
        &mine.admin,
        json!({"mac": "DE:AD:BE:EF:00:01", "note": "typed"}),
    )
    .await;
    assert_eq!(typed.status, StatusCode::CREATED, "{:?}", typed.body);
    let again = call(
        &app,
        Method::POST,
        "/api/blocked-devices",
        &mine.admin,
        json!({"mac": "de-ad-be-ef-00-01"}),
    )
    .await;
    assert_eq!(again.body["already"], true);
    let bad = call(
        &app,
        Method::POST,
        "/api/blocked-devices",
        &mine.admin,
        json!({"mac": "nope"}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let list = call(
        &app,
        Method::GET,
        "/api/blocked-devices",
        &mine.viewer,
        Value::Null,
    )
    .await;
    assert_eq!(list.body["items"].as_array().unwrap().len(), 2);
    assert!(!list.body.to_string().to_lowercase().contains("de:ad"));

    // Unblocking lets the same device back in on the time it has left.
    let denied = call(
        &app,
        Method::DELETE,
        &format!("/api/blocked-devices/{id}"),
        &mine.viewer,
        Value::Null,
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let gone = call(
        &app,
        Method::DELETE,
        &format!("/api/blocked-devices/{id}"),
        &mine.admin,
        Value::Null,
    )
    .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);

    // Another ISP sees none of this.
    let other = isp(&app).await;
    let theirs = call(
        &app,
        Method::GET,
        "/api/blocked-devices",
        &other.viewer,
        Value::Null,
    )
    .await;
    assert_eq!(theirs.body["items"].as_array().unwrap().len(), 0);
    let online = call(&app, Method::GET, "/api/online", &other.viewer, Value::Null).await;
    assert_eq!(online.body["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_pass_can_be_used_on_as_many_devices_as_the_isp_allows_sharing_one_end_time() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let code = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let settings = |devices: i64| {
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "", "enabled": true, "devices_per_pass": devices})
    };
    for bad in [0, 6] {
        let r = call(
            &app,
            Method::PUT,
            "/api/portal-settings",
            &isp.admin,
            settings(bad),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    let saved = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        settings(2),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["devices_per_pass"], 2);

    let phone = "AA:BB:CC:00:11:22";
    let laptop = "AA:BB:CC:00:11:33";
    let third = "AA:BB:CC:00:11:44";
    let (s, body) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, phone)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    let first = body["reply:Session-Timeout"]["value"][0].as_i64().unwrap();
    // The second device joins and shares the same end time (no more than what is left).
    let (s, body) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, laptop)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
    assert!(body["reply:Session-Timeout"]["value"][0].as_i64().unwrap() <= first);
    assert_eq!(grants(&app, isp.tenant).await, 2);
    // A third is refused, and both known devices still log in.
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, third)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    for mac in [phone, laptop] {
        let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
        assert_eq!(s, StatusCode::OK);
    }
    assert_eq!(grants(&app, isp.tenant).await, 2);
}

#[tokio::test]
async fn the_same_session_id_on_two_routers_stays_two_sessions_and_is_never_ended_by_guess() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (mine, slug, plan, agent) = setup_isp(&app).await;
    let first = nas_for(&app, &mine.owner, mine.tenant).await;
    let second = nas_for(&app, &mine.owner, mine.tenant).await;
    let code = redeemed_code(&app, &mine, &slug, plan, agent).await;
    let mac = "AA:BB:CC:00:11:33";
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&first, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);
    for (nas, octets) in [(&first, 10), (&second, 99)] {
        let s = account_hotspot(
            &app,
            json!({"status": "Start", "session_id": "dup-1", "username": code,
                   "nas_identifier": nas, "calling_station_id": mac,
                   "input_octets": octets, "output_octets": 0, "session_seconds": 1}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }
    let rows: i64 = scoped_scalar(
        &app,
        &mine,
        "SELECT count(*) FROM isp.hotspot_sessions WHERE tenant_id = $1 AND session_id = 'dup-1'",
    )
    .await;
    assert_eq!(rows, 2, "each router keeps its own session");
    let biggest: i64 = scoped_scalar(
        &app,
        &mine,
        "SELECT max(input_octets) FROM isp.hotspot_sessions \
          WHERE tenant_id = $1 AND session_id = 'dup-1'",
    )
    .await;
    assert_eq!(biggest, 99);
    let ended = call(
        &app,
        Method::POST,
        "/api/online/dup-1/end",
        &mine.admin,
        json!({}),
    )
    .await;
    assert_eq!(ended.status, StatusCode::BAD_REQUEST, "{:?}", ended.body);
}

#[tokio::test]
async fn failed_logins_are_counted_under_a_keyed_code_never_the_device_address() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (mine, slug, plan, agent) = setup_isp(&app).await;
    // Issuing a voucher creates the ISP's keyed-code key.
    let _ = redeemed_code(&app, &mine, &slug, plan, agent).await;
    let nas = nas_for(&app, &mine.owner, mine.tenant).await;
    let mac = "AA:BB:CC:44:55:66";
    // Enough wrong codes to trip the per-device limit.
    for _ in 0..8 {
        let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, "NOPE-NOPE", mac)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let refs: Vec<String> = {
        let mut tx = isp_api::db::begin_scoped(
            &app.app_pool,
            &isp_api::db::Scope {
                tenant_id: Some(mine.tenant),
                system_worker: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let rows = sqlx::query_scalar(
            "SELECT ip FROM isp.voucher_attempts WHERE tenant_id = $1 AND NOT ok AND ip LIKE 'radius:%'",
        )
        .bind(mine.tenant)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        rows
    };
    assert!(!refs.is_empty());
    for r in &refs {
        let lower = r.to_lowercase();
        assert!(
            !lower.contains("aa:bb") && !lower.contains("aabbcc445566"),
            "raw address stored"
        );
        assert_eq!(
            r.len(),
            "radius:".len() + 64,
            "a keyed code, not an address"
        );
    }
    // The limit still works: the same device keeps its failures together, another does not share them.
    assert!(refs.iter().all(|r| r == &refs[0]), "one device, one code");
}

#[tokio::test]
async fn with_the_source_check_on_a_request_must_come_from_its_routers_tunnel_address() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let router_id = nas
        .rsplit_once('-')
        .map(|_| &nas[nas.len() - 36..])
        .unwrap();
    let code = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let mac = "AA:BB:CC:00:11:33";

    // The same API, with the check turned all the way on.
    let mut config = (*app.state.config).clone();
    config.radius_source_check = isp_api::routes::radius::SourceCheck::Enforce;
    let strict = TestApp {
        router: isp_api::app(isp_api::state::AppState::new(app.app_pool.clone(), config)),
        state: app.state.clone(),
        app_pool: app.app_pool.clone(),
        migrator_pool: app.migrator_pool.clone(),
    };
    let with_ip = |ip: &str| {
        let mut b = login(&nas, &code, mac);
        b["nas_ip"] = json!(ip);
        b
    };

    // A router with no tunnel peer has no address to come from.
    let (s, _) = ask(&strict, Some(RADIUS_TOKEN), with_ip("100.96.0.9")).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    let peer = app
        .post(
            &format!("/api/routers/{router_id}/wireguard"),
            Some(&isp.owner),
            json!({"public_key": STANDARD.encode(bytes), "expected_peer_id": null}),
        )
        .await;
    assert_eq!(peer.status, StatusCode::CREATED, "{:?}", peer.body);
    let tunnel = peer.body["desired_peer"]["tunnel_ip"]
        .as_str()
        .unwrap()
        .to_string();

    // Its own address is accepted; another address, junk and no address are not.
    let (s, body) = ask(&strict, Some(RADIUS_TOKEN), with_ip("100.96.250.250")).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{body:?}");
    let (s, _) = ask(&strict, Some(RADIUS_TOKEN), with_ip("not an address")).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = ask(&strict, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, body) = ask(&strict, Some(RADIUS_TOKEN), with_ip(&tunnel)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");

    // The ordinary test setup has the check off and still accepts an unchecked request.
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn with_the_plan_router_check_on_a_plan_is_sold_and_used_only_where_it_is_assigned() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, agent) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let router_id = nas[nas.len() - 36..].to_string();
    let code = redeemed_code(&app, &isp, &slug, plan, agent).await;
    let mac = "AA:BB:CC:00:11:44";

    let mut config = (*app.state.config).clone();
    config.plan_router_check = isp_api::routes::radius::SourceCheck::Enforce;
    let strict = TestApp {
        router: isp_api::app(isp_api::state::AppState::new(app.app_pool.clone(), config)),
        state: app.state.clone(),
        app_pool: app.app_pool.clone(),
        migrator_pool: app.migrator_pool.clone(),
    };
    let base = format!("/api/public/portal/{slug}");
    let offered = |page: &Value| {
        page["plans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"].as_str() == Some(&plan.to_string()))
    };
    let order =
        |key: String| json!({"plan_id": plan, "phone": "0711222444", "idempotency_key": key});

    // Assigned to no router: not offered, not sold, and a pass made before is not accepted.
    let page = strict.call(Method::GET, &base, None, None).await;
    assert_eq!(page.status, StatusCode::OK, "{:?}", page.body);
    assert!(!offered(&page.body));
    let refused = strict
        .call(
            Method::POST,
            &format!("{base}/orders"),
            None,
            Some(order(unique("plan-router"))),
        )
        .await;
    assert_ne!(refused.status, StatusCode::CREATED, "{:?}", refused.body);
    let (s, _) = ask(&strict, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // The ordinary setup has the check off and still accepts it.
    let (s, _) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK);

    // Assign the plan to the router: now it is offered, sold and accepted there.
    let put = call(
        &app,
        Method::PUT,
        &format!("/api/plans/{plan}/routers"),
        &isp.owner,
        json!({"router_ids": [router_id]}),
    )
    .await;
    assert_eq!(put.status, StatusCode::OK, "{:?}", put.body);
    let page = strict.call(Method::GET, &base, None, None).await;
    assert!(offered(&page.body));
    let created = strict
        .call(
            Method::POST,
            &format!("{base}/orders"),
            None,
            Some(order(unique("plan-router"))),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let (s, body) = ask(&strict, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
    assert_eq!(s, StatusCode::OK, "{body:?}");
}

#[tokio::test]
async fn a_buyer_who_pays_for_two_devices_gets_two_and_the_price_follows_the_choice() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (isp, slug, plan, _) = setup_isp(&app).await;
    let nas = nas_for(&app, &isp.owner, isp.tenant).await;
    let base = format!("/api/public/portal/{slug}");
    let saved = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "", "enabled": true,
            "devices_per_pass": 3, "extra_device_minor": 2500}),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["extra_device_minor"], 2500);
    let too_dear = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        json!({"display_name": "Oxy", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "", "enabled": true, "extra_device_minor": -1}),
    )
    .await;
    assert_eq!(too_dear.status, StatusCode::BAD_REQUEST);

    // The page shows the price for 1, 2 and 3 devices, each a little more.
    let page = app.call(Method::GET, &base, None, None).await;
    let offer = page.body["plans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"].as_str() == Some(&plan.to_string()))
        .unwrap()
        .clone();
    let prices: Vec<i64> = offer["device_prices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!(prices.len(), 3);
    assert_eq!(prices[0], offer["price_minor"].as_i64().unwrap());
    assert!(prices[0] < prices[1] && prices[1] < prices[2]);

    let order = |devices: Option<i64>| {
        let mut b = json!({"plan_id": plan, "phone": "0712 666 001", "idempotency_key": unique("dev-order")});
        if let Some(d) = devices {
            b["devices"] = json!(d);
        }
        b
    };
    for bad in [0, 4] {
        let r = app
            .call(
                Method::POST,
                &format!("{base}/orders"),
                None,
                Some(order(Some(bad))),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    // No choice means one device and the base price.
    let one = app
        .call(
            Method::POST,
            &format!("{base}/orders"),
            None,
            Some(order(None)),
        )
        .await;
    assert_eq!(one.status, StatusCode::CREATED, "{:?}", one.body);
    assert_eq!(one.body["gross_minor"].as_i64().unwrap(), prices[0]);

    // Two devices cost the second price, and only two devices can use the pass.
    let body = order(Some(2));
    let two = app
        .call(
            Method::POST,
            &format!("{base}/orders"),
            None,
            Some(body.clone()),
        )
        .await;
    assert_eq!(two.status, StatusCode::CREATED, "{:?}", two.body);
    assert_eq!(two.body["gross_minor"].as_i64().unwrap(), prices[1]);
    // The same request key with another device count is a different order, so it is refused.
    let mut changed = body.clone();
    changed["devices"] = json!(3);
    let clash = app
        .call(Method::POST, &format!("{base}/orders"), None, Some(changed))
        .await;
    assert_eq!(clash.status, StatusCode::CONFLICT, "{:?}", clash.body);

    let id = two.body["id"].as_str().unwrap();
    let paid = app
        .call(
            Method::POST,
            &format!("{base}/orders/{id}/mock-pay"),
            None,
            None,
        )
        .await;
    assert_eq!(paid.status, StatusCode::OK, "{:?}", paid.body);
    let code = app
        .call(
            Method::POST,
            &format!("{base}/orders/{id}/access-code"),
            None,
            None,
        )
        .await
        .body["code"]
        .as_str()
        .unwrap()
        .to_string();
    for (mac, expected) in [
        ("AA:BB:CC:00:22:01", StatusCode::OK),
        ("AA:BB:CC:00:22:02", StatusCode::OK),
        ("AA:BB:CC:00:22:03", StatusCode::UNAUTHORIZED),
    ] {
        let (s, body) = ask(&app, Some(RADIUS_TOKEN), login(&nas, &code, mac)).await;
        assert_eq!(s, expected, "{mac}: {body:?}");
    }
}
