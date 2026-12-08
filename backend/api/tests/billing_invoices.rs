//! Subscriptions and invoices (Phase 6B-2a): permissions, one live
//! subscription, snapshotted amounts, gap-free numbering under concurrency,
//! voiding and isolation between ISPs.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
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

fn phone() -> String {
    format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999)
}

async fn customer(app: &TestApp, isp: &Isp) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        "/api/customers",
        &isp.admin,
        json!({"name": "Wanjiku", "phone": phone(), "email": null, "site": "Ruaka", "notes": ""}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn plan(app: &TestApp, isp: &Isp, price: i64) -> Uuid {
    let services = call(
        app,
        Method::PUT,
        "/api/services",
        &isp.admin,
        json!({"pppoe_enabled": true, "hotspot_enabled": false}),
    )
    .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let reply = call(
        app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "pppoe", "terms": {"name": unique("Home"), "price_minor": price,
            "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

async fn subscribe(app: &TestApp, isp: &Isp, customer: Uuid, plan: Uuid) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        &format!("/api/customers/{customer}/subscription"),
        &isp.admin,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn one_live_subscription_per_customer_with_permissions() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let path = format!("/api/customers/{customer}/subscription");

    // No subscription yet; read-only roles cannot create one.
    assert_eq!(
        app.get(&path, &isp.support).await.status,
        StatusCode::NOT_FOUND
    );
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(&app, Method::POST, &path, cookie, json!({"plan_id": plan})).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let again = call(
        &app,
        Method::POST,
        &path,
        &isp.admin,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);
    let shown = app.get(&path, &isp.support).await;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.body["id"], json!(subscription));
    assert_eq!(shown.body["status"], "active");
    assert_eq!(
        app.get(&path, &isp.viewer).await.status,
        StatusCode::FORBIDDEN
    );

    // An unknown plan or customer is not found; cancelling frees the customer.
    let missing = call(
        &app,
        Method::POST,
        &format!("/api/customers/{}/subscription", Uuid::new_v4()),
        &isp.admin,
        json!({"plan_id": plan}),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let cancelled = call(
        &app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/cancel"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.body);
    assert_eq!(cancelled.body["status"], "cancelled");
    let twice = call(
        &app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/cancel"),
        &isp.admin,
        json!({}),
    )
    .await;
    assert_eq!(twice.status, StatusCode::NOT_FOUND);
    subscribe(&app, &isp, customer, plan).await;
}

#[tokio::test]
async fn invoices_snapshot_the_plan_number_in_sequence_and_void_with_a_reason() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let customer = customer(&app, &isp).await;
    let plan = plan(&app, &isp, 150_000).await;
    let subscription = subscribe(&app, &isp, customer, plan).await;
    let issue = format!("/api/subscriptions/{subscription}/invoices");

    // Support and viewers cannot issue.
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(&app, Method::POST, &issue, cookie, json!({})).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    let first = call(&app, Method::POST, &issue, &isp.admin, json!({})).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    assert_eq!(first.body["sequence_no"], 1);
    assert_eq!(first.body["net_minor"], 150_000);
    assert_eq!(first.body["tax_minor"], 0);
    assert_eq!(first.body["gross_minor"], 150_000);
    assert_eq!(first.body["tax_mode"], "none");
    assert_eq!(first.body["settled"], false);
    let number = first.body["invoice_number"].as_str().unwrap().to_string();
    assert!(number.starts_with("INV-"));

    // Editing the plan afterwards never changes an issued invoice.
    let plan_edit = call(
        &app,
        Method::PATCH,
        &format!("/api/plans/{plan}"),
        &isp.admin,
        json!({"revision": 1, "terms": {"name": unique("Renamed"), "price_minor": 200_000,
            "period_months": 1, "down_kbps": 8000, "up_kbps": 3000, "grace_days": 3}}),
    )
    .await;
    assert!(plan_edit.status.is_success(), "{:?}", plan_edit.body);
    let unchanged = app
        .get(
            &format!("/api/invoices/{}", first.body["id"].as_str().unwrap()),
            &isp.support,
        )
        .await;
    assert_eq!(unchanged.body["price_minor"], 150_000);
    let second = call(&app, Method::POST, &issue, &isp.admin, json!({})).await;
    assert_eq!(second.status, StatusCode::CREATED, "{:?}", second.body);
    assert_eq!(second.body["sequence_no"], 2);
    assert_eq!(second.body["price_minor"], 200_000);
    assert_ne!(second.body["invoice_number"].as_str().unwrap(), number);

    // Newest first; the customer filter works.
    let listed = app
        .get(
            &format!("/api/invoices?customer_id={customer}"),
            &isp.support,
        )
        .await;
    let rows = listed.body.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["sequence_no"], 2);

    // Voiding needs a reason and the reverse permission; it happens once.
    let id = first.body["id"].as_str().unwrap();
    let void_path = format!("/api/invoices/{id}/void");
    let denied = call(
        &app,
        Method::POST,
        &void_path,
        &isp.admin,
        json!({"reason": "issued by mistake"}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let short = call(
        &app,
        Method::POST,
        &void_path,
        &isp.owner,
        json!({"reason": "x"}),
    )
    .await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);
    let voided = call(
        &app,
        Method::POST,
        &void_path,
        &isp.owner,
        json!({"reason": "issued by mistake"}),
    )
    .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert!(voided.body["voided_at"].is_string());
    let again = call(
        &app,
        Method::POST,
        &void_path,
        &isp.owner,
        json!({"reason": "issued by mistake"}),
    )
    .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);

    // A cancelled subscription issues nothing more.
    call(
        &app,
        Method::POST,
        &format!("/api/subscriptions/{subscription}/cancel"),
        &isp.admin,
        json!({}),
    )
    .await;
    let after = call(&app, Method::POST, &issue, &isp.admin, json!({})).await;
    assert_eq!(after.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn racing_issues_get_distinct_consecutive_numbers_and_isps_are_isolated() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app).await;
    let b = isp(&app).await;
    let customer = customer(&app, &a).await;
    let plan = plan(&app, &a, 99_900).await;
    let subscription = subscribe(&app, &a, customer, plan).await;
    let issue = format!("/api/subscriptions/{subscription}/invoices");
    let send = || call(&app, Method::POST, &issue, &a.admin, json!({}));
    let (r1, r2, r3, r4) = tokio::join!(send(), send(), send(), send());
    let mut sequences: Vec<i64> = Vec::new();
    for reply in [r1, r2, r3, r4] {
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
        sequences.push(reply.body["sequence_no"].as_i64().unwrap());
    }
    sequences.sort_unstable();
    assert_eq!(sequences, vec![1, 2, 3, 4]);

    // The other ISP sees none of it and cannot act on it.
    let theirs = app.get("/api/invoices", &b.admin).await;
    assert_eq!(theirs.body.as_array().unwrap().len(), 0);
    assert_eq!(
        app.get(&format!("/api/customers/{customer}/subscription"), &b.admin)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let foreign = call(&app, Method::POST, &issue, &b.admin, json!({})).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
}
