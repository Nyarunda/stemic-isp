//! Invitation preview integration tests use the real router and PostgreSQL.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{setup, unique, PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn owner_registration_requires_token_and_mfa() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let email = format!("{}@isp.test", unique("invite-owner"));
    let issued = app
        .post(
            "/api/platform/tenant-invitations",
            Some(&platform),
            json!({
                "slug": unique("invited-isp"), "display_name": "Invited ISP",
                "owner_email": email, "owner_name": "Invited Owner"
            }),
        )
        .await;
    assert_eq!(issued.status, StatusCode::CREATED, "{:?}", issued.body);
    let tenant: Uuid = issued.body["invitation"]["tenant_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let token = issued.body["token"].as_str().unwrap().to_owned();

    // Issuing does not create an identity or attach a membership.
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.memberships WHERE tenant_id=$1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let digest = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT token_hash FROM isp.invitations WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await;
    assert!(digest.is_err(), "runtime cannot read stored token digests");
    tx.rollback().await.unwrap();

    assert_eq!(
        app.login(&email, PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    let register = || {
        app.post(
            "/api/invitations/register",
            None,
            json!({"token":token,"password":PASSWORD}),
        )
    };
    let (a, b) = tokio::join!(register(), register());
    assert_eq!(
        [a.status, b.status]
            .iter()
            .filter(|s| **s == StatusCode::CREATED)
            .count(),
        1,
        "{:?} / {:?}",
        a.body,
        b.body
    );
    assert_eq!(register().await.status, StatusCode::BAD_REQUEST);
    let login = app.login(&email, PASSWORD).await;
    assert_eq!(login.status, StatusCode::OK);
    assert_eq!(login.body["mfa_setup_required"], true);
    let cookie = login.cookie().unwrap();
    assert_eq!(
        app.get("/api/users", &cookie).await.error(),
        "mfa_setup_required"
    );
}

#[tokio::test]
async fn existing_accounts_consent_revocation_and_tenant_isolation() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (tenant_a, owner_a) = app.create_isp(&platform).await;
    let (_, owner_b) = app.create_isp(&platform).await;
    let a = app.owner_session(&owner_a).await;
    let b = app.owner_session(&owner_b).await;
    let issue = |email: &str| json!({"email":email,"display_name":"Invited","role":"viewer"});
    let invite = app
        .post("/api/invitations", Some(&a), issue(&owner_b))
        .await;
    assert_eq!(invite.status, StatusCode::CREATED, "{:?}", invite.body);
    let token = invite.body["token"].as_str().unwrap().to_owned();
    let id = invite.body["invitation"]["id"].as_str().unwrap().to_owned();

    let list = app.get("/api/invitations", &a).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(!list.body.to_string().contains(&token));
    let foreign = app.get("/api/invitations", &b).await;
    assert!(!foreign.body.to_string().contains(&id));

    let wrong = app
        .post("/api/invitations/accept", Some(&a), json!({"token":token}))
        .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    let register = app
        .post(
            "/api/invitations/register",
            None,
            json!({"token":token,"password":PASSWORD}),
        )
        .await;
    assert_eq!(register.status, StatusCode::CONFLICT);
    let consent = app
        .post("/api/invitations/accept", Some(&b), json!({"token":token}))
        .await;
    assert_eq!(consent.status, StatusCode::OK, "{:?}", consent.body);
    assert_eq!(consent.body["tenant_id"], tenant_a.to_string());
    assert_eq!(
        app.post("/api/invitations/accept", Some(&b), json!({"token":token}))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    let email = format!("{}@isp.test", unique("revoke"));
    let issued = app.post("/api/invitations", Some(&a), issue(&email)).await;
    let token = issued.body["token"].as_str().unwrap();
    let path = format!(
        "/api/invitations/{}/revoke",
        issued.body["invitation"]["id"].as_str().unwrap()
    );
    assert_eq!(
        app.post(&path, Some(&b), json!({})).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.post(&path, Some(&a), json!({})).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.post(
            "/api/invitations/register",
            None,
            json!({"token":token,"password":PASSWORD})
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
}
