//! Blocked M-Pesa prompt numbers: staff with the verify-payments permission manage the list, other staff
//! may only view it, the audit trail never holds a number, ISPs cannot see each other's lists, and the
//! hotspot portal refuses to send a prompt to a blocked number.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{unique, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};

#[tokio::test]
async fn blocking_lists_unblocks_and_never_audits_the_number() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let other = app.owner_session(&other_email).await;

    let bad = app
        .post(
            "/api/mpesa/blocked-numbers",
            Some(&owner),
            json!({"phone": "abc"}),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.body);
    let long = app
        .post(
            "/api/mpesa/blocked-numbers",
            Some(&owner),
            json!({"phone": "0712345678", "reason": "x".repeat(201)}),
        )
        .await;
    assert_eq!(long.status, StatusCode::BAD_REQUEST);

    let added = app
        .post(
            "/api/mpesa/blocked-numbers",
            Some(&owner),
            json!({"phone": "0712 345 678", "reason": "Keeps sending prompts to strangers"}),
        )
        .await;
    assert_eq!(added.status, StatusCode::CREATED, "{:?}", added.body);
    assert_eq!(added.body["phone"], "+254712345678");
    let again = app
        .post(
            "/api/mpesa/blocked-numbers",
            Some(&owner),
            json!({"phone": "+254712345678"}),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    let listed = app.get("/api/mpesa/blocked-numbers", &owner).await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body.as_array().unwrap().len(), 1);
    // Another ISP sees nothing and cannot remove it.
    assert!(app
        .get("/api/mpesa/blocked-numbers", &other)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());
    let steal = app
        .call(
            axum::http::Method::DELETE,
            "/api/mpesa/blocked-numbers/%2B254712345678",
            Some(&other),
            None,
        )
        .await;
    assert_eq!(steal.status, StatusCode::NOT_FOUND);

    // Support staff can look but not change.
    let email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &email, "support").await;
    let support = app.login(&email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/mpesa/blocked-numbers", &support).await.status,
        StatusCode::OK
    );
    let denied = app
        .post(
            "/api/mpesa/blocked-numbers",
            Some(&support),
            json!({"phone": "0722000111"}),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);

    let gone = app
        .call(
            axum::http::Method::DELETE,
            "/api/mpesa/blocked-numbers/%2B254712345678",
            Some(&owner),
            None,
        )
        .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    assert!(app
        .get("/api/mpesa/blocked-numbers", &owner)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());

    // The trail says a number was blocked and unblocked, never which.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, coalesce(details, '{}'::jsonb) FROM isp.audit_log \
          WHERE tenant_id = $1 AND action LIKE 'mpesa.stk_block.%' ORDER BY occurred_at, id",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let actions: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(actions, ["mpesa.stk_block.add", "mpesa.stk_block.remove"]);
    assert!(!format!("{rows:?}").contains("712345678"));
}

#[tokio::test]
async fn the_portal_refuses_a_prompt_to_a_blocked_number() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let services = app
        .call(
            axum::http::Method::PUT,
            "/api/services",
            Some(&owner),
            Some(json!({"pppoe_enabled": false, "hotspot_enabled": true})),
        )
        .await;
    assert_eq!(services.status, StatusCode::OK, "{:?}", services.body);
    let plan = app
        .post(
            "/api/plans",
            Some(&owner),
            json!({"kind": "hotspot", "terms": {"name": "Hour", "price_minor": 10000,
                "duration_minutes": 60, "down_kbps": 1000, "up_kbps": 1000}}),
        )
        .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let saved = app
        .call(
            axum::http::Method::PUT,
            "/api/portal-settings",
            Some(&owner),
            Some(
                json!({"display_name": "Oxy", "theme": "dark", "accent_color": "#0f766e",
                "care_phone": "0700 000 000", "notice": "", "enabled": true}),
            ),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let slug: String = {
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                tenant_id: Some(tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let slug = sqlx::query_scalar("SELECT slug FROM isp.tenants WHERE id = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        slug
    };
    let order = app
        .call(
            axum::http::Method::POST,
            &format!("/api/public/portal/{slug}/orders"),
            None,
            Some(json!({"plan_id": plan.body["id"], "phone": "0733000999",
                "idempotency_key": unique("order")})),
        )
        .await;
    assert_eq!(order.status, StatusCode::CREATED, "{:?}", order.body);
    let id = order.body["id"].as_str().unwrap().to_string();

    let block = app
        .post(
            "/api/mpesa/blocked-numbers",
            Some(&owner),
            json!({"phone": "0733000999"}),
        )
        .await;
    assert_eq!(block.status, StatusCode::CREATED, "{:?}", block.body);
    let refused = app
        .call(
            axum::http::Method::POST,
            &format!("/api/public/portal/{slug}/orders/{id}/pay"),
            None,
            Some(json!({"idempotency_key": unique("stk-key-0001")})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    // No prompt was recorded.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            system_worker: true,
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let requests: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.mpesa_stk_requests WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(requests, 0);
}
