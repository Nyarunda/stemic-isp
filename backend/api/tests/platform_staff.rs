//! Sign-in by mobile number and username; platform support staff with
//! per-person permissions and temporary passwords.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{base32_decode, unique, TestApp, PASSWORD};
use isp_api::auth::totp;
use serde_json::{json, Value};

const NEW_PASSWORD: &str = "a brand new support password";

async fn sign_in(
    app: &TestApp,
    login: &str,
    password: &str,
) -> (StatusCode, Option<String>, Value) {
    let reply = app
        .post(
            "/api/auth/login",
            None,
            json!({ "login": login, "password": password }),
        )
        .await;
    (reply.status, reply.cookie(), reply.body)
}

async fn enable_mfa(app: &TestApp, cookie: &str) {
    let setup = app
        .post("/api/auth/mfa/setup", Some(cookie), json!({}))
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{:?}", setup.body);
    let secret = base32_decode(setup.body["secret"].as_str().unwrap());
    let code = totp::code_for(&secret, isp_api::auth::unix_now()).unwrap();
    let enabled = app
        .post(
            "/api/auth/mfa/enable",
            Some(cookie),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(enabled.status, StatusCode::OK, "{:?}", enabled.body);
}

/// Creates a staff member and completes first sign-in (password change, MFA).
async fn onboard_staff(
    app: &TestApp,
    admin: &str,
    permissions: &[&str],
) -> (String, String, String) {
    let username = unique("support").replace('-', ".");
    let created = app
        .post(
            "/api/platform/staff",
            Some(admin),
            json!({ "username": username, "display_name": "Support", "permissions": permissions }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["staff"]["id"].as_str().unwrap().to_string();
    let temporary = created.body["temporary_password"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, cookie, me) = sign_in(app, &username.to_uppercase(), &temporary).await;
    assert_eq!(status, StatusCode::OK, "{me:?}");
    let cookie = cookie.unwrap();
    assert_eq!(me["password_change_required"], true);
    let changed = app
        .post(
            "/api/auth/password",
            Some(&cookie),
            json!({ "current_password": temporary, "new_password": NEW_PASSWORD }),
        )
        .await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT, "{:?}", changed.body);
    enable_mfa(app, &cookie).await;
    (id, username, cookie)
}

#[tokio::test]
async fn support_staff_see_only_what_they_are_granted() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&admin).await;

    let username = unique("jane").replace('-', ".");
    let created = app
        .post(
            "/api/platform/staff",
            Some(&admin),
            json!({
                "username": username, "display_name": "Jane",
                "permissions": ["platform.tenants.read", "platform.transactions.read"]
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let temporary = created.body["temporary_password"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(created.body["staff"]["must_change_password"], true);

    // Temporary password: nothing but the password change is allowed.
    let (_, cookie, me) = sign_in(&app, &username, &temporary).await;
    let cookie = cookie.unwrap();
    assert_eq!(me["password_change_required"], true);
    let blocked = app.get("/api/platform/tenants", &cookie).await;
    assert_eq!(blocked.status, StatusCode::FORBIDDEN);
    assert_eq!(blocked.error(), "password_change_required");
    assert_eq!(
        app.post("/api/auth/mfa/setup", Some(&cookie), json!({}))
            .await
            .error(),
        "password_change_required"
    );
    let wrong = app
        .post(
            "/api/auth/password",
            Some(&cookie),
            json!({ "current_password": "not the temporary one", "new_password": NEW_PASSWORD }),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let changed = app
        .post(
            "/api/auth/password",
            Some(&cookie),
            json!({ "current_password": temporary, "new_password": NEW_PASSWORD }),
        )
        .await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT, "{:?}", changed.body);
    // Platform staff must then enrol MFA.
    assert_eq!(
        app.get("/api/platform/tenants", &cookie).await.error(),
        "mfa_setup_required"
    );
    enable_mfa(&app, &cookie).await;

    // Granted: ISP list and transactions. Not granted: staff, audit, members, ISP creation.
    assert_eq!(
        app.get("/api/platform/tenants", &cookie).await.status,
        StatusCode::OK
    );
    let entries = app
        .get(
            &format!("/api/platform/tenants/{tenant}/journal/entries"),
            &cookie,
        )
        .await;
    assert_eq!(entries.status, StatusCode::OK, "{:?}", entries.body);
    for path in [
        "/api/platform/staff".to_string(),
        format!("/api/platform/tenants/{tenant}/audit"),
        format!("/api/platform/tenants/{tenant}/members"),
        "/api/platform/audit".to_string(),
    ] {
        assert_eq!(
            app.get(&path, &cookie).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    let create_isp = app
        .post(
            "/api/platform/tenant-invitations",
            Some(&cookie),
            json!({"slug": unique("isp"), "display_name": "X", "owner_email": "x@isp.test", "owner_name": "X"}),
        )
        .await;
    assert_eq!(create_isp.status, StatusCode::FORBIDDEN);

    // The ISP can see that support looked at its transactions.
    let owner_cookie = app.owner_session(&owner).await;
    let audit = app.get("/api/audit", &owner_cookie).await;
    let viewed = audit.body.as_array().unwrap().iter().any(|row| {
        row["action"] == "platform.support_view"
            && row["details"]["resource"] == "transactions"
            && row["acting_as_platform"] == true
            && row["details"]["staff"] == username.as_str()
    });
    assert!(
        viewed,
        "support view not in the ISP's audit log: {:?}",
        audit.body
    );
}

#[tokio::test]
async fn staff_managers_cannot_escalate_or_change_their_own_access() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (_, _, manager) = onboard_staff(
        &app,
        &admin,
        &["platform.staff.manage", "platform.tenants.read"],
    )
    .await;
    let me = app.get("/api/auth/me", &manager).await;
    let manager_id = me.body["user_id"].as_str().unwrap().to_string();

    // Cannot grant what it does not hold.
    let escalate = app
        .post(
            "/api/platform/staff",
            Some(&manager),
            json!({ "username": unique("eve").replace('-', "."), "display_name": "Eve",
                    "permissions": ["platform.audit.read"] }),
        )
        .await;
    assert_eq!(escalate.status, StatusCode::FORBIDDEN);
    // Cannot change its own permissions.
    let own = app
        .call(
            Method::PATCH,
            &format!("/api/platform/staff/{manager_id}"),
            Some(&manager),
            Some(json!({ "permissions": ["platform.staff.manage", "platform.tenants.read", "platform.audit.read"] })),
        )
        .await;
    assert_eq!(own.status, StatusCode::FORBIDDEN, "{:?}", own.body);
    // Cannot suspend or reset someone holding permissions it lacks (the admin).
    let admin_id = app.get("/api/auth/me", &admin).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let suspend_admin = app
        .call(
            Method::PATCH,
            &format!("/api/platform/staff/{admin_id}"),
            Some(&manager),
            Some(json!({ "status": "disabled" })),
        )
        .await;
    assert_eq!(suspend_admin.status, StatusCode::FORBIDDEN);
    // Within its rights it can create a staff member.
    let ok = app
        .post(
            "/api/platform/staff",
            Some(&manager),
            json!({ "username": unique("tom").replace('-', "."), "display_name": "Tom",
                    "permissions": ["platform.tenants.read"], "temporary_password": "typed by the manager" }),
        )
        .await;
    assert_eq!(ok.status, StatusCode::CREATED, "{:?}", ok.body);
    // A password the manager typed is not echoed back.
    assert!(ok.body.get("temporary_password").is_none());
    // Duplicate username.
    let username = ok.body["staff"]["username"].as_str().unwrap();
    let duplicate = app
        .post(
            "/api/platform/staff",
            Some(&manager),
            json!({ "username": username, "display_name": "Tom 2", "permissions": [] }),
        )
        .await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn reset_and_suspension_end_sessions_and_temporary_passwords_expire() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (id, username, staff) = onboard_staff(&app, &admin, &["platform.tenants.read"]).await;

    let reset = app
        .post(
            &format!("/api/platform/staff/{id}/reset-password"),
            Some(&admin),
            json!({}),
        )
        .await;
    assert_eq!(reset.status, StatusCode::OK, "{:?}", reset.body);
    assert_eq!(reset.body["staff"]["mfa_enabled"], false);
    assert_eq!(
        app.get("/api/auth/me", &staff).await.status,
        StatusCode::UNAUTHORIZED
    );
    let temporary = reset.body["temporary_password"].as_str().unwrap();
    // The old password no longer works; the new temporary one does, once changed.
    assert_eq!(
        sign_in(&app, &username, NEW_PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );

    // An expired temporary password is refused with a clear message.
    sqlx::query("UPDATE isp.users SET password_expires_at = now() - interval '1 minute' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    let (status, _, body) = sign_in(&app, &username, temporary).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["message"].as_str().unwrap().contains("expired"),
        "{body:?}"
    );

    // Suspension ends sessions.
    let fresh = app
        .post(
            &format!("/api/platform/staff/{id}/reset-password"),
            Some(&admin),
            json!({}),
        )
        .await;
    let temporary = fresh.body["temporary_password"].as_str().unwrap();
    let (_, cookie, _) = sign_in(&app, &username, temporary).await;
    let cookie = cookie.unwrap();
    let suspended = app
        .call(
            Method::PATCH,
            &format!("/api/platform/staff/{id}"),
            Some(&admin),
            Some(json!({ "status": "disabled" })),
        )
        .await;
    assert_eq!(suspended.status, StatusCode::OK, "{:?}", suspended.body);
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign_in(&app, &username, temporary).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Nobody changes their own access.
    let admin_id = app.get("/api/auth/me", &admin).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let own = app
        .call(
            Method::PATCH,
            &format!("/api/platform/staff/{admin_id}"),
            Some(&admin),
            Some(json!({ "status": "disabled" })),
        )
        .await;
    assert_eq!(own.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn isp_staff_sign_in_with_their_mobile_number() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (_, owner) = app.create_isp(&admin).await;
    let (_, other_owner) = app.create_isp(&admin).await;
    let cookie = app.owner_session(&owner).await;
    // A unique Kenyan-format number per test run.
    let digits = format!("7{:08}", uuid::Uuid::new_v4().as_u128() % 100_000_000);
    let local = format!("0{} {} {}", &digits[..3], &digits[3..6], &digits[6..]);
    let e164 = format!("+254{digits}");

    let set = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&cookie),
            Some(json!({ "phone": local })),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    assert_eq!(set.body["phone"], e164.as_str());

    for login in [
        e164.clone(),
        format!("0{digits}"),
        format!("254{digits}"),
        local.clone(),
    ] {
        let (status, _, body) = sign_in(&app, &login, PASSWORD).await;
        assert_eq!(status, StatusCode::OK, "{login}: {body:?}");
    }
    assert_eq!(
        sign_in(&app, &e164, "wrong password here").await.0,
        StatusCode::UNAUTHORIZED
    );

    // The number belongs to one account only.
    let other = app.owner_session(&other_owner).await;
    let taken = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&other),
            Some(json!({ "phone": e164 })),
        )
        .await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    let invalid = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&other),
            Some(json!({ "phone": "12" })),
        )
        .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);

    // Removing it is allowed (the owner still has an email address).
    let cleared = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&cookie),
            Some(json!({ "phone": null })),
        )
        .await;
    assert_eq!(cleared.status, StatusCode::OK);
    assert_eq!(
        sign_in(&app, &e164, PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn stale_password_snapshot_cannot_survive_a_reset() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (id, username, old_cookie) = onboard_staff(&app, &admin, &["platform.tenants.read"]).await;
    let user_id: uuid::Uuid = id.parse().unwrap();

    // Capture the credential which a login or password-change request might
    // be verifying outside the database while another request resets it.
    let old_hash: String = sqlx::query_scalar("SELECT password_hash FROM isp.users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&app.migrator_pool)
        .await
        .unwrap();
    let reset = app
        .post(
            &format!("/api/platform/staff/{id}/reset-password"),
            Some(&admin),
            json!({}),
        )
        .await;
    assert_eq!(reset.status, StatusCode::OK);
    let temporary = reset.body["temporary_password"].as_str().unwrap();
    assert_eq!(
        app.get("/api/auth/me", &old_cookie).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Deterministic regression at the exact boundary after Argon2. A stale
    // verification result must not authorize the login transaction.
    let matched: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.auth_recheck_credentials($1,$2,$3,$4))",
    )
    .bind(user_id)
    .bind("username")
    .bind(&username)
    .bind(&old_hash)
    .fetch_one(&app.app_pool)
    .await
    .unwrap();
    assert!(!matched);
    let (status, cookie, _) = sign_in(&app, &username, temporary).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = cookie.unwrap();
    let session_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM isp.sessions WHERE user_id=$1 AND revoked_at IS NULL")
            .bind(user_id)
            .fetch_one(&app.app_pool)
            .await
            .unwrap();

    // Even with a valid current session, the old observed hash cannot
    // overwrite the new password. No new hash or session is created.
    let replacement = app
        .state
        .hasher
        .hash("another long password".into())
        .await
        .unwrap();
    let mut tx = isp_api::db::begin_scoped(&app.app_pool, &isp_api::db::Scope::user(user_id))
        .await
        .unwrap();
    let changed: bool = sqlx::query_scalar("SELECT isp.change_own_password($1,$2,$3,$4)")
        .bind(user_id)
        .bind(session_id)
        .bind(&old_hash)
        .bind(replacement)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(!changed);
    tx.commit().await.unwrap();

    // The 72-hour deadline also covers a session issued before expiry.
    sqlx::query("UPDATE isp.users SET password_expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(user_id)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.status,
        StatusCode::UNAUTHORIZED
    );
    let change = app
        .post(
            "/api/auth/password",
            Some(&cookie),
            json!({"current_password":temporary,"new_password":NEW_PASSWORD}),
        )
        .await;
    assert_eq!(change.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn concurrent_first_password_changes_have_one_winner() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let username = unique("race").replace('-', ".");
    let created = app
        .post(
            "/api/platform/staff",
            Some(&admin),
            json!({"username":username,"display_name":"Race","permissions":["platform.tenants.read"]}),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let temp = created.body["temporary_password"].as_str().unwrap();
    let (_, a, _) = sign_in(&app, &username, temp).await;
    let (_, b, _) = sign_in(&app, &username, temp).await;
    let a = a.unwrap();
    let b = b.unwrap();
    let password_a = "first recipient chosen password";
    let password_b = "second recipient chosen password";
    let (first, second) = tokio::join!(
        app.post(
            "/api/auth/password",
            Some(&a),
            json!({"current_password":temp,"new_password":password_a}),
        ),
        app.post(
            "/api/auth/password",
            Some(&b),
            json!({"current_password":temp,"new_password":password_b}),
        ),
    );
    assert_eq!(
        [first.status, second.status]
            .iter()
            .filter(|status| **status == StatusCode::NO_CONTENT)
            .count(),
        1,
        "{:?} / {:?}",
        first.body,
        second.body
    );
    let (winner, loser, winner_password) = if first.status == StatusCode::NO_CONTENT {
        (&a, &b, password_a)
    } else {
        (&b, &a, password_b)
    };
    assert_eq!(app.get("/api/auth/me", winner).await.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/auth/me", loser).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign_in(&app, &username, temp).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign_in(&app, &username, winner_password).await.0,
        StatusCode::OK
    );
}
