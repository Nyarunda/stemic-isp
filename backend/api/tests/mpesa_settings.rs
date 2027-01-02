//! M-Pesa settings and credentials (Phase 6C, slice 1): owner-only, off by
//! default, write-only credentials, environment switching, and isolation.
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
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let email = format!("{}@isp.test", unique("admin"));
    app.invite_member(&owner, &email, "admin").await;
    let admin = app.login(&email, PASSWORD).await.cookie().unwrap();
    Isp {
        tenant,
        owner,
        admin,
    }
}

async fn put_settings(app: &TestApp, cookie: &str, body: Value) -> common::Reply {
    app.call(Method::PUT, "/api/mpesa/settings", Some(cookie), Some(body))
        .await
}

async fn put_credentials(app: &TestApp, cookie: &str, environment: &str) -> common::Reply {
    app.call(
        Method::PUT,
        &format!("/api/mpesa/credentials/{environment}"),
        Some(cookie),
        Some(json!({
            "consumer_key": "KEY-abc123", "consumer_secret": "SECRET-xyz789",
            "passkey": "PASSKEY-q1w2e3"
        })),
    )
    .await
}

fn settings(environment: &str, enabled: bool, paybill: Option<&str>, till: Option<&str>) -> Value {
    json!({"environment": environment, "enabled": enabled,
           "paybill_shortcode": paybill, "till_number": till})
}

#[tokio::test]
async fn m_pesa_is_off_and_empty_until_the_owner_configures_it() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let reply = app.get("/api/mpesa/settings", &isp.owner).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["environment"], "sandbox");
    assert_eq!(reply.body["enabled"], false);
    assert_eq!(reply.body["paybill_shortcode"], Value::Null);
    assert_eq!(reply.body["credentials"]["sandbox"], false);
    assert_eq!(reply.body["credentials"]["production"], false);
}

#[tokio::test]
async fn only_the_owner_can_read_or_change_anything() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let write = put_settings(
        &app,
        &isp.admin,
        settings("sandbox", false, Some("123456"), None),
    )
    .await;
    assert_eq!(write.status, StatusCode::FORBIDDEN, "{:?}", write.body);
    let creds = put_credentials(&app, &isp.admin, "sandbox").await;
    assert_eq!(creds.status, StatusCode::FORBIDDEN, "{:?}", creds.body);
    // Nothing was stored by the refused calls.
    let read = app.get("/api/mpesa/settings", &isp.owner).await;
    assert_eq!(read.body["paybill_shortcode"], Value::Null);
    assert_eq!(read.body["credentials"]["sandbox"], false);
}

#[tokio::test]
async fn switching_on_needs_a_shortcode_and_credentials_for_that_environment() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    // No shortcode at all.
    let none = put_settings(&app, &isp.owner, settings("sandbox", true, None, None)).await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST, "{:?}", none.body);
    // Shortcode but no credentials yet.
    let no_creds = put_settings(
        &app,
        &isp.owner,
        settings("sandbox", true, Some("123456"), None),
    )
    .await;
    assert_eq!(no_creds.status, StatusCode::CONFLICT, "{:?}", no_creds.body);
    // Sandbox credentials do not allow production.
    assert_eq!(
        put_credentials(&app, &isp.owner, "sandbox").await.status,
        StatusCode::NO_CONTENT
    );
    let wrong_env = put_settings(
        &app,
        &isp.owner,
        settings("production", true, Some("123456"), None),
    )
    .await;
    assert_eq!(
        wrong_env.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        wrong_env.body
    );
    // Sandbox is now allowed, and a Till alone is enough.
    let on = put_settings(
        &app,
        &isp.owner,
        settings("sandbox", true, None, Some("654321")),
    )
    .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
    assert_eq!(on.body["enabled"], true);
    assert_eq!(on.body["till_number"], "654321");
    assert_eq!(on.body["credentials"]["sandbox"], true);
}

#[tokio::test]
async fn switching_environment_requires_switching_off_first() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    for environment in ["sandbox", "production"] {
        assert_eq!(
            put_credentials(&app, &isp.owner, environment).await.status,
            StatusCode::NO_CONTENT
        );
    }
    let on = put_settings(
        &app,
        &isp.owner,
        settings("sandbox", true, Some("123456"), Some("654321")),
    )
    .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
    // Going live in one step is refused.
    let live = put_settings(
        &app,
        &isp.owner,
        settings("production", true, Some("123456"), Some("654321")),
    )
    .await;
    assert_eq!(live.status, StatusCode::BAD_REQUEST, "{:?}", live.body);
    // Off first, then on, is accepted.
    let off = put_settings(
        &app,
        &isp.owner,
        settings("production", false, Some("123456"), Some("654321")),
    )
    .await;
    assert_eq!(off.status, StatusCode::OK, "{:?}", off.body);
    assert_eq!(off.body["environment"], "production");
    assert_eq!(off.body["enabled"], false);
    let again = put_settings(
        &app,
        &isp.owner,
        settings("production", true, Some("123456"), Some("654321")),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
}

#[tokio::test]
async fn bad_values_are_refused() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    for bad in ["1234", "12345678", "12a456", "123 456"] {
        let reply = put_settings(
            &app,
            &isp.owner,
            settings("sandbox", false, Some(bad), None),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{bad}: {:?}",
            reply.body
        );
    }
    let environment = put_settings(
        &app,
        &isp.owner,
        settings("staging", false, Some("123456"), None),
    )
    .await;
    assert_eq!(environment.status, StatusCode::BAD_REQUEST);
    let missing = app
        .call(
            Method::PUT,
            "/api/mpesa/credentials/staging",
            Some(&isp.owner),
            Some(json!({"consumer_key": "a", "consumer_secret": "b", "passkey": "c"})),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let spaces = app
        .call(
            Method::PUT,
            "/api/mpesa/credentials/sandbox",
            Some(&isp.owner),
            Some(json!({"consumer_key": "has space", "consumer_secret": "b", "passkey": "c"})),
        )
        .await;
    assert_eq!(spaces.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn credentials_are_write_only_audited_without_values_and_not_reachable_generically() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    assert_eq!(
        put_credentials(&app, &isp.owner, "sandbox").await.status,
        StatusCode::NO_CONTENT
    );
    // No endpoint returns the values.
    let read = app.get("/api/mpesa/settings", &isp.owner).await;
    let text = read.body.to_string();
    for value in ["KEY-abc123", "SECRET-xyz789", "PASSKEY-q1w2e3"] {
        assert!(!text.contains(value), "settings leaked a credential");
    }
    assert_eq!(read.body["credentials"]["sandbox"], true);
    // The generic secrets route cannot write or replace the M-Pesa names.
    let generic = app
        .call(
            Method::PUT,
            "/api/secrets/mpesa.sandbox",
            Some(&isp.owner),
            Some(json!({"value": "overwrite"})),
        )
        .await;
    assert_eq!(generic.status, StatusCode::FORBIDDEN, "{:?}", generic.body);
    // The audit record names the environment and carries no secret.
    let owner_id: Uuid = app.get("/api/auth/me", &isp.owner).await.body["user_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(owner_id),
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM isp.audit_log \
         WHERE tenant_id = $1 AND action = 'mpesa.credentials.put'",
    )
    .bind(isp.tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].contains("sandbox"));
    for value in ["KEY-abc123", "SECRET-xyz789", "PASSKEY-q1w2e3"] {
        assert!(!rows[0].contains(value), "audit leaked a credential");
    }
}

#[tokio::test]
async fn settings_are_isolated_between_isps() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app).await;
    let b = isp(&app).await;
    assert_eq!(
        put_credentials(&app, &a.owner, "sandbox").await.status,
        StatusCode::NO_CONTENT
    );
    let saved = put_settings(
        &app,
        &a.owner,
        settings("sandbox", true, Some("123456"), None),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let other = app.get("/api/mpesa/settings", &b.owner).await;
    assert_eq!(other.body["enabled"], false);
    assert_eq!(other.body["paybill_shortcode"], Value::Null);
    assert_eq!(other.body["credentials"]["sandbox"], false);
}

#[tokio::test]
async fn the_initiator_login_is_owner_only_write_only_and_audited_without_values() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let body = json!({"initiator_name": "testapi-user", "initiator_password": "Init-Pass-9x"});
    let admin = app
        .call(
            Method::PUT,
            "/api/mpesa/initiator/sandbox",
            Some(&isp.admin),
            Some(body.clone()),
        )
        .await;
    assert_eq!(admin.status, StatusCode::FORBIDDEN);
    let unknown = app
        .call(
            Method::PUT,
            "/api/mpesa/initiator/staging",
            Some(&isp.owner),
            Some(body.clone()),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let spaces = app
        .call(
            Method::PUT,
            "/api/mpesa/initiator/sandbox",
            Some(&isp.owner),
            Some(json!({"initiator_name": "has space", "initiator_password": "x"})),
        )
        .await;
    assert_eq!(spaces.status, StatusCode::BAD_REQUEST);
    let before = app.get("/api/mpesa/settings", &isp.owner).await;
    assert_eq!(before.body["credentials"]["initiator_sandbox"], false);
    let saved = app
        .call(
            Method::PUT,
            "/api/mpesa/initiator/sandbox",
            Some(&isp.owner),
            Some(body),
        )
        .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT);
    let read = app.get("/api/mpesa/settings", &isp.owner).await;
    assert_eq!(read.body["credentials"]["initiator_sandbox"], true);
    assert_eq!(read.body["credentials"]["initiator_production"], false);
    let text = read.body.to_string();
    for value in ["testapi-user", "Init-Pass-9x"] {
        assert!(!text.contains(value), "settings leaked the initiator login");
    }
    let generic = app
        .call(
            Method::PUT,
            "/api/secrets/mpesa.initiator.sandbox",
            Some(&isp.owner),
            Some(json!({"value": "overwrite"})),
        )
        .await;
    assert_eq!(generic.status, StatusCode::FORBIDDEN);
    let owner_id: Uuid = app.get("/api/auth/me", &isp.owner).await.body["user_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(owner_id),
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM isp.audit_log \
         WHERE tenant_id = $1 AND action = 'mpesa.initiator.put'",
    )
    .bind(isp.tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rows.len(), 1);
    for value in ["testapi-user", "Init-Pass-9x"] {
        assert!(!rows[0].contains(value), "audit leaked the initiator login");
    }
}

#[tokio::test]
async fn the_safaricom_certificate_is_owner_only_checked_and_audited_by_environment() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let pem = "-----BEGIN CERTIFICATE-----
MIIDGTCCAgGgAwIBAgIUW+r/yqVvDUlJ9MPVCBoTdL+ho2MwDQYJKoZIhvcNAQEL
BQAwGzEZMBcGA1UEAwwQc3RlbWljLXRlc3Qtb25seTAgFw0yNzAxMDIwNzU0MDVa
GA8yMTI2MTIwOTA3NTQwNVowGzEZMBcGA1UEAwwQc3RlbWljLXRlc3Qtb25seTCC
ASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEBAI5NL3JJ08qiwVdMcHlXu342
XUSuVjCzVfVM47Nw2dNi8+K719WmD/E0Tef/xZUU8ELwrTMyBRJEs3eRY3COejIE
3XKM7wofFcr6ogFIMfaXPMSru498GUJ1azq6+1QVMCkr8dwMrDZLbEZhz3uAIBSY
jTpMda/qsdZJuQbqhkdA1pNkQ5FwVfx/5K3BUYKIfJgkIdeI0PyZgEwIINxMzQ29
t62BAqxiXXk1rSABkn2kFeMnnRTZheSt4O7ECGmEZ3b9OhPIuMvoK9itiH9KPOGa
vJI8pUdzMT4ZlIr2Xy5bl8DNMMQGawGIvVaVcJ8RBsvaPZTvR7p+f9g762VfTt8C
AwEAAaNTMFEwHQYDVR0OBBYEFG+hi5pTpebuMxSMN0DpDYAawR/0MB8GA1UdIwQY
MBaAFG+hi5pTpebuMxSMN0DpDYAawR/0MA8GA1UdEwEB/wQFMAMBAf8wDQYJKoZI
hvcNAQELBQADggEBAID/17qCWCLLwuR9rB1wszB6+GNWe30bx/QbuaOGSdQazcxQ
p+G83KMayxlwZQvj4+1k6kGS+efBt9F5ZYFl3qrNS8qBUktX9Mf2NT7YKny2OXzL
9qJnE/2efv9/kwbcj86B8uebCZEPCl7IxApYM84cCuHyZP0TAGShPNBenKqWTQFl
pOHqz3lrvfBv1hyr7gO/J85mD/iXnzO0wU5oD+6D9fpB/7QNmrpHUUlR2YDCYWEP
Rt+PVD68Q6FjseczB1TFqSL7J6wsCUjC9ThNKKkSmdKmN3uw5GwEFly7SXAufcOY
zpjX1tgQ77W1gzlwaYc+avdN1JnxqZFFJtT/8zA=
-----END CERTIFICATE-----";
    let body = json!({ "certificate": pem });
    let admin = app
        .call(
            Method::PUT,
            "/api/mpesa/certificate/sandbox",
            Some(&isp.admin),
            Some(body.clone()),
        )
        .await;
    assert_eq!(admin.status, StatusCode::FORBIDDEN);
    let junk = app
        .call(
            Method::PUT,
            "/api/mpesa/certificate/sandbox",
            Some(&isp.owner),
            Some(json!({ "certificate": "hello" })),
        )
        .await;
    assert_eq!(junk.status, StatusCode::BAD_REQUEST);
    let unknown = app
        .call(
            Method::PUT,
            "/api/mpesa/certificate/staging",
            Some(&isp.owner),
            Some(body.clone()),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let saved = app
        .call(
            Method::PUT,
            "/api/mpesa/certificate/sandbox",
            Some(&isp.owner),
            Some(body),
        )
        .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{:?}", saved.body);
    let read = app.get("/api/mpesa/settings", &isp.owner).await;
    assert_eq!(read.body["credentials"]["certificate_sandbox"], true);
    assert_eq!(read.body["credentials"]["certificate_production"], false);
    assert!(!read.body.to_string().contains("BEGIN CERTIFICATE"));
}
