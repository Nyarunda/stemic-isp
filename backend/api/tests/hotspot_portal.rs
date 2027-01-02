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
    // The page also says how fast each pass is.
    assert!(offers[0]["down_kbps"].as_i64().unwrap() > 0);
    assert!(offers[0]["up_kbps"].as_i64().unwrap() > 0);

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

async fn paid_order(app: &TestApp, base: &str, plan: Uuid, phone: &str) {
    let created = public(
        app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(plan, phone, &unique("sale-key"))),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap().to_string();
    let paid = public(
        app,
        Method::POST,
        &format!("{base}/orders/{id}/mock-pay"),
        None,
    )
    .await;
    assert_eq!(paid.status, StatusCode::OK, "{:?}", paid.body);
}

#[tokio::test]
async fn hotspot_sales_count_only_paid_passes_in_this_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = isp_other(&app).await;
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
    let busy = plan(&app, &isp, "hotspot", 10_000).await;
    let quiet = plan(&app, &isp, "hotspot", 20_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let base = format!("/api/public/portal/{slug}");

    paid_order(&app, &base, busy, "0712 000 001").await;
    paid_order(&app, &base, busy, "0712 000 002").await;
    // A pending order is not a sale.
    let pending = public(
        &app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(quiet, "0712 000 003", &unique("pending-key"))),
    )
    .await;
    assert_eq!(pending.status, StatusCode::CREATED, "{:?}", pending.body);

    let sales = app.get("/api/plans/hotspot-sales", &isp.viewer).await;
    assert_eq!(sales.status, StatusCode::OK, "{:?}", sales.body);
    let rows = sales.body.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["plan_id"], busy.to_string());
    assert_eq!(rows[0]["passes_sold"], 2);

    // Another ISP sees nothing of it, and the window is bounded.
    let theirs = app.get("/api/plans/hotspot-sales", &other.admin).await;
    assert_eq!(theirs.status, StatusCode::OK);
    assert!(theirs.body.as_array().unwrap().is_empty());
    for days in ["0", "366"] {
        let refused = app
            .get(&format!("/api/plans/hotspot-sales?days={days}"), &isp.admin)
            .await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "days={days}");
    }
}

async fn isp_other(app: &TestApp) -> Isp {
    isp(app).await
}

#[tokio::test]
async fn batch_speed_is_all_or_nothing_and_stays_inside_one_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = isp_other(&app).await;
    enable_services(&app, &isp).await;
    enable_services(&app, &other).await;
    let a = plan(&app, &isp, "hotspot", 10_000).await;
    let b = plan(&app, &isp, "hotspot", 20_000).await;
    // A capped plan whose reduced speed is 500 kbps: new speeds below that are invalid.
    let capped = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "hotspot", "terms": {"name": unique("Capped"), "price_minor": 5_000,
            "duration_minutes": 60, "down_kbps": 5000, "up_kbps": 2000,
            "data_cap_mb": 1000, "fup_down_kbps": 500, "fup_up_kbps": 200}}),
    )
    .await;
    assert_eq!(capped.status, StatusCode::CREATED, "{:?}", capped.body);
    let c: Uuid = capped.body["id"].as_str().unwrap().parse().unwrap();
    let foreign = plan(&app, &other, "hotspot", 10_000).await;

    let list = app.get("/api/plans", &isp.admin).await;
    let revision = |id: Uuid| {
        list.body
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id.to_string())
            .unwrap()["revision"]
            .as_i64()
            .unwrap()
    };
    let item = |id: Uuid| json!({"id": id, "revision": revision(id)});

    // One invalid plan in the batch rejects everything.
    let rejected = call(
        &app,
        Method::POST,
        "/api/plans/batch-speed",
        &isp.admin,
        json!({"items": [item(a), item(c)], "down_kbps": 400, "up_kbps": 300}),
    )
    .await;
    assert_eq!(
        rejected.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        rejected.body
    );
    let unchanged = app.get("/api/plans", &isp.admin).await;
    let before = unchanged
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == a.to_string())
        .unwrap();
    assert_eq!(before["down_kbps"], 5000);
    assert_eq!(before["revision"], revision(a));

    // Staff without plan rights cannot change speeds.
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            "/api/plans/batch-speed",
            cookie,
            json!({"items": [item(a)], "down_kbps": 8000, "up_kbps": 3000}),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN, "{:?}", denied.body);
    }

    // Duplicates, empty and another ISP's plan are refused.
    let duplicate = call(
        &app,
        Method::POST,
        "/api/plans/batch-speed",
        &isp.admin,
        json!({"items": [item(a), item(a)], "down_kbps": 8000, "up_kbps": 3000}),
    )
    .await;
    assert_eq!(duplicate.status, StatusCode::BAD_REQUEST);
    let empty = call(
        &app,
        Method::POST,
        "/api/plans/batch-speed",
        &isp.admin,
        json!({"items": [], "down_kbps": 8000, "up_kbps": 3000}),
    )
    .await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);
    let across = call(
        &app,
        Method::POST,
        "/api/plans/batch-speed",
        &isp.admin,
        json!({"items": [item(a), {"id": foreign, "revision": 1}],
            "down_kbps": 8000, "up_kbps": 3000}),
    )
    .await;
    assert_eq!(across.status, StatusCode::NOT_FOUND, "{:?}", across.body);

    // A valid batch updates every plan and bumps each revision once.
    let applied = call(
        &app,
        Method::POST,
        "/api/plans/batch-speed",
        &isp.admin,
        json!({"items": [item(a), item(b)], "down_kbps": 8000, "up_kbps": 3000}),
    )
    .await;
    assert_eq!(applied.status, StatusCode::OK, "{:?}", applied.body);
    let rows = applied.body.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["down_kbps"], 8000);
        assert_eq!(row["up_kbps"], 3000);
    }
    // The old revisions are now stale.
    let stale = call(
        &app,
        Method::POST,
        "/api/plans/batch-speed",
        &isp.admin,
        json!({"items": [{"id": a, "revision": 1}], "down_kbps": 9000, "up_kbps": 3000}),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{:?}", stale.body);
    // The other ISP's plan was never touched.
    let theirs = app.get("/api/plans", &other.admin).await;
    assert_eq!(theirs.body[0]["down_kbps"], 5000);
}

#[tokio::test]
async fn the_report_lists_paid_hotspot_sales_by_plan_with_tax_split() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = isp_other(&app).await;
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
    let small = plan(&app, &isp, "hotspot", 10_000).await;
    let large = plan(&app, &isp, "hotspot", 20_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let base = format!("/api/public/portal/{slug}");

    paid_order(&app, &base, small, "0712 100 001").await;
    paid_order(&app, &base, large, "0712 100 002").await;
    paid_order(&app, &base, large, "0712 100 003").await;
    // Pending is not a sale.
    let pending = public(
        &app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(small, "0712 100 004", &unique("pending-key"))),
    )
    .await;
    assert_eq!(pending.status, StatusCode::CREATED, "{:?}", pending.body);

    // A window around today, worked out by the database so the test never
    // depends on the machine's date.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let (from, to): (String, String) =
        sqlx::query_as("SELECT (current_date - 1)::text, (current_date + 1)::text")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();

    let path = format!("/api/reports/billing/hotspot-by-plan?from={from}&to={to}");
    let report = app.get(&path, &isp.admin).await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    let rows = report.body.as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    // Biggest seller first.
    assert_eq!(rows[0]["plan_id"], large.to_string());
    assert_eq!(rows[0]["passes"], 2);
    assert_eq!(rows[0]["gross_minor"], 46_400);
    assert_eq!(rows[0]["net_minor"], 40_000);
    assert_eq!(rows[0]["tax_minor"], 6_400);
    assert_eq!(rows[1]["plan_id"], small.to_string());
    assert_eq!(rows[1]["passes"], 1);
    assert_eq!(rows[1]["gross_minor"], 11_600);

    // A range with no sales is empty; another ISP sees none of it.
    let empty = app
        .get(
            "/api/reports/billing/hotspot-by-plan?from=2001-01-01&to=2001-01-02",
            &isp.admin,
        )
        .await;
    assert_eq!(empty.status, StatusCode::OK);
    assert!(empty.body.as_array().unwrap().is_empty());
    let theirs = app.get(&path, &other.admin).await;
    assert_eq!(theirs.status, StatusCode::OK);
    assert!(theirs.body.as_array().unwrap().is_empty());
    // Same range rules as the main report.
    for bad in [
        "from=2026-02-30&to=2026-03-01",
        "from=2026-03-02&to=2026-03-01",
        "from=2025-01-01&to=2026-06-01",
    ] {
        let refused = app
            .get(
                &format!("/api/reports/billing/hotspot-by-plan?{bad}"),
                &isp.admin,
            )
            .await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn the_portal_advert_takes_only_safe_https_addresses_and_shows_on_the_public_page() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    enable_services(&app, &isp).await;
    let slug = open_hotspot(&app, &isp).await;
    let with = |image: &str, link: &str| {
        let mut body = portal(true);
        body["advert_image_url"] = json!(image);
        body["advert_link_url"] = json!(link);
        body["advert_alt"] = json!("Our offer");
        body
    };
    for (image, link) in [
        ("http://example.com/a.jpg", ""),
        ("javascript:alert(1)", ""),
        ("https://user@example.com/a.jpg", ""),
        ("https://example.com/a b.jpg", ""),
        ("https://example.com/a.jpg\"onerror=x", ""),
        ("", "https://example.com"),
        ("https://example.com/a.jpg", "http://example.com"),
    ] {
        let r = call(
            &app,
            Method::PUT,
            "/api/portal-settings",
            &isp.admin,
            with(image, link),
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{image} {link}: {:?}",
            r.body
        );
    }
    let r = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        with(
            "https://cdn.example.com/offer.jpg",
            "https://example.com/offer",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let page = public(
        &app,
        Method::GET,
        &format!("/api/public/portal/{slug}"),
        None,
    )
    .await;
    assert_eq!(
        page.body["advert_image_url"],
        "https://cdn.example.com/offer.jpg"
    );
    assert_eq!(page.body["advert_link_url"], "https://example.com/offer");
    // Clearing it removes it.
    let r = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        with("", ""),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let page = public(
        &app,
        Method::GET,
        &format!("/api/public/portal/{slug}"),
        None,
    )
    .await;
    assert_eq!(page.body["advert_image_url"], "");
}

#[tokio::test]
async fn new_purchases_pause_only_while_every_router_is_unreachable() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    enable_services(&app, &isp).await;
    let plan = plan(&app, &isp, "hotspot", 10_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let page = || async {
        public(
            &app,
            Method::GET,
            &format!("/api/public/portal/{slug}"),
            None,
        )
        .await
    };
    // No routers yet: never paused.
    assert_eq!(page().await.body["sales_paused"], false);
    let mut routers = Vec::new();
    for n in 0..2 {
        let r = call(
            &app,
            Method::POST,
            "/api/routers",
            &isp.owner,
            json!({
                "metadata": {"name": format!("Site {n}"), "site": "Roof"},
                "connection": {
                    "management_ip": format!("10.9.0.{}", 10 + n), "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32),
                    "username": "lab-reader", "password": "test-only password"
                }
            }),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
        routers.push(r.body["id"].as_str().unwrap().parse::<Uuid>().unwrap());
    }
    let down = |router: Uuid| {
        let pool = app.app_pool.clone();
        let tenant = isp.tenant;
        async move {
            let mut tx = isp_api::db::begin_scoped(
                &pool,
                &isp_api::db::Scope {
                    tenant_id: Some(tenant),
                    system_worker: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            sqlx::query("INSERT INTO isp.network_incidents (tenant_id, router_id, kind) VALUES ($1, $2, 'unreachable')")
                .bind(tenant)
                .bind(router)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    };
    let buy = |key: &str| {
        let body = order(plan, "0712345678", key);
        let slug = slug.clone();
        let app = &app;
        async move {
            public(
                app,
                Method::POST,
                &format!("/api/public/portal/{slug}/orders"),
                Some(body),
            )
            .await
        }
    };
    // One router down, one up: still selling.
    down(routers[0]).await;
    assert_eq!(page().await.body["sales_paused"], false);
    assert_eq!(buy("key-aaaa-0001").await.status, StatusCode::CREATED);
    // All down: new orders refused, and the page says so.
    down(routers[1]).await;
    assert_eq!(page().await.body["sales_paused"], true);
    let refused = buy("key-aaaa-0002").await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    // A repeat of the order made before the outage still returns it.
    assert_eq!(buy("key-aaaa-0001").await.status, StatusCode::OK);
    // The ISP can turn the pause off.
    let mut settings = portal(true);
    settings["pause_when_offline"] = json!(false);
    let r = call(
        &app,
        Method::PUT,
        "/api/portal-settings",
        &isp.admin,
        settings,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(page().await.body["sales_paused"], false);
    assert_eq!(buy("key-aaaa-0003").await.status, StatusCode::CREATED);
}
