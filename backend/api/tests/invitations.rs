//! Invitation integration tests use the real router and PostgreSQL.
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
    let status: String = sqlx::query_scalar("SELECT status FROM isp.tenants WHERE id=$1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(status, "pending_owner");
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
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM isp.tenants WHERE id=$1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(status, "active");
    tx.commit().await.unwrap();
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

#[tokio::test]
async fn rotation_expiry_and_owner_recovery() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let email = format!("{}@isp.test", unique("recover"));
    let original = app
        .post(
            "/api/platform/tenant-invitations",
            Some(&platform),
            json!({"slug":unique("recover-isp"),"display_name":"Recovery ISP",
               "owner_email":email,"owner_name":"First Owner"}),
        )
        .await;
    assert_eq!(original.status, StatusCode::CREATED, "{:?}", original.body);
    let id: Uuid = original.body["invitation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let tenant = original.body["invitation"]["tenant_id"].as_str().unwrap();
    let token = original.body["token"].as_str().unwrap();
    let preview = app
        .post("/api/invitations/preview", None, json!({"token":token}))
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.body);
    assert_eq!(preview.body["tenant_name"], "Recovery ISP");
    assert_eq!(preview.body["email"], email);

    // Simulate a historical expiry without sleeps, as the migration owner.
    sqlx::query("UPDATE isp.invitations SET created_at=now()-interval '2 days', expires_at=now()-interval '1 day' WHERE id=$1")
        .bind(id).execute(&app.migrator_pool).await.unwrap();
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
    assert_eq!(
        app.post("/api/invitations/preview", None, json!({"token":token}))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    isp_api::routes::invitations::audit_expiry(&app.app_pool)
        .await
        .unwrap();
    isp_api::routes::invitations::audit_expiry(&app.app_pool)
        .await
        .unwrap();
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant.parse().unwrap()),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.audit_log WHERE action='invitations.expire' AND target_id=$1",
    )
    .bind(id.to_string())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(events, 1);
    tx.commit().await.unwrap();

    let path = format!("/api/platform/tenant-invitations/{id}/resend");
    let (first, second) = tokio::join!(
        app.post(&path, Some(&platform), json!({})),
        app.post(&path, Some(&platform), json!({}))
    );
    let rotated = if first.status == StatusCode::OK {
        &first
    } else {
        &second
    };
    assert_eq!(
        rotated.status,
        StatusCode::OK,
        "{:?} {:?}",
        first.body,
        second.body
    );
    assert_eq!(
        [first.status, second.status]
            .iter()
            .filter(|s| **s == StatusCode::OK)
            .count(),
        1
    );
    let rotated_token = rotated.body["token"].as_str().unwrap();
    assert_ne!(rotated_token, token);
    assert_eq!(
        app.post(
            "/api/invitations/preview",
            None,
            json!({"token":rotated_token})
        )
        .await
        .status,
        StatusCode::OK
    );
    let rotate_id = rotated.body["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        app.post(
            &format!("/api/platform/tenant-invitations/{rotate_id}/revoke"),
            Some(&platform),
            json!({})
        )
        .await
        .status,
        StatusCode::NO_CONTENT
    );
    let new_email = format!("{}@isp.test", unique("recovery-owner"));
    let recovery_path = format!("/api/platform/tenants/{tenant}/owner-invitation");
    let recovered = app
        .post(
            &recovery_path,
            Some(&platform),
            json!({"email":new_email,"display_name":"New Owner"}),
        )
        .await;
    assert_eq!(
        recovered.status,
        StatusCode::CREATED,
        "{:?}",
        recovered.body
    );
    assert_eq!(
        app.post(
            "/api/invitations/register",
            None,
            json!({"token":rotated_token,"password":PASSWORD})
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    app.register_invitation(recovered.body["token"].as_str().unwrap())
        .await;
    assert_eq!(
        app.post(
            &recovery_path,
            Some(&platform),
            json!({"email":new_email,"display_name":"New Owner"})
        )
        .await
        .status,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn revoked_issuer_and_legacy_creation_paths_cannot_grant_access() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let owner_cookie = app.owner_session(&owner).await;
    let admin = format!("{}@isp.test", unique("issuer"));
    app.invite_member(&owner_cookie, &admin, "admin").await;
    let admin_cookie = app.login(&admin, PASSWORD).await.cookie().unwrap();
    let recipient = format!("{}@isp.test", unique("recipient"));
    let invitation = app
        .post(
            "/api/invitations",
            Some(&admin_cookie),
            json!({"email":recipient,"display_name":"Recipient","role":"viewer"}),
        )
        .await;
    assert_eq!(
        invitation.status,
        StatusCode::CREATED,
        "{:?}",
        invitation.body
    );
    let token = invitation.body["token"].as_str().unwrap();
    let admin_id = app.get("/api/auth/me", &admin_cookie).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let suspended = app
        .call(
            axum::http::Method::PATCH,
            &format!("/api/users/{admin_id}"),
            Some(&owner_cookie),
            Some(json!({"status":"suspended"})),
        )
        .await;
    assert_eq!(suspended.status, StatusCode::OK);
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
    assert_eq!(
        app.login(&recipient, PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );

    for (path, cookie) in [
        ("/api/users", &owner_cookie),
        ("/api/platform/tenants", &platform),
    ] {
        assert_eq!(
            app.post(path, Some(cookie), json!({"password":PASSWORD}))
                .await
                .status,
            StatusCode::METHOD_NOT_ALLOWED
        );
    }
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let direct = sqlx::query(
        "INSERT INTO isp.users (email,display_name,password_hash) VALUES ($1,'Forged','forged')",
    )
    .bind(format!("{}@isp.test", unique("forged")))
    .execute(&mut *tx)
    .await;
    assert_eq!(
        direct
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("42501")
    );
    tx.rollback().await.unwrap();
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let direct = sqlx::query(
        "INSERT INTO isp.memberships (tenant_id,user_id,role_key) VALUES ($1,$2,'owner')",
    )
    .bind(tenant)
    .bind(Uuid::new_v4())
    .execute(&mut *tx)
    .await;
    assert_eq!(
        direct
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("42501")
    );
    tx.rollback().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn production_mail_submission_never_returns_the_token() {
    let Some(mut app) = setup().await else { return };
    // Test executable is a controlled local stand-in for the MTA, not an
    // external email service. It captures the message from stdin only.
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("isp-mail-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let relay = dir.join("relay");
    let capture = dir.join("message");
    std::fs::write(
        &relay,
        format!("#!/bin/sh\ncat > '{}'\n", capture.display()),
    )
    .unwrap();
    std::fs::set_permissions(&relay, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = (*app.state.config).clone();
    config.cookie_secure = true;
    config.invitation_manual_delivery = false;
    config.invitation_mail_from = Some("no-reply@example.com".into());
    config.invitation_sendmail_path = relay.to_string_lossy().into_owned();
    app.state = isp_api::state::AppState::new(app.app_pool.clone(), config);
    app.router = isp_api::app(app.state.clone());
    let platform = app.platform_session().await;
    let email = format!("{}@isp.test", unique("email"));
    let response=app.post("/api/platform/tenant-invitations",Some(&platform),json!({
        "slug":unique("mail-isp"),"display_name":"Mail ISP","owner_email":email,"owner_name":"Mail Owner"
    })).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    assert_eq!(response.body["delivery"], "queued");
    assert!(response.body.get("token").is_none());
    let message = std::fs::read_to_string(&capture).unwrap();
    assert!(message.contains(&format!("To: {email}\r\n")));
    let token = message
        .lines()
        .find_map(|line| line.strip_prefix("https://app.test/invite#"))
        .unwrap();
    assert_eq!(token.len(), 43);
    assert!(!response.body.to_string().contains(token));
    app.register_invitation(token).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn active_isp_that_lost_its_owner_can_be_recovered_without_locking_out_staff() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let owner_cookie = app.owner_session(&owner).await;
    let admin = format!("{}@isp.test", unique("admin"));
    app.invite_member(&owner_cookie, &admin, "admin").await;
    let recovery_path = format!("/api/platform/tenants/{tenant}/owner-invitation");
    let new_owner = format!("{}@isp.test", unique("new-owner"));
    let body = json!({"email": new_owner, "display_name": "New Owner"});

    // While the owner is active, recovery is refused.
    assert_eq!(
        app.post(&recovery_path, Some(&platform), body.clone())
            .await
            .status,
        StatusCode::CONFLICT
    );

    // The owner's account is disabled (left the company, lost access).
    sqlx::query("UPDATE isp.users SET status = 'disabled' WHERE email = $1")
        .bind(&owner)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    let recovered = app
        .post(&recovery_path, Some(&platform), body.clone())
        .await;
    assert_eq!(
        recovered.status,
        StatusCode::CREATED,
        "{:?}",
        recovered.body
    );

    // The ISP stays active, so its remaining staff keep working.
    let tenant_scope = Scope {
        tenant_id: Some(tenant),
        ..Scope::default()
    };
    let mut tx = begin_scoped(&app.app_pool, &tenant_scope).await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM isp.tenants WHERE id = $1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(status, "active");
    let admin_cookie = app.login_with_mfa(&admin, None).await.0;
    assert_eq!(
        app.get("/api/users", &admin_cookie).await.status,
        StatusCode::OK
    );

    // The new owner accepts and becomes an active owner; recovery closes.
    app.register_invitation(recovered.body["token"].as_str().unwrap())
        .await;
    let mut tx = begin_scoped(&app.app_pool, &tenant_scope).await.unwrap();
    let role: String = sqlx::query_scalar(
        "SELECT m.role_key FROM isp.memberships m JOIN isp.users u ON u.id = m.user_id \
         WHERE m.tenant_id = $1 AND u.email = $2 AND m.status = 'active'",
    )
    .bind(tenant)
    .bind(&new_owner)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(role, "owner");
    assert_eq!(
        app.post(&recovery_path, Some(&platform), body).await.status,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn duplicate_invitation_says_how_to_resolve_it() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let email = format!("{}@isp.test", unique("staff"));
    let invite = json!({"email": email, "display_name": "Staff", "role": "support"});
    let first = app
        .post("/api/invitations", Some(&cookie), invite.clone())
        .await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    let again = app
        .post("/api/invitations", Some(&cookie), invite.clone())
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert!(again.body["message"]
        .as_str()
        .unwrap()
        .contains("resend or revoke"));

    let id: Uuid = first.body["invitation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    sqlx::query(
        "UPDATE isp.invitations SET created_at = now() - interval '2 days', \
         expires_at = now() - interval '1 day' WHERE id = $1",
    )
    .bind(id)
    .execute(&app.migrator_pool)
    .await
    .unwrap();
    let expired = app.post("/api/invitations", Some(&cookie), invite).await;
    assert_eq!(expired.status, StatusCode::CONFLICT);
    assert!(expired.body["message"]
        .as_str()
        .unwrap()
        .contains("resend it instead"));
}
