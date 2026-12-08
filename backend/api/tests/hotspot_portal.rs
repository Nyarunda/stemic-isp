//! Hotspot portal (Phase 6D-1): switched off until enabled, shows only the ISP's
//! own active hotspot passes, orders are idempotent and rate limited, and a
//! paid order books the sale and records an access intent without any router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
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

async fn plan(app: &TestApp, isp: &Isp, kind: &str, price: i64) -> Uuid {
    let terms = if kind == "hotspot" {
        json!({"name": unique("Hour"), "price_minor": price, "duration_minutes": 60,
            "down_kbps": 5000, "up_kbps": 2000})
    } else {
        json!({"name": unique("Home"), "price_minor": price, "period_months": 1,
            "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3})
    };
    let reply = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": kind, "terms": terms}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn slug(app: &TestApp, isp: &Isp) -> String {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let slug: String = sqlx::query_scalar("SELECT slug FROM isp.tenants WHERE id = $1")
        .bind(isp.tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    slug
}

fn portal(enabled: bool) -> Value {
    json!({"display_name": "Oxy Hotspot", "theme": "dark", "accent_color": "#0f766e",
        "care_phone": "0700 000 000", "notice": "Be kind to the WiFi.", "enabled": enabled})
}

async fn enable_services(app: &TestApp, isp: &Isp) {
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
}

async fn open_hotspot(app: &TestApp, isp: &Isp) -> String {
    let saved = call(
        app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        portal(true),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    slug(app, isp).await
}

async fn public(app: &TestApp, method: Method, path: &str, body: Option<Value>) -> common::Reply {
    app.call(method, path, None, body).await
}

fn order(plan: Uuid, phone: &str, key: &str) -> Value {
    json!({"plan_id": plan, "phone": phone, "idempotency_key": key})
}

#[tokio::test]
async fn the_portal_is_off_until_enabled_and_shows_only_its_own_hotspot_passes() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let slug = slug(&app, &isp).await;
    let off = public(
        &app,
        Method::GET,
        &format!("/api/public/portal/{slug}"),
        None,
    )
    .await;
    assert_eq!(off.status, StatusCode::NOT_FOUND);
    let unknown = public(&app, Method::GET, "/api/public/portal/no-such-isp", None).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    enable_services(&app, &isp).await;
    let hotspot = plan(&app, &isp, "hotspot", 2_000).await;
    plan(&app, &isp, "pppoe", 150_000).await;
    open_hotspot(&app, &isp).await;
    let page = public(
        &app,
        Method::GET,
        &format!("/api/public/portal/{slug}"),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK, "{:?}", page.body);
    assert_eq!(page.body["display_name"], "Oxy Hotspot");
    let offers = page.body["plans"].as_array().unwrap();
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0]["id"], hotspot.to_string());
    assert_eq!(offers[0]["price_minor"], 2_000);

    // Staff rules: support cannot change branding; bad values are refused.
    let denied = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.support,
        portal(false),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let mut bad = portal(true);
    bad["theme"] = json!("neon");
    let refused = call(&app, Method::PUT, "/api/portal-settings", &isp.admin, bad).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    // Switching it off hides it again.
    let off_again = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        portal(false),
    )
    .await;
    assert_eq!(off_again.status, StatusCode::OK);
    let hidden = public(
        &app,
        Method::GET,
        &format!("/api/public/portal/{slug}"),
        None,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_paid_order_books_the_sale_with_tax_and_records_a_pass_once() {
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
            "finance_adjust_limit_minor": 0, "auto_suspend_days": null,
            "time_zone": "Africa/Nairobi", "tax_mode": "exclusive", "tax_rate_bp": 1600,
            "tax_name": "VAT", "tax_registration": ""}),
    )
    .await;
    assert_eq!(configured.status, StatusCode::OK, "{:?}", configured.body);
    enable_services(&app, &isp).await;
    let hotspot = plan(&app, &isp, "hotspot", 10_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let base = format!("/api/public/portal/{slug}");

    let key = unique("order-key");
    let created = public(
        &app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(hotspot, "0712 345 678", &key)),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(created.body["gross_minor"], 11_600);
    assert_eq!(created.body["status"], "pending");
    let id = created.body["id"].as_str().unwrap().to_string();

    let again = public(
        &app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(hotspot, "+254712345678", &key)),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(again.body["id"], id);
    let other = public(
        &app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(hotspot, "0722 000 111", &key)),
    )
    .await;
    assert_eq!(other.status, StatusCode::CONFLICT);

    let paid = public(
        &app,
        Method::POST,
        &format!("{base}/orders/{id}/mock-pay"),
        None,
    )
    .await;
    assert_eq!(paid.status, StatusCode::OK, "{:?}", paid.body);
    assert_eq!(paid.body["status"], "paid");
    let repeat = public(
        &app,
        Method::POST,
        &format!("{base}/orders/{id}/mock-pay"),
        None,
    )
    .await;
    assert_eq!(repeat.status, StatusCode::OK);
    let read = public(&app, Method::GET, &format!("{base}/orders/{id}"), None).await;
    assert_eq!(read.body["status"], "paid");

    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let books: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(l.debit_minor) FILTER (WHERE a.code = '1020'), 0)::bigint, \
                coalesce(sum(l.credit_minor) FILTER (WHERE a.code = '4100'), 0)::bigint, \
                coalesce(sum(l.credit_minor) FILTER (WHERE a.code = '2200'), 0)::bigint, \
                (SELECT count(*) FROM isp.hotspot_passes WHERE tenant_id = $1) \
           FROM isp.journal_lines l JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id \
           JOIN isp.journal_entries j ON j.tenant_id = l.tenant_id AND j.id = l.entry_id \
          WHERE l.tenant_id = $1 AND j.idempotency_key LIKE 'hotspot:%'",
    )
    .bind(isp.tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(books, (11_600, 10_000, 1_600, 1));
}

#[tokio::test]
async fn bad_orders_are_refused_and_one_phone_cannot_flood_prompts() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    enable_services(&app, &isp).await;
    let hotspot = plan(&app, &isp, "hotspot", 2_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let orders = format!("/api/public/portal/{slug}/orders");
    let invalid = public(
        &app,
        Method::POST,
        &orders,
        Some(order(hotspot, "12345", &unique("order-key"))),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    let missing = public(
        &app,
        Method::POST,
        &orders,
        Some(order(Uuid::new_v4(), "0712345678", &unique("order-key"))),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    for _ in 0..5 {
        let ok = public(
            &app,
            Method::POST,
            &orders,
            Some(order(hotspot, "0733 111 222", &unique("order-key"))),
        )
        .await;
        assert_eq!(ok.status, StatusCode::CREATED, "{:?}", ok.body);
    }
    let sixth = public(
        &app,
        Method::POST,
        &orders,
        Some(order(hotspot, "0733 111 222", &unique("order-key"))),
    )
    .await;
    assert_eq!(sixth.status, StatusCode::TOO_MANY_REQUESTS);
    // Another phone is unaffected.
    let other = public(
        &app,
        Method::POST,
        &orders,
        Some(order(hotspot, "0744 111 222", &unique("order-key"))),
    )
    .await;
    assert_eq!(other.status, StatusCode::CREATED);
}
