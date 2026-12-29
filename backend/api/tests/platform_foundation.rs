//! Phase 1B integration tests: authentication, sessions, MFA, authorization,
//! tenant isolation, journal integrity, outbox recovery and secrets.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{setup, test_keyring, unique, PASSWORD};
use isp_api::auth::totp;
use isp_api::db::{begin_scoped, Scope};
use isp_api::outbox::{self, BoxFuture, Consumer, OutboxEvent};
use isp_api::secrets_store;
use isp_domain::Permission;
use serde_json::json;
use sqlx::PgConnection;
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

#[tokio::test]
async fn schema_permissions_match_domain_catalogue() {
    let Some(app) = setup().await else { return };
    let mut db_keys: Vec<String> =
        sqlx::query_scalar("SELECT key FROM isp.permissions ORDER BY key")
            .fetch_all(&app.app_pool)
            .await
            .unwrap();
    let mut domain_keys: Vec<String> = Permission::ALL
        .iter()
        .map(|p| p.key().to_string())
        .collect();
    db_keys.sort();
    domain_keys.sort();
    assert_eq!(db_keys, domain_keys);
}

#[tokio::test]
async fn sign_in_sessions_mfa_and_lockout() {
    let Some(app) = setup().await else { return };
    let admin = app.create_platform_admin().await;

    // Wrong password and unknown account look identical.
    let wrong = app.login(&admin, "not the right password").await;
    let unknown = app.login("nobody-here@stemic.test", PASSWORD).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body, unknown.body);

    // Platform staff must set up MFA before using platform routes.
    let login = app.login(&admin, PASSWORD).await;
    assert_eq!(login.status, StatusCode::OK);
    let cookie = login.cookie().unwrap();
    assert!(login
        .headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("HttpOnly"));
    assert_eq!(login.body["mfa_setup_required"], true);
    let blocked = app.get("/api/platform/tenants", &cookie).await;
    assert_eq!(blocked.error(), "mfa_setup_required");

    let setup = app
        .post("/api/auth/mfa/setup", Some(&cookie), json!({}))
        .await;
    assert_eq!(setup.status, StatusCode::OK);
    let secret = common::base32_decode(setup.body["secret"].as_str().unwrap());
    let bad = app
        .post(
            "/api/auth/mfa/enable",
            Some(&cookie),
            json!({ "code": "000000" }),
        )
        .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
    let enrollment_time = isp_api::auth::unix_now();
    let code = totp::code_for(&secret, enrollment_time).unwrap();
    let enabled = app
        .post(
            "/api/auth/mfa/enable",
            Some(&cookie),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(enabled.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/platform/tenants", &cookie).await.status,
        StatusCode::OK
    );

    // Only a hash of the token is stored.
    let token = cookie.split_once('=').unwrap().1.to_string();
    let stored_plain: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.sessions WHERE token_hash = convert_to($1, 'UTF8'))",
    )
    .bind(&token)
    .fetch_one(&app.app_pool)
    .await
    .unwrap();
    assert!(!stored_plain);

    // Logout revokes the session server-side.
    let logout = app.post("/api/auth/logout", Some(&cookie), json!({})).await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.status,
        StatusCode::UNAUTHORIZED
    );

    // A new sign-in needs the second step before anything else.
    let again = app.login(&admin, PASSWORD).await;
    let cookie = again.cookie().unwrap();
    assert_eq!(again.body["mfa_required"], true);
    assert_eq!(
        app.get("/api/platform/tenants", &cookie).await.error(),
        "mfa_required"
    );
    let replay = totp::code_for(&secret, enrollment_time).unwrap();
    assert_eq!(
        app.post(
            "/api/auth/mfa/verify",
            Some(&cookie),
            json!({"code":replay})
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    let code = totp::code_for(
        &secret,
        (enrollment_time + 30).max(isp_api::auth::unix_now()),
    )
    .unwrap();
    assert_eq!(
        app.post(
            "/api/auth/mfa/verify",
            Some(&cookie),
            json!({ "code": code })
        )
        .await
        .status,
        StatusCode::OK
    );

    // Cross-site requests are refused.
    let cross = app
        .call_with_origin(
            Method::POST,
            "/api/auth/logout",
            Some(&cookie),
            Some(json!({})),
            Some("https://evil.test"),
        )
        .await;
    assert_eq!(cross.error(), "bad_origin");
    let no_origin = app
        .call_with_origin(
            Method::POST,
            "/api/auth/logout",
            Some(&cookie),
            Some(json!({})),
            None,
        )
        .await;
    assert_eq!(no_origin.error(), "bad_origin");

    // Password successes must not reset MFA failures across new sessions.
    for _ in 0..5 {
        let pending = app.login(&admin, PASSWORD).await.cookie().unwrap();
        assert_eq!(
            app.post(
                "/api/auth/mfa/verify",
                Some(&pending),
                json!({"code":"bad"})
            )
            .await
            .status,
            StatusCode::UNAUTHORIZED
        );
    }
    let mfa_failures: i32 =
        sqlx::query_scalar("SELECT mfa_failed_logins FROM isp.users WHERE email = $1")
            .bind(&admin)
            .fetch_one(&app.migrator_pool)
            .await
            .unwrap();
    assert_eq!(mfa_failures, 5);

    // Lockout: after 5 failures the correct password is refused too.
    let (_, owner) = app.create_isp(&cookie).await;
    for _ in 0..5 {
        assert_eq!(
            app.login(&owner, "wrong password attempt").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        app.login(&owner, PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn tenant_isolation_and_privilege_escalation() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (tenant_a, owner_a) = app.create_isp(&platform).await;
    let (tenant_b, owner_b) = app.create_isp(&platform).await;

    // Owners must set up MFA before their role works.
    let login = app.login(&owner_a, PASSWORD).await;
    let pending = login.cookie().unwrap();
    assert_eq!(
        app.get("/api/users", &pending).await.error(),
        "mfa_setup_required"
    );

    let owner_a_cookie = app.owner_session(&owner_a).await;
    let me = app.get("/api/auth/me", &owner_a_cookie).await;
    assert_eq!(me.body["active_tenant"]["id"], tenant_a.to_string());

    // Owner A cannot select ISP B, whatever id the browser sends.
    // An email that already has an account is not silently linked as owner.
    let relink = app
        .post(
            "/api/platform/tenant-invitations",
            Some(&platform),
            json!({
                "slug": unique("isp"), "display_name": "Relink attempt",
                "owner_email": owner_b, "owner_name": "Owner"
            }),
        )
        .await;
    assert_eq!(relink.status, StatusCode::CREATED, "{:?}", relink.body);
    let relink_tenant = relink.body["invitation"]["tenant_id"].as_str().unwrap();
    let relink_view = app.get("/api/platform/tenants", &platform).await;
    assert!(relink_view.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| { r["id"] == relink_tenant && r["members"] == 0 }));

    let switch = app
        .post(
            "/api/auth/tenant",
            Some(&owner_a_cookie),
            json!({ "tenant_id": tenant_b }),
        )
        .await;
    assert_eq!(switch.status, StatusCode::FORBIDDEN);

    // Owner A creates an admin and a support user.
    let admin_email = format!("{}@isp.test", unique("admin"));
    let support_email = format!("{}@isp.test", unique("support"));
    for (email, role) in [(&admin_email, "admin"), (&support_email, "support")] {
        app.invite_member(&owner_a_cookie, email, role).await;
    }

    // Users list shows only ISP A's people.
    let users = app.get("/api/users", &owner_a_cookie).await;
    let emails: Vec<&str> = users
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["email"].as_str().unwrap())
        .collect();
    assert!(emails.contains(&owner_a.as_str()) && emails.contains(&admin_email.as_str()));
    assert!(!emails.contains(&owner_b.as_str()));

    // An email that exists in another ISP is not revealed or linked.
    let clash = app
        .post(
            "/api/invitations",
            Some(&owner_a_cookie),
            json!({ "email": owner_b, "display_name": "x", "role": "viewer" }),
        )
        .await;
    assert_eq!(clash.status, StatusCode::CREATED);

    // Admin: may not create an owner, change their own role, or edit the owner.
    let admin_cookie = app.login(&admin_email, PASSWORD).await.cookie().unwrap();
    let make_owner = app
        .post("/api/invitations", Some(&admin_cookie), json!({ "email": format!("{}@isp.test", unique("x")), "display_name": "x", "role": "owner" }))
        .await;
    assert_eq!(make_owner.status, StatusCode::FORBIDDEN);
    let admin_id = app.get("/api/auth/me", &admin_cookie).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let self_promote = app
        .call(
            Method::PATCH,
            &format!("/api/users/{admin_id}"),
            Some(&admin_cookie),
            Some(json!({ "role": "owner" })),
        )
        .await;
    assert_eq!(self_promote.status, StatusCode::FORBIDDEN);
    let owner_id = app.get("/api/auth/me", &owner_a_cookie).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let demote_owner = app
        .call(
            Method::PATCH,
            &format!("/api/users/{owner_id}"),
            Some(&admin_cookie),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(demote_owner.status, StatusCode::FORBIDDEN);

    // Support: can read users, cannot manage them or read the journal of another ISP.
    let support_cookie = app.login(&support_email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/users", &support_cookie).await.status,
        StatusCode::OK
    );
    let support_create = app
        .post("/api/invitations", Some(&support_cookie), json!({ "email": format!("{}@isp.test", unique("y")), "display_name": "y", "role": "viewer" }))
        .await;
    assert_eq!(support_create.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.get("/api/audit", &support_cookie).await.status,
        StatusCode::FORBIDDEN
    );

    // Denied attempts are in ISP A's audit log; ISP B's events are not.
    let audit = app.get("/api/audit", &owner_a_cookie).await;
    let rows = audit.body.as_array().unwrap();
    assert!(rows
        .iter()
        .any(|r| r["action"] == "invitations.issue" && r["outcome"] == "denied"));
    assert!(rows.iter().all(|r| r["target_id"] != tenant_b.to_string()));

    // Suspending a member ends their sessions immediately.
    let support_id = app.get("/api/auth/me", &support_cookie).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_string();
    let suspend = app
        .call(
            Method::PATCH,
            &format!("/api/users/{support_id}"),
            Some(&owner_a_cookie),
            Some(json!({ "status": "suspended" })),
        )
        .await;
    assert_eq!(suspend.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/auth/me", &support_cookie).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Database level: no scope sees nothing; a tenant scope sees only itself.
    let mut tx = app.app_pool.begin().await.unwrap();
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.tenants")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(visible, 0);
    tx.rollback().await.unwrap();
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant_a),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let seen_b: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.memberships WHERE tenant_id = $1")
            .bind(tenant_b)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(seen_b, 0);
    let forged = sqlx::query("INSERT INTO isp.audit_log (tenant_id, action, outcome) VALUES ($1, 'test.forged', 'success')")
        .bind(tenant_b)
        .execute(&mut *tx)
        .await;
    assert!(forged.is_err(), "writing another ISP's audit row must fail");
    tx.rollback().await.unwrap();
}

struct CountingConsumer {
    tenant: Uuid,
    seen: Mutex<HashMap<Uuid, usize>>,
}

impl Consumer for CountingConsumer {
    fn name(&self) -> &'static str {
        "test.counting"
    }

    fn handle<'a>(
        &'a self,
        _conn: &'a mut PgConnection,
        event: &'a OutboxEvent,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if event.tenant_id == Some(self.tenant) {
                *self.seen.lock().unwrap().entry(event.id).or_default() += 1;
            }
            Ok(())
        })
    }
}

async fn pending_for(app: &common::TestApp, tenant: Uuid) -> Vec<Uuid> {
    let mut tx = begin_scoped(&app.app_pool, &Scope::system_worker())
        .await
        .unwrap();
    let ids = sqlx::query_scalar("SELECT id FROM isp.outbox_events WHERE tenant_id = $1 AND published_at IS NULL ORDER BY created_at")
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    ids
}

#[tokio::test]
async fn journal_integrity_reversals_and_outbox_recovery() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let (_tenant_b, owner_b) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let cookie_b = app.owner_session(&owner_b).await;

    let account = |code: &str, kind: &str| json!({ "code": code, "name": code, "kind": kind });
    let cash = app
        .post("/api/accounts", Some(&cookie), account("1000", "asset"))
        .await;
    let income = app
        .post("/api/accounts", Some(&cookie), account("4000", "income"))
        .await;
    let other_isp = app
        .post("/api/accounts", Some(&cookie_b), account("1000", "asset"))
        .await;
    assert_eq!(cash.status, StatusCode::CREATED);
    let cash = cash.body["id"].as_str().unwrap().to_string();
    let income = income.body["id"].as_str().unwrap().to_string();
    let other_isp = other_isp.body["id"].as_str().unwrap().to_string();

    let entry = |key: &str, debit_account: &str, amount: i64| {
        json!({ "idempotency_key": key, "memo": "M-Pesa SKJ4H2X9QP", "lines": [
            { "account_id": debit_account, "debit_minor": amount },
            { "account_id": income, "credit_minor": amount }
        ]})
    };

    // Post once; the same idempotency key returns the same entry, unchanged.
    let first = app
        .post(
            "/api/journal/entries",
            Some(&cookie),
            entry("mpesa:SKJ4H2X9QP", &cash, 150_000),
        )
        .await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    let entry_id = first.body["entry_id"].as_str().unwrap().to_string();
    let duplicate = app
        .post(
            "/api/journal/entries",
            Some(&cookie),
            entry("mpesa:SKJ4H2X9QP", &cash, 150_000),
        )
        .await;
    assert_eq!(duplicate.status, StatusCode::OK);
    assert_eq!(duplicate.body["entry_id"], entry_id);
    assert_eq!(duplicate.body["created"], false);
    let conflict = app
        .post(
            "/api/journal/entries",
            Some(&cookie),
            entry("mpesa:SKJ4H2X9QP", &cash, 150_001),
        )
        .await;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    let reserved = app
        .post(
            "/api/journal/entries",
            Some(&cookie),
            entry("reversal:reserved", &cash, 100),
        )
        .await;
    assert_eq!(reserved.status, StatusCode::BAD_REQUEST);
    let overflow = json!({"idempotency_key":"overflow", "lines":[
        {"account_id":cash,"debit_minor":i64::MAX},
        {"account_id":cash,"debit_minor":1},
        {"account_id":income,"credit_minor":i64::MAX},
        {"account_id":income,"credit_minor":1}
    ]});
    assert_eq!(
        app.post("/api/journal/entries", Some(&cookie), overflow)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // A later balanced pair must not change a committed journal entry.
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let late = sqlx::query(
        "INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor) \
         VALUES ($1, $2::uuid, 3, $3::uuid, 100, 0), ($1, $2::uuid, 4, $4::uuid, 0, 100)",
    )
    .bind(tenant)
    .bind(&entry_id)
    .bind(&cash)
    .bind(&income)
    .execute(&mut *tx)
    .await;
    assert!(late.is_err(), "posted entries must reject new lines");
    tx.rollback().await.unwrap();

    // Unbalanced entries are rejected before and at the database.
    let unbalanced = json!({ "idempotency_key": "bad", "lines": [
        { "account_id": cash, "debit_minor": 100 }, { "account_id": income, "credit_minor": 99 } ]});
    assert_eq!(
        app.post("/api/journal/entries", Some(&cookie), unbalanced)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let raw_id = Uuid::new_v4();
    sqlx::query("INSERT INTO isp.journal_entries (tenant_id, id, idempotency_key) VALUES ($1, $2, 'raw-unbalanced')")
        .bind(tenant).bind(raw_id).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor) VALUES ($1, $2, 1, $3::uuid, 500)")
        .bind(tenant).bind(raw_id).bind(&cash).execute(&mut *tx).await.unwrap();
    let commit = tx.commit().await;
    assert!(
        commit.is_err(),
        "the balance trigger must reject a one-sided entry at COMMIT"
    );

    // Another ISP's account cannot be used.
    let foreign = app
        .post(
            "/api/journal/entries",
            Some(&cookie),
            entry("foreign", &other_isp, 100),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::BAD_REQUEST);

    // Posted rows are immutable for the runtime role.
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let update =
        sqlx::query("UPDATE isp.journal_entries SET memo = 'changed' WHERE tenant_id = $1")
            .bind(tenant)
            .execute(&mut *tx)
            .await;
    assert!(update.is_err());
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
    let delete = sqlx::query("DELETE FROM isp.journal_lines WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&mut *tx)
        .await;
    assert!(delete.is_err());
    tx.rollback().await.unwrap();

    // Reversal: once, idempotent, and a reversal cannot be reversed.
    let reversed = app
        .post(
            &format!("/api/journal/entries/{entry_id}/reverse"),
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(reversed.status, StatusCode::CREATED, "{:?}", reversed.body);
    let reversal_id = reversed.body["entry_id"].as_str().unwrap().to_string();
    let lines = reversed.body["entry"]["lines"].as_array().unwrap();
    assert_eq!(lines[0]["credit_minor"], 150_000);
    let again = app
        .post(
            &format!("/api/journal/entries/{entry_id}/reverse"),
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body["entry_id"], reversal_id);
    // Retrying with a different memo returns the same reversal, not a conflict.
    let retry = app
        .post(
            &format!("/api/journal/entries/{entry_id}/reverse"),
            Some(&cookie),
            json!({ "memo": "a different memo on retry" }),
        )
        .await;
    assert_eq!(retry.status, StatusCode::OK, "{:?}", retry.body);
    assert_eq!(retry.body["entry_id"], reversal_id);
    let nested = app
        .post(
            &format!("/api/journal/entries/{reversal_id}/reverse"),
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(nested.status, StatusCode::BAD_REQUEST);

    // Outbox: one event per posted entry (two), none for the duplicate.
    let pending = pending_for(&app, tenant).await;
    assert_eq!(pending.len(), 2);

    let consumer = CountingConsumer {
        tenant,
        seen: Mutex::new(HashMap::new()),
    };

    // Crash before COMMIT: the delivery is rolled back and nothing is lost.
    {
        let mut tx = begin_scoped(&app.app_pool, &Scope::system_worker())
            .await
            .unwrap();
        // Every test shares this table, so claim past any backlog.
        let claimed = outbox::claim(&mut tx, 100_000).await.unwrap();
        let ours = claimed.iter().find(|e| e.id == pending[0]).unwrap();
        outbox::deliver(&mut tx, &consumer, ours).await.unwrap();
        drop(tx); // simulated crash: rolled back
    }
    assert_eq!(pending_for(&app, tenant).await.len(), 2);

    // A duplicate already recorded for an event is skipped.
    let mut tx = begin_scoped(&app.app_pool, &Scope::system_worker())
        .await
        .unwrap();
    sqlx::query("INSERT INTO isp.processed_events (consumer, event_id, tenant_id) VALUES ('test.counting', $1, $2)")
        .bind(pending[1]).bind(tenant).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    consumer.seen.lock().unwrap().clear();
    for _ in 0..20 {
        outbox::relay_once(&app.app_pool, &consumer, 100)
            .await
            .unwrap();
        if pending_for(&app, tenant).await.is_empty() {
            break;
        }
    }
    assert!(pending_for(&app, tenant).await.is_empty());
    let seen = consumer.seen.lock().unwrap();
    assert_eq!(
        seen.get(&pending[0]),
        Some(&1),
        "first event processed exactly once"
    );
    assert_eq!(
        seen.get(&pending[1]),
        None,
        "pre-recorded duplicate not processed again"
    );
}

#[tokio::test]
async fn secrets_are_encrypted_and_survive_master_key_rotation() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let name = unique("router.main");
    let value = "router-api-password-Z9";

    let put = app
        .call(
            Method::PUT,
            &format!("/api/secrets/{name}"),
            Some(&cookie),
            Some(json!({ "value": value })),
        )
        .await;
    assert_eq!(put.status, StatusCode::NO_CONTENT, "{:?}", put.body);

    // The list never includes values.
    let list = app.get("/api/secrets", &cookie).await;
    let row = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name.as_str())
        .unwrap()
        .clone();
    assert!(row.get("value").is_none() && row.get("ciphertext").is_none());

    let scope = Scope {
        tenant_id: Some(tenant),
        ..Scope::default()
    };
    let mut tx = begin_scoped(&app.app_pool, &scope).await.unwrap();
    let ciphertext: Vec<u8> =
        sqlx::query_scalar("SELECT ciphertext FROM isp.secrets WHERE tenant_id = $1 AND name = $2")
            .bind(tenant)
            .bind(&name)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(!ciphertext
        .windows(value.len())
        .any(|w| w == value.as_bytes()));
    let plain = secrets_store::get(&mut tx, &test_keyring(1), tenant, &name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(plain, value.as_bytes());
    tx.commit().await.unwrap();

    // Rotate to master key 2: data keys are re-wrapped and still decrypt.
    let new_ring = test_keyring(2);
    let rewrapped = secrets_store::rotate_master_key(&app.app_pool, &new_ring)
        .await
        .unwrap();
    assert!(rewrapped >= 1);
    let mut tx = begin_scoped(&app.app_pool, &scope).await.unwrap();
    let plain = secrets_store::get(&mut tx, &new_ring, tenant, &name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(plain, value.as_bytes());
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn concurrent_owner_changes_keep_an_owner() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (tenant, owner_a) = app.create_isp(&platform).await;
    let a = app.owner_session(&owner_a).await;
    let owner_b = format!("{}@isp.test", unique("owner-b"));
    app.invite_member(&a, &owner_b, "owner").await;
    let b = app.owner_session(&owner_b).await;
    let a_id = app.get("/api/auth/me", &a).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b_id = app.get("/api/auth/me", &b).await.body["user_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a_path = format!("/api/users/{a_id}");
    let b_path = format!("/api/users/{b_id}");
    let (ab, ba) = tokio::join!(
        app.call(
            Method::PATCH,
            &b_path,
            Some(&a),
            Some(json!({"role":"viewer"}))
        ),
        app.call(
            Method::PATCH,
            &a_path,
            Some(&b),
            Some(json!({"role":"viewer"}))
        )
    );
    assert!(!(ab.status.is_success() && ba.status.is_success()));
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let owners: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.memberships WHERE tenant_id=$1 AND role_key='owner' AND status='active'")
        .bind(tenant).fetch_one(&mut *tx).await.unwrap();
    assert!(owners >= 1);
    let result =
        sqlx::query("UPDATE isp.users SET password_hash = '$argon2id$invalid' WHERE id = $1::uuid")
            .bind(&a_id)
            .execute(&mut *tx)
            .await;
    assert!(
        result.is_err(),
        "runtime must not change global credential hashes"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn concurrent_reuse_of_one_totp_code_succeeds_once() {
    let Some(app) = setup().await else { return };
    let email = app.create_platform_admin().await;
    let (_, secret) = app.login_with_mfa(&email, None).await;
    let enrolled_at = isp_api::auth::unix_now();

    // Two fresh sign-ins race to use the same new code.
    let first = app.login(&email, PASSWORD).await.cookie().unwrap();
    let second = app.login(&email, PASSWORD).await.cookie().unwrap();
    let code = totp::code_for(&secret, (enrolled_at + 30).max(isp_api::auth::unix_now())).unwrap();
    let (a, b) = tokio::join!(
        app.post(
            "/api/auth/mfa/verify",
            Some(&first),
            json!({ "code": code })
        ),
        app.post(
            "/api/auth/mfa/verify",
            Some(&second),
            json!({ "code": code })
        )
    );
    let successes = [a.status, b.status]
        .iter()
        .filter(|s| s.is_success())
        .count();
    assert_eq!(
        successes, 1,
        "a TOTP code must be accepted once: {:?} / {:?}",
        a.body, b.body
    );
}

#[tokio::test]
async fn tenant_list_pages_searches_and_filters() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (first, _) = app.create_isp(&platform).await;
    let (second, _) = app.create_isp(&platform).await;
    let (third, _) = app.create_isp(&platform).await;
    let ours = [first.to_string(), second.to_string(), third.to_string()];

    // Other tests create organisations at the same time, so walk the whole
    // list two rows at a time instead of assuming ours are the newest.
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut slug_of_second = String::new();
    loop {
        let path = match &cursor {
            Some(c) => format!("/api/platform/tenants?limit=2&cursor={c}"),
            None => "/api/platform/tenants?limit=2".to_string(),
        };
        let page = app.get(&path, &platform).await;
        assert_eq!(page.status, StatusCode::OK, "{:?}", page.body);
        let items = page.body["items"].as_array().unwrap();
        assert!(items.len() <= 2);
        for row in items {
            let id = row["id"].as_str().unwrap().to_string();
            if id == second.to_string() {
                slug_of_second = row["slug"].as_str().unwrap().to_string();
            }
            seen.push((row["created_at"].as_str().unwrap().to_string(), id));
        }
        assert!(page.body["total"].as_i64().unwrap() >= 3);
        match page.body["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    // Never a repeat, always newest first, and all of ours appear.
    let mut ids: Vec<&String> = seen.iter().map(|r| &r.1).collect();
    let count = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), count, "a row appeared on two pages");
    // Compare as instants: the text form trims trailing zeros, so text order can differ.
    let instant = |text: &str| {
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap()
    };
    assert!(
        seen.windows(2)
            .all(|w| instant(&w[0].0) >= instant(&w[1].0)),
        "not newest first"
    );
    for id in &ours {
        assert!(
            seen.iter().any(|r| &r.1 == id),
            "{id} missing from the pages"
        );
    }

    // Search finds by slug (and treats wildcards as plain characters).
    assert!(!slug_of_second.is_empty());
    let found = app
        .get(
            &format!("/api/platform/tenants?q={slug_of_second}"),
            &platform,
        )
        .await;
    assert_eq!(found.body["total"], 1, "{:?}", found.body);
    let wildcard = app.get("/api/platform/tenants?q=%25", &platform).await;
    assert_eq!(wildcard.body["total"], 0, "{:?}", wildcard.body);

    // Bad input is refused, not guessed.
    for bad in [
        "/api/platform/tenants?status=nope",
        "/api/platform/tenants?cursor=garbage",
    ] {
        assert_eq!(
            app.get(bad, &platform).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    let clamped = app
        .get("/api/platform/tenants?limit=100000", &platform)
        .await;
    assert!(clamped.body["items"].as_array().unwrap().len() <= 100);
}
