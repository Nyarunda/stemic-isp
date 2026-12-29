//! A customer's last three text messages: what happened to each, never the text or the number.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::unique;
use isp_api::db::{self, Scope};
use serde_json::json;

#[tokio::test]
async fn the_last_three_messages_show_kind_and_state_only() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let made = app
        .post(
            "/api/customers",
            Some(&owner),
            json!({"name": "Wanjiku", "phone": "0712345678", "email": null, "site": "Ruaka", "notes": ""}),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap().to_string();
    let none = app
        .get(&format!("/api/customers/{id}/messages"), &owner)
        .await;
    assert_eq!(none.status, StatusCode::OK, "{:?}", none.body);
    assert_eq!(none.body.as_array().unwrap().len(), 0);

    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    for (index, phone) in [
        "+254712345678",
        "+254712345678",
        "+254712345678",
        "+254712345678",
        "+254799999999",
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body, created_at) \
             VALUES ($1, 'payment_receipt', $2, $3, 'SECRET BODY', now() + make_interval(secs => $4))",
        )
        .bind(tenant)
        .bind(unique("ev"))
        .bind(phone)
        .bind(index as f64)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let list = app
        .get(&format!("/api/customers/{id}/messages"), &owner)
        .await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let lines = list.body.as_array().unwrap();
    // Three, newest first, only this customer's number.
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["kind"], "payment_receipt");
    assert_eq!(lines[0]["state"], "queued");
    let text = list.body.to_string();
    assert!(!text.contains("SECRET BODY"));
    assert!(!text.contains("254712345678"));
    assert!(lines[0]["created_at"].as_str() > lines[2]["created_at"].as_str());

    // Leave the shared sender queue empty so other tests that count what a send pass handled are not thrown off.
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
    sqlx::query("UPDATE isp.sms_notices SET state = 'skipped' WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let missing = app
        .get(
            &format!("/api/customers/{}/messages", uuid::Uuid::new_v4()),
            &owner,
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}
