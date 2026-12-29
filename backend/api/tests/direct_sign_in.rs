//! ISPs that do not use email: an owner or staff member is given a username (and optionally a mobile
//! number) with a temporary password. Sign-in by username or mobile; the ISP resets its own staff.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{base32_decode, unique, TestApp, PASSWORD};
use isp_api::auth::totp;
use serde_json::{json, Value};

/// A fresh Kenyan mobile number per call: (local form, international form).
fn fresh_phone() -> (String, String) {
    let digits = uuid::Uuid::new_v4().as_u128() % 100_000_000;
    (format!("07{digits:08}"), format!("+2547{digits:08}"))
}

const NEW_PASSWORD: &str = "a brand new sign-in password";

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

/// First sign-in with the temporary password: change it, set up two-step; returns a working session.
async fn first_sign_in(app: &TestApp, login: &str, temporary: &str) -> String {
    let (status, cookie, me) = sign_in(app, login, temporary).await;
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
    cookie
}

async fn isp_with_direct_owner(app: &TestApp) -> (String, String, String, String) {
    let platform = app.platform_session().await;
    let slug = unique("isp");
    let username = unique("owner").replace('-', ".");
    let created = app
        .post(
            "/api/platform/tenants/direct",
            Some(&platform),
            json!({
                "slug": slug, "display_name": format!("ISP {slug}"),
                "owner_username": username, "owner_name": "Owner"
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let temporary = created.body["temporary_password"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!created.body.to_string().contains("argon2"));
    let tenant = created.body["tenant_id"].as_str().unwrap().to_string();
    (platform, tenant, username, temporary)
}

#[tokio::test]
async fn an_isp_owner_without_email_signs_in_and_hands_out_staff_sign_ins() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (platform, tenant, owner_name, temporary) = isp_with_direct_owner(&app).await;

    // The ISP is active and the owner signs in by username (any letter case).
    let list = app
        .get(&format!("/api/platform/tenants?q={tenant}"), &platform)
        .await;
    assert_eq!(list.status, StatusCode::OK);
    let owner = first_sign_in(&app, &owner_name.to_uppercase(), &temporary).await;

    // The owner gives a staff member a username and a mobile number, no email.
    let (local_phone, intl_phone) = fresh_phone();
    let staff_name = unique("staff").replace('-', ".");
    let created = app
        .post(
            "/api/users/direct",
            Some(&owner),
            json!({
                "username": staff_name, "display_name": "Front desk", "role": "admin",
                "phone": local_phone
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let staff_id = created.body["user_id"].as_str().unwrap().to_string();
    let staff_temp = created.body["temporary_password"]
        .as_str()
        .unwrap()
        .to_string();

    // The staff list shows the username and that this ISP may reset the password.
    let members = app.get("/api/users", &owner).await;
    let row = members
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user_id"] == staff_id.as_str())
        .unwrap();
    assert_eq!(row["username"], staff_name.as_str());
    assert_eq!(row["can_reset_password"], true);
    assert!(row["email"].is_null());

    // Signs in by mobile number too.
    let (status, _, me) = sign_in(&app, &intl_phone, &staff_temp).await;
    assert_eq!(status, StatusCode::OK, "{me:?}");
    assert_eq!(me["password_change_required"], true);

    // The same username, or mobile, is refused for anyone else.
    let dup = app
        .post(
            "/api/users/direct",
            Some(&owner),
            json!({ "username": staff_name, "display_name": "Other", "role": "admin" }),
        )
        .await;
    assert_eq!(dup.status, StatusCode::CONFLICT, "{:?}", dup.body);

    // The owner resets that staff member's password; the old one stops working.
    let reset = app
        .post(
            &format!("/api/users/{staff_id}/reset-password"),
            Some(&owner),
            json!({}),
        )
        .await;
    assert_eq!(reset.status, StatusCode::OK, "{:?}", reset.body);
    let new_temp = reset.body["temporary_password"].as_str().unwrap();
    assert_ne!(new_temp, staff_temp);
    assert_eq!(
        sign_in(&app, &staff_name, &staff_temp).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(sign_in(&app, &staff_name, new_temp).await.0, StatusCode::OK);

    // Nobody resets their own password this way.
    let me_id = app.get("/api/auth/me", &owner).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let own = app
        .post(
            &format!("/api/users/{me_id}/reset-password"),
            Some(&owner),
            json!({}),
        )
        .await;
    assert_eq!(own.status, StatusCode::BAD_REQUEST, "{:?}", own.body);

    // A role above the caller's own cannot be handed out.
    let staff_session = first_sign_in(&app, &staff_name, new_temp).await;
    let escalate = app
        .post(
            "/api/users/direct",
            Some(&staff_session),
            json!({ "username": unique("boss").replace('-', "."), "display_name": "Boss", "role": "owner" }),
        )
        .await;
    assert_eq!(
        escalate.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        escalate.body
    );
}

#[tokio::test]
async fn an_isp_cannot_reset_an_account_it_did_not_create() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    // A member who joined by invitation signs in with their own account.
    let member_email = format!("{}@isp.test", unique("member"));
    app.invite_member(&owner, &member_email, "admin").await;
    let members = app.get("/api/users", &owner).await;
    let member_id = members
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["email"] == member_email.as_str())
        .unwrap()["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let reset = app
        .post(
            &format!("/api/users/{member_id}/reset-password"),
            Some(&owner),
            json!({}),
        )
        .await;
    assert_eq!(reset.status, StatusCode::CONFLICT, "{:?}", reset.body);
    // Their password is untouched.
    assert_eq!(
        app.login(&member_email, PASSWORD).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn support_can_give_an_isp_awaiting_its_owner_a_sign_in() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let slug = unique("isp");
    let invited = app
        .post(
            "/api/platform/tenant-invitations",
            Some(&platform),
            json!({
                "slug": slug, "display_name": format!("ISP {slug}"),
                "owner_email": format!("{}@isp.test", unique("owner")), "owner_name": "Owner"
            }),
        )
        .await;
    assert_eq!(invited.status, StatusCode::CREATED, "{:?}", invited.body);
    let tenant = invited.body["invitation"]["tenant_id"].as_str().unwrap();

    let username = unique("owner").replace('-', ".");
    let (owner_phone, _) = fresh_phone();
    let given = app
        .post(
            &format!("/api/platform/tenants/{tenant}/owner-sign-in"),
            Some(&platform),
            json!({ "owner_username": username, "owner_name": "Owner", "owner_phone": owner_phone }),
        )
        .await;
    assert_eq!(given.status, StatusCode::CREATED, "{:?}", given.body);
    let temporary = given.body["temporary_password"].as_str().unwrap();
    assert_eq!(sign_in(&app, &username, temporary).await.0, StatusCode::OK);
    // The email invitation was replaced: a second owner cannot be given a sign-in.
    let again = app
        .post(
            &format!("/api/platform/tenants/{tenant}/owner-sign-in"),
            Some(&platform),
            json!({ "owner_username": unique("two").replace('-', "."), "owner_name": "Two" }),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);
}

#[tokio::test]
async fn resets_never_cross_isps_or_reach_a_higher_role() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (_p1, _t1, owner1_name, temp1) = isp_with_direct_owner(&app).await;
    let (_p2, _t2, owner2_name, temp2) = isp_with_direct_owner(&app).await;
    let owner1 = first_sign_in(&app, &owner1_name, &temp1).await;
    let owner2 = first_sign_in(&app, &owner2_name, &temp2).await;

    let admin_name = unique("admin").replace('-', ".");
    let made = app
        .post(
            "/api/users/direct",
            Some(&owner1),
            json!({ "username": admin_name, "display_name": "Admin", "role": "admin" }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let admin_id = made.body["user_id"].as_str().unwrap().to_string();
    let admin_temp = made.body["temporary_password"]
        .as_str()
        .unwrap()
        .to_string();

    // Another ISP's owner cannot reach this ISP's staff.
    let other = app
        .post(
            &format!("/api/users/{admin_id}/reset-password"),
            Some(&owner2),
            json!({}),
        )
        .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND, "{:?}", other.body);

    // An administrator cannot reset the owner above them.
    let admin = first_sign_in(&app, &admin_name, &admin_temp).await;
    let owner1_id = app.get("/api/auth/me", &owner1).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let up = app
        .post(
            &format!("/api/users/{owner1_id}/reset-password"),
            Some(&admin),
            json!({}),
        )
        .await;
    assert_eq!(up.status, StatusCode::FORBIDDEN, "{:?}", up.body);
}

#[tokio::test]
async fn support_can_deactivate_or_change_a_staff_role_but_never_an_owner() {
    use axum::http::Method;
    let Some(app) = common::setup().await else {
        return;
    };
    let (platform, tenant, owner_username, temporary) = isp_with_direct_owner(&app).await;
    let owner = first_sign_in(&app, &owner_username, &temporary).await;
    let staff_name = unique("staff").replace('-', ".");
    let made = app
        .post(
            "/api/users/direct",
            Some(&owner),
            json!({ "username": staff_name, "display_name": "Staff", "role": "support" }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let staff_id = made.body["user_id"].as_str().unwrap().to_string();
    let staff_password = made.body["temporary_password"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/api/platform/tenants/{tenant}/members/{staff_id}");

    let role = app
        .call(
            Method::PATCH,
            &path,
            Some(&platform),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(role.status, StatusCode::OK, "{:?}", role.body);
    assert_eq!(role.body["role"], "viewer");
    let off = app
        .call(
            Method::PATCH,
            &path,
            Some(&platform),
            Some(json!({ "status": "suspended" })),
        )
        .await;
    assert_eq!(off.status, StatusCode::OK, "{:?}", off.body);
    assert_eq!(off.body["membership_status"], "suspended");
    let on = app
        .call(
            Method::PATCH,
            &path,
            Some(&platform),
            Some(json!({ "status": "active" })),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
    // The sign-in is still the staff member's own.
    assert_eq!(
        sign_in(&app, &staff_name, &staff_password).await.0,
        StatusCode::OK
    );

    // Owners are out of reach, both as a target and as a new role.
    let owner_id = {
        let members = app
            .get(
                &format!("/api/platform/tenants/{tenant}/members"),
                &platform,
            )
            .await;
        members.body.as_array().unwrap()[..]
            .iter()
            .find(|m| m["role"] == "owner")
            .unwrap()["user_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let hit_owner = app
        .call(
            Method::PATCH,
            &format!("/api/platform/tenants/{tenant}/members/{owner_id}"),
            Some(&platform),
            Some(json!({ "status": "suspended" })),
        )
        .await;
    assert_eq!(
        hit_owner.status,
        StatusCode::CONFLICT,
        "{:?}",
        hit_owner.body
    );
    let promote = app
        .call(
            Method::PATCH,
            &path,
            Some(&platform),
            Some(json!({ "role": "owner" })),
        )
        .await;
    assert_eq!(promote.status, StatusCode::CONFLICT, "{:?}", promote.body);
    // An ISP's own owner cannot use the platform route.
    let by_owner = app
        .call(
            Method::PATCH,
            &path,
            Some(&owner),
            Some(json!({ "status": "suspended" })),
        )
        .await;
    assert_eq!(
        by_owner.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        by_owner.body
    );
}
