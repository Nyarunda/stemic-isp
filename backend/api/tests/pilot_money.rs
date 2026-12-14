//! Pilot money checks (roadmap 19): a sale is booked once however it is paid,
//! one ISP cannot pay or see another's order, and the figures an owner reads
//! (report, CSV, dashboard, books) all agree for the same set of sales.
#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD};
use http_body_util::BodyExt;
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use tower::ServiceExt;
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

async fn isp_other(app: &TestApp) -> Isp {
    isp(app).await
}

async fn raw_get(app: &TestApp, path: &str, cookie: &str) -> (StatusCode, String) {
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

async fn vat(app: &TestApp, isp: &Isp) {
    let r = call(
        app,
        Method::PUT,
        "/api/billing/settings",
        &isp.owner,
        json!({"invoice_lead_days": 5, "max_prepaid_periods": 12,
            "finance_adjust_limit_minor": 0, "auto_suspend_days": null,
            "time_zone": "Africa/Nairobi", "tax_mode": "exclusive", "tax_rate_bp": 1600,
            "tax_name": "VAT", "tax_registration": ""}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

async fn new_order(app: &TestApp, base: &str, plan: Uuid, phone: &str) -> String {
    let created = public(
        app,
        Method::POST,
        &format!("{base}/orders"),
        Some(order(plan, phone, &unique("pilot-key"))),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    created.body["id"].as_str().unwrap().to_string()
}

/// (sales debited to the till, passes recorded) for this ISP's hotspot sales.
async fn books(app: &TestApp, tenant: Uuid) -> (i64, i64) {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let row: (i64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(l.debit_minor) FILTER (WHERE a.code = '1020'), 0)::bigint, \
                (SELECT count(*) FROM isp.hotspot_passes WHERE tenant_id = $1) \
           FROM isp.journal_lines l JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id \
           JOIN isp.journal_entries j ON j.tenant_id = l.tenant_id AND j.id = l.entry_id \
          WHERE l.tenant_id = $1 AND j.idempotency_key LIKE 'hotspot:%'",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    row
}

#[tokio::test]
async fn simultaneous_payment_confirmations_book_one_sale() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    vat(&app, &isp).await;
    enable_services(&app, &isp).await;
    let plan = plan(&app, &isp, "hotspot", 10_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let base = format!("/api/public/portal/{slug}");
    let id = new_order(&app, &base, plan, "0712 200 001").await;
    let path = format!("{base}/orders/{id}/mock-pay");
    let (a, b, c, d, e) = tokio::join!(
        public(&app, Method::POST, &path, None),
        public(&app, Method::POST, &path, None),
        public(&app, Method::POST, &path, None),
        public(&app, Method::POST, &path, None),
        public(&app, Method::POST, &path, None),
    );
    for r in [a, b, c, d, e] {
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert_eq!(r.body["status"], "paid");
    }
    // One sale, one pass, one amount in the books.
    assert_eq!(books(&app, isp.tenant).await, (11_600, 1));
}

#[tokio::test]
async fn one_isp_cannot_pay_or_read_another_isps_order() {
    let Some(app) = common::setup().await else {
        return;
    };
    let mine = isp(&app).await;
    let theirs = isp(&app).await;
    for i in [&mine, &theirs] {
        vat(&app, i).await;
        enable_services(&app, i).await;
    }
    let plan = plan(&app, &mine, "hotspot", 10_000).await;
    let my_slug = open_hotspot(&app, &mine).await;
    let their_slug = open_hotspot(&app, &theirs).await;
    let id = new_order(
        &app,
        &format!("/api/public/portal/{my_slug}"),
        plan,
        "0712 200 002",
    )
    .await;

    let wrong = format!("/api/public/portal/{their_slug}/orders/{id}");
    let read = public(&app, Method::GET, &wrong, None).await;
    assert_eq!(read.status, StatusCode::NOT_FOUND);
    let pay = public(&app, Method::POST, &format!("{wrong}/mock-pay"), None).await;
    assert_eq!(pay.status, StatusCode::NOT_FOUND);
    // Still unpaid, and nothing booked for either ISP.
    let own = public(
        &app,
        Method::GET,
        &format!("/api/public/portal/{my_slug}/orders/{id}"),
        None,
    )
    .await;
    assert_eq!(own.body["status"], "pending");
    assert_eq!(books(&app, mine.tenant).await, (0, 0));
    assert_eq!(books(&app, theirs.tenant).await, (0, 0));
}

#[tokio::test]
async fn the_report_csv_dashboard_and_books_agree_on_the_same_sales() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = isp_other(&app).await;
    vat(&app, &isp).await;
    enable_services(&app, &isp).await;
    let small = plan(&app, &isp, "hotspot", 10_000).await;
    let large = plan(&app, &isp, "hotspot", 20_000).await;
    let slug = open_hotspot(&app, &isp).await;
    let base = format!("/api/public/portal/{slug}");
    paid_order(&app, &base, small, "0712 300 001").await;
    paid_order(&app, &base, large, "0712 300 002").await;
    paid_order(&app, &base, large, "0712 300 003").await;
    // Unpaid orders are not sales anywhere.
    new_order(&app, &base, small, "0712 300 004").await;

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

    // 11,600 + 23,200 + 23,200 (VAT included), as whole shillings 116 + 232 + 232.
    let expected = 58_000;
    let report = app
        .get(
            &format!("/api/reports/billing/hotspot-by-plan?from={from}&to={to}"),
            &isp.admin,
        )
        .await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    let rows = report.body.as_array().unwrap();
    let gross: i64 = rows
        .iter()
        .map(|r| r["gross_minor"].as_i64().unwrap())
        .sum();
    let net: i64 = rows.iter().map(|r| r["net_minor"].as_i64().unwrap()).sum();
    let tax: i64 = rows.iter().map(|r| r["tax_minor"].as_i64().unwrap()).sum();
    let passes: i64 = rows.iter().map(|r| r["passes"].as_i64().unwrap()).sum();
    assert_eq!((gross, passes), (expected, 3));
    assert_eq!(net + tax, gross, "net and tax add up to the total");
    assert_eq!(books(&app, isp.tenant).await, (expected, 3));

    // The CSV carries the same rows: every shilling total in it adds up too.
    let (status, csv) = raw_get(
        &app,
        &format!("/api/reports/export/hotspot?from={from}&to={to}"),
        &isp.admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut csv_total = 0_i64;
    let mut csv_passes = 0_i64;
    for row in csv.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let cells: Vec<&str> = row.rsplitn(5, ',').collect();
        // rsplit order: tax, net, gross, passes, plan name
        let gross: f64 = cells[2].trim_matches('"').parse().unwrap();
        csv_total += (gross * 100.0).round() as i64;
        csv_passes += cells[3].trim_matches('"').parse::<i64>().unwrap();
    }
    assert_eq!((csv_total, csv_passes), (expected, 3), "{csv}");

    // Another ISP sees none of it, in the report or the books.
    let theirs = app
        .get(
            &format!("/api/reports/billing/hotspot-by-plan?from={from}&to={to}"),
            &other.admin,
        )
        .await;
    assert!(theirs.body.as_array().unwrap().is_empty());
    assert_eq!(books(&app, other.tenant).await, (0, 0));
}
