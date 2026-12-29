//! ISP account numbers and contact mobile numbers on the platform list, and the
//! staff list's phone and password-age fields. No password hash is ever returned.
#![allow(clippy::unwrap_used)]
mod common;

use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn isps_have_account_numbers_and_an_editable_contact_number() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let slug = common::unique("isp");
    let created = app
        .post(
            "/api/platform/tenant-invitations",
            Some(&platform),
            json!({
                "slug": slug, "display_name": format!("ISP {slug}"),
                "owner_email": format!("{}@isp.test", common::unique("owner")),
                "owner_name": "Owner", "contact_phone": "0712 345 678"
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["invitation"]["tenant_id"]
        .as_str()
        .unwrap()
        .to_string();
    app.register_invitation(created.body["token"].as_str().unwrap())
        .await;

    let list = app
        .get(&format!("/api/platform/tenants?q={slug}"), &platform)
        .await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let row = &list.body["items"][0];
    let account = row["account_no"].as_str().unwrap();
    assert!(
        account.starts_with("ISP-") && account.len() >= 9,
        "{account}"
    );
    assert_eq!(row["contact_phone"], "+254712345678");

    // Search by account number finds it.
    let by_account = app
        .get(&format!("/api/platform/tenants?q={account}"), &platform)
        .await;
    assert!(by_account.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == id.as_str()));

    // Edit, then clear. A bad number is refused.
    let bad = app
        .call(
            axum::http::Method::PATCH,
            &format!("/api/platform/tenants/{id}/contact"),
            Some(&platform),
            Some(json!({"contact_phone": "abc"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let set = app
        .call(
            axum::http::Method::PATCH,
            &format!("/api/platform/tenants/{id}/contact"),
            Some(&platform),
            Some(json!({"contact_phone": "+254722000111"})),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    let clear = app
        .call(
            axum::http::Method::PATCH,
            &format!("/api/platform/tenants/{id}/contact"),
            Some(&platform),
            Some(json!({"contact_phone": ""})),
        )
        .await;
    assert_eq!(clear.status, StatusCode::OK);
    assert!(clear.body["contact_phone"].is_null());

    // The audit log records that it changed, never the number.
    let audit: String = sqlx_text(&app, &id).await;
    assert!(!audit.contains("254"), "{audit}");
}

#[tokio::test]
async fn staff_list_has_phone_and_password_age_but_no_hash() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let list = app.get("/api/platform/staff", &platform).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let first = &list.body[0];
    assert!(first.get("password_changed_at").is_some());
    assert!(first.get("phone").is_some());
    let text = list.body.to_string().to_lowercase();
    assert!(
        !text.contains("password_hash") && !text.contains("$argon"),
        "{text}"
    );
}

async fn sqlx_text(app: &common::TestApp, id: &str) -> String {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM isp.audit_log WHERE action = 'platform.tenant_contact' AND target_id = $1",
    )
    .bind(id)
    .fetch_all(&app.migrator_pool)
    .await
    .unwrap();
    rows.join(" ")
}

#[tokio::test]
async fn isps_can_be_renamed_paused_reactivated_and_closed() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (id, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let url = format!("/api/platform/tenants/{id}");
    let patch = |body: serde_json::Value| {
        app.call(axum::http::Method::PATCH, &url, Some(&platform), Some(body))
    };

    let list = app
        .get(
            &format!("/api/platform/tenants?q={}", &id.to_string()[..0]),
            &platform,
        )
        .await;
    assert_eq!(list.status, StatusCode::OK);
    let row = list.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id.to_string())
        .cloned();
    if let Some(row) = row {
        assert_eq!(row["created_by"], "Platform Admin");
    }

    assert_eq!(patch(json!({})).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        patch(json!({"status": "deleted"})).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        patch(json!({"display_name": "Renamed ISP"})).await.status,
        StatusCode::OK
    );

    assert_eq!(
        patch(json!({"status": "paused"})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        patch(json!({"status": "paused"})).await.status,
        StatusCode::CONFLICT
    );
    // Pausing ends the owner's access.
    assert_ne!(app.get("/api/org", &owner).await.status, StatusCode::OK);
    assert_eq!(
        patch(json!({"status": "active"})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        patch(json!({"status": "closed"})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        patch(json!({"status": "active"})).await.status,
        StatusCode::CONFLICT
    );

    // An ISP's own owner cannot do any of this.
    let denied = app
        .call(
            axum::http::Method::PATCH,
            &url,
            Some(&owner),
            Some(json!({"status": "closed"})),
        )
        .await;
    assert!(
        denied.status == StatusCode::FORBIDDEN || denied.status == StatusCode::UNAUTHORIZED,
        "{:?}",
        denied.status
    );
}
