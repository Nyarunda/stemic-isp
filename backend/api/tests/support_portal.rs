//! Public customer support (T3a): number verification, private tickets, the
//! separate SMS budget, direct-SQL confinement of the public role, master-key
//! rotation and retention. The SMS sender is a script that stores the message,
//! so a test reads the code the way a phone would. No provider is contacted.
#![allow(clippy::unwrap_used)]
#![cfg(unix)]

mod common;

use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use common::{test_keyring, unique, Reply, TestApp, PASSWORD};
use hmac::{Hmac, Mac};
use isp_api::db::{self, Scope};
use isp_api::secrets_store;
use isp_api::sms::SmsConfig;
use isp_api::state::AppState;
use isp_secrets::Keyring;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

struct Sender {
    dir: PathBuf,
}

impl Sender {
    fn new(public_limit: u32) -> (Self, SmsConfig) {
        let dir = std::env::temp_dir().join(format!("stemic-support-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("send.sh");
        let outbox = dir.join("outbox.txt");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ncat > '{}'\n", outbox.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = SmsConfig {
            enabled: true,
            command: script.display().to_string(),
            sender_id: None,
            timeout: Duration::from_secs(10),
            daily_limit: 1000,
            public_daily_limit: public_limit,
        };
        (Self { dir }, config)
    }

    fn take_code(&self) -> String {
        let outbox = self.dir.join("outbox.txt");
        let text = std::fs::read_to_string(&outbox).unwrap();
        std::fs::remove_file(&outbox).unwrap();
        text.split_whitespace()
            .map(|word| word.trim_end_matches('.'))
            .find(|word| word.len() == 6 && word.bytes().all(|b| b.is_ascii_digit()))
            .unwrap()
            .to_string()
    }

    fn sent(&self) -> bool {
        self.dir.join("outbox.txt").exists()
    }

    fn clear(&self) {
        let _ = std::fs::remove_file(self.dir.join("outbox.txt"));
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn phone() -> String {
    format!("07{:08}", Uuid::new_v4().as_u128() % 100_000_000)
}

fn e164(local: &str) -> String {
    format!("+254{}", &local[1..])
}

struct Isp {
    tenant: Uuid,
    slug: String,
    owner: String,
    support: String,
    viewer: String,
}

struct Env {
    app: TestApp,
    sender: Sender,
}

async fn start(public_limit: u32) -> Option<Env> {
    let (sender, config) = Sender::new(public_limit);
    let app = common::setup_with_sms(config).await?;
    Some(Env { app, sender })
}

impl Env {
    /// A new ISP with the public portal switched on and `budget` texts a day.
    async fn isp(&self, budget: i32) -> Isp {
        let app = &self.app;
        let platform = app.platform_session().await;
        let (tenant, email) = app.create_isp(&platform).await;
        let owner = app.owner_session(&email).await;
        let mut cookies = Vec::new();
        for role in ["support", "viewer"] {
            let email = format!("{}@isp.test", unique(role));
            app.invite_member(&owner, &email, role).await;
            cookies.push(app.login(&email, PASSWORD).await.cookie().unwrap());
        }
        let mut tx = db::begin_scoped(
            &app.app_pool,
            &Scope {
                tenant_id: Some(tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let slug: String = sqlx::query_scalar("SELECT slug FROM isp.tenants WHERE id = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let isp = Isp {
            tenant,
            slug,
            owner,
            support: cookies.remove(0),
            viewer: cookies.remove(0),
        };
        self.settings(&isp, true, budget).await;
        isp
    }

    async fn settings(&self, isp: &Isp, enabled: bool, budget: i32) -> Reply {
        self.app
            .call(
                Method::PUT,
                "/api/tickets/portal-settings",
                Some(&isp.owner),
                Some(json!({"public_enabled": enabled, "sms_daily_budget": budget})),
            )
            .await
    }

    async fn public(&self, isp: &Isp, method: Method, tail: &str, body: Option<Value>) -> Reply {
        self.app
            .call(
                method,
                &format!("/api/public/support/{}{tail}", isp.slug),
                None,
                body,
            )
            .await
    }

    async fn post(&self, isp: &Isp, tail: &str, body: Value) -> Reply {
        self.public(isp, Method::POST, tail, Some(body)).await
    }

    async fn request_code(&self, isp: &Isp, number: &str) -> Reply {
        self.post(isp, "/verify", json!({"phone": number})).await
    }

    /// A verified grant for `number`.
    async fn verify(&self, isp: &Isp, number: &str) -> String {
        let requested = self.request_code(isp, number).await;
        assert_eq!(
            requested.status,
            StatusCode::ACCEPTED,
            "{:?}",
            requested.body
        );
        let code = self.sender.take_code();
        let confirmed = self
            .post(
                isp,
                "/verify/confirm",
                json!({"challenge_id": requested.body["challenge_id"], "code": code}),
            )
            .await;
        assert_eq!(confirmed.status, StatusCode::OK, "{:?}", confirmed.body);
        confirmed.body["grant"].as_str().unwrap().to_string()
    }

    async fn category(&self, isp: &Isp) -> Uuid {
        let page = self.public(isp, Method::GET, "", None).await;
        assert_eq!(page.status, StatusCode::OK, "{:?}", page.body);
        page.body["categories"][0]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    async fn open(&self, isp: &Isp, grant: &str, subject: &str, key: &str) -> Reply {
        let category = self.category(isp).await;
        self.post(
            isp,
            "/tickets",
            json!({"grant": grant, "category_id": category, "subject": subject,
                   "message": "My internet is down since morning.", "idempotency_key": key}),
        )
        .await
    }

    async fn view(&self, isp: &Isp, number: i64, token: &str) -> Reply {
        self.post(
            isp,
            "/tickets/view",
            json!({"number": number, "access_token": token}),
        )
        .await
    }

    async fn reply(&self, isp: &Isp, number: i64, token: &str, text: &str) -> Reply {
        self.post(
            isp,
            "/tickets/reply",
            json!({"number": number, "access_token": token, "message": text,
                   "idempotency_key": unique("reply")}),
        )
        .await
    }

    async fn staff_ticket_id(&self, isp: &Isp, number: i64) -> String {
        let list = self
            .app
            .get("/api/tickets?source=portal&limit=100", &isp.support)
            .await;
        list.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["number"] == number)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn staff_status(&self, isp: &Isp, id: &str, status: &str) {
        let detail = self
            .app
            .get(&format!("/api/tickets/{id}"), &isp.support)
            .await;
        let revision = detail.body["ticket"]["revision"].as_i64().unwrap();
        let moved = self
            .app
            .call(
                Method::PATCH,
                &format!("/api/tickets/{id}"),
                Some(&isp.support),
                Some(json!({"revision": revision, "status": status})),
            )
            .await;
        assert_eq!(moved.status, StatusCode::OK, "{:?}", moved.body);
    }

    async fn staff_detail(&self, isp: &Isp, id: &str) -> Value {
        self.app
            .get(&format!("/api/tickets/{id}"), &isp.support)
            .await
            .body
    }
}

async fn scoped(
    app: &TestApp,
    tenant: Option<Uuid>,
    user: Option<Uuid>,
    portal: bool,
    worker: bool,
) -> Transaction<'static, Postgres> {
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: user,
            tenant_id: tenant,
            platform_staff: false,
            system_worker: worker,
        },
    )
    .await
    .unwrap();
    if portal {
        sqlx::query("SELECT set_config('app.ticket_portal', 'on', true)")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx
}

async fn count(
    app: &TestApp,
    tenant: Option<Uuid>,
    user: Option<Uuid>,
    portal: bool,
    sql: &str,
) -> i64 {
    let mut tx = scoped(app, tenant, user, portal, false).await;
    let n = sqlx::query_scalar(sql).fetch_one(&mut *tx).await.unwrap();
    tx.rollback().await.unwrap();
    n
}

/// True when the statement is refused outright or changes nothing.
async fn blocked(
    app: &TestApp,
    tenant: Option<Uuid>,
    user: Option<Uuid>,
    portal: bool,
    worker: bool,
    sql: &str,
) -> bool {
    let mut tx = scoped(app, tenant, user, portal, worker).await;
    match sqlx::query(sql).execute(&mut *tx).await {
        Err(_) => true,
        Ok(done) => done.rows_affected() == 0,
    }
}

async fn user_id(app: &TestApp, cookie: &str) -> Uuid {
    app.get("/api/auth/me", cookie).await.body["user_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

type HmacSha = Hmac<Sha256>;

/// The platform allowance is one shared row per day, so these tests run one
/// at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Starts today's platform count over, so a limit test is not affected by
/// earlier runs against the same database.
async fn reset_platform_spend(app: &TestApp) {
    let mut tx = scoped(app, None, None, true, false).await;
    sqlx::query("UPDATE isp.public_sms_spend SET sent = 0 WHERE scope = 'platform'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// The same keyed hash the server uses for codes, so a test can craft rows.
fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <HmacSha as Mac>::new_from_slice(key).unwrap();
    for part in parts {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

// ---------------------------------------------------------------------------

#[tokio::test]
async fn customer_flow_from_code_to_closed_ticket() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let isp = env.isp(50).await;
    let app = &env.app;
    let number = phone();

    // A customer record with this number: the ticket links to it, silently.
    let customer = app
        .post(
            "/api/customers",
            Some(&isp.owner),
            json!({"name": "Linked customer", "phone": number}),
        )
        .await;
    assert_eq!(customer.status, StatusCode::CREATED, "{:?}", customer.body);

    let page = env.public(&isp, Method::GET, "", None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.body["verification_available"], true);
    assert_eq!(page.body["categories"].as_array().unwrap().len(), 6);
    assert!(page.headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("default-src 'none'"));

    // Verification leaks nothing about whether the number is a customer.
    let known = env.request_code(&isp, &number).await;
    assert_eq!(known.status, StatusCode::ACCEPTED);
    let known_keys: Vec<_> = known.body.as_object().unwrap().keys().cloned().collect();
    let code = env.sender.take_code();
    let stranger = env.request_code(&isp, &phone()).await;
    assert_eq!(stranger.status, StatusCode::ACCEPTED);
    let stranger_keys: Vec<_> = stranger.body.as_object().unwrap().keys().cloned().collect();
    assert_eq!(known_keys, stranger_keys);
    env.sender.clear();
    let confirmed = env
        .post(
            &isp,
            "/verify/confirm",
            json!({"challenge_id": known.body["challenge_id"], "code": code}),
        )
        .await;
    assert_eq!(confirmed.status, StatusCode::OK, "{:?}", confirmed.body);
    let grant = confirmed.body["grant"].as_str().unwrap().to_string();

    let created = env
        .open(&isp, &grant, "No internet", "key-first-0001")
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let ticket_number = created.body["number"].as_i64().unwrap();
    let token = created.body["access_token"].as_str().unwrap().to_string();

    // The same request again makes nothing new and never repeats the token.
    let again = env
        .open(&isp, &grant, "No internet", "key-first-0001")
        .await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(again.body["already_created"], true);
    assert_eq!(again.body["number"], ticket_number);
    assert!(again.body.get("access_token").is_none());

    // Staff see a portal ticket linked to the customer, with the hint only.
    let id = env.staff_ticket_id(&isp, ticket_number).await;
    let detail = env.staff_detail(&isp, &id).await;
    assert_eq!(detail["ticket"]["source"], "portal");
    assert_eq!(detail["ticket"]["customer_id"], customer.body["id"]);
    assert_eq!(
        detail["ticket"]["requester_phone_hint"],
        number[number.len() - 4..]
    );
    assert_eq!(detail["messages"][0]["author_kind"], "customer");

    // Only staff who manage tickets can read the callback number, and it is audited.
    let denied = app
        .get(&format!("/api/tickets/{id}/callback"), &isp.viewer)
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let callback = app
        .get(&format!("/api/tickets/{id}/callback"), &isp.support)
        .await;
    assert_eq!(callback.status, StatusCode::OK, "{:?}", callback.body);
    assert_eq!(callback.body["phone"], e164(&number));

    // Staff reply publicly and add an internal note; the customer sees only the reply.
    for (visibility, body) in [
        ("public", "We are checking."),
        ("internal", "secret staff note"),
    ] {
        let sent = app
            .post(
                &format!("/api/tickets/{id}/messages"),
                Some(&isp.support),
                json!({"visibility": visibility, "body": body}),
            )
            .await;
        assert_eq!(sent.status, StatusCode::CREATED, "{:?}", sent.body);
    }
    let seen = env.view(&isp, ticket_number, &token).await;
    assert_eq!(seen.status, StatusCode::OK, "{:?}", seen.body);
    assert_eq!(seen.body["ticket"]["can_reply"], true);
    let text = seen.body.to_string();
    assert!(text.contains("We are checking."));
    assert!(!text.contains("secret staff note"));
    assert_eq!(seen.body["messages"][1]["from"], "support");

    // A wrong number or token looks like nothing at all.
    assert_eq!(
        env.view(&isp, ticket_number + 1, &token).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.view(&isp, ticket_number, &token[1..]).await.status,
        StatusCode::NOT_FOUND
    );

    // Resolved: a customer reply reopens it.
    env.staff_status(&isp, &id, "resolved").await;
    let reopened = env
        .reply(&isp, ticket_number, &token, "Still not working.")
        .await;
    assert_eq!(reopened.status, StatusCode::CREATED, "{:?}", reopened.body);
    let detail = env.staff_detail(&isp, &id).await;
    assert_eq!(detail["ticket"]["status"], "open");
    assert_eq!(detail["ticket"]["reopened_count"], 1);

    // Waiting for the customer: a reply moves it back to in progress.
    env.staff_status(&isp, &id, "pending_customer").await;
    let answered = env
        .reply(&isp, ticket_number, &token, "Here is the info.")
        .await;
    assert_eq!(answered.status, StatusCode::CREATED);
    assert_eq!(
        env.staff_detail(&isp, &id).await["ticket"]["status"],
        "in_progress"
    );

    // Replaying a reply key adds nothing.
    let key = unique("same-key");
    let body = json!({"number": ticket_number, "access_token": token, "message": "Once only",
                      "idempotency_key": key});
    assert_eq!(
        env.post(&isp, "/tickets/reply", body.clone()).await.status,
        StatusCode::CREATED
    );
    let repeat = env.post(&isp, "/tickets/reply", body).await;
    assert_eq!(repeat.status, StatusCode::OK);
    assert_eq!(repeat.body["already_sent"], true);
    let messages = env.staff_detail(&isp, &id).await["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["body"] == "Once only")
        .count();
    assert_eq!(messages, 1);

    // My tickets needs a verified number and shows only that number's tickets.
    let other = env.verify(&isp, &phone()).await;
    let mine = env
        .post(&isp, "/tickets/mine", json!({"grant": grant}))
        .await;
    assert_eq!(mine.status, StatusCode::OK, "{:?}", mine.body);
    assert_eq!(mine.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(mine.body["items"][0]["number"], ticket_number);
    let none = env
        .post(&isp, "/tickets/mine", json!({"grant": other}))
        .await;
    assert_eq!(none.body["items"].as_array().unwrap().len(), 0);
    let nobody = env.post(&isp, "/tickets/mine", json!({"grant": "x"})).await;
    assert_eq!(nobody.status, StatusCode::FORBIDDEN);
    assert_eq!(nobody.error(), "verification_required");

    // Recovery needs the verified number; the old token stops working.
    let stolen = env
        .post(
            &isp,
            "/tickets/recover",
            json!({"grant": other, "number": ticket_number}),
        )
        .await;
    assert_eq!(stolen.status, StatusCode::NOT_FOUND);
    let recovered = env
        .post(
            &isp,
            "/tickets/recover",
            json!({"grant": grant, "number": ticket_number}),
        )
        .await;
    assert_eq!(recovered.status, StatusCode::OK, "{:?}", recovered.body);
    let fresh = recovered.body["access_token"].as_str().unwrap().to_string();
    assert_ne!(fresh, token);
    assert_eq!(
        env.view(&isp, ticket_number, &token).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.view(&isp, ticket_number, &fresh).await.status,
        StatusCode::OK
    );

    // Closed tickets cannot be reopened by the customer, but can still be read.
    env.staff_status(&isp, &id, "resolved").await;
    env.staff_status(&isp, &id, "closed").await;
    let refused = env
        .reply(&isp, ticket_number, &fresh, "One more thing")
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    let closed = env.view(&isp, ticket_number, &fresh).await;
    assert_eq!(closed.body["ticket"]["can_reply"], false);
    assert_eq!(
        env.staff_detail(&isp, &id).await["ticket"]["status"],
        "closed"
    );

    // Lost-token recovery works for a closed ticket only inside 30 days.
    let again = env
        .post(
            &isp,
            "/tickets/recover",
            json!({"grant": grant, "number": ticket_number}),
        )
        .await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    let owner_id = user_id(app, &isp.owner).await;
    let mut tx = scoped(app, Some(isp.tenant), Some(owner_id), false, false).await;
    sqlx::query("UPDATE isp.tickets SET closed_at = now() - interval '31 days' WHERE tenant_id = $1 AND id = $2")
        .bind(isp.tenant)
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let late = env
        .post(
            &isp,
            "/tickets/recover",
            json!({"grant": grant, "number": ticket_number}),
        )
        .await;
    assert_eq!(late.status, StatusCode::NOT_FOUND);
    let listed = env
        .post(&isp, "/tickets/mine", json!({"grant": grant}))
        .await;
    assert_eq!(listed.body["items"].as_array().unwrap().len(), 0);

    // Nothing sensitive ended up in the audit trail.
    let audit = app.get("/api/audit?limit=200", &isp.owner).await;
    assert_eq!(audit.status, StatusCode::OK, "{:?}", audit.body);
    let trail = audit.body.to_string();
    assert!(trail.contains("support.ticket.created"));
    for secret in [
        number.as_str(),
        &number[1..],
        token.as_str(),
        fresh.as_str(),
        grant.as_str(),
    ] {
        assert!(!trail.contains(secret), "audit leaked a secret");
    }
}

#[tokio::test]
async fn code_rules_attempts_expiry_single_use_and_throttle() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let isp = env.isp(50).await;
    let number = phone();

    // One request a minute for a number.
    let first = env.request_code(&isp, &number).await;
    assert_eq!(first.status, StatusCode::ACCEPTED, "{:?}", first.body);
    let first_code = env.sender.take_code();
    env.sender.clear();
    let second = env.request_code(&isp, &number).await;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(!env.sender.sent(), "a refused request must not send a text");

    // Five wrong tries lock the code, even the right one afterwards.
    let wrong = if first_code == "000000" {
        "000001"
    } else {
        "000000"
    };
    for _ in 0..5 {
        let reply = env
            .post(
                &isp,
                "/verify/confirm",
                json!({"challenge_id": first.body["challenge_id"], "code": wrong}),
            )
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    let locked = env
        .post(
            &isp,
            "/verify/confirm",
            json!({"challenge_id": first.body["challenge_id"], "code": first_code}),
        )
        .await;
    assert_eq!(
        locked.status,
        StatusCode::BAD_REQUEST,
        "five wrong tries lock the code"
    );

    // Malformed input is refused without touching the database.
    for bad in ["12345", "1234567", "abcdef", "12 456"] {
        let reply = env
            .post(
                &isp,
                "/verify/confirm",
                json!({"challenge_id": first.body["challenge_id"], "code": bad}),
            )
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }

    // A code works once, and an unknown challenge is just invalid.
    let other = phone();
    let asked = env.request_code(&isp, &other).await;
    let code = env.sender.take_code();
    let body = json!({"challenge_id": asked.body["challenge_id"], "code": code});
    assert_eq!(
        env.post(&isp, "/verify/confirm", body.clone()).await.status,
        StatusCode::OK
    );
    assert_eq!(
        env.post(&isp, "/verify/confirm", body).await.status,
        StatusCode::BAD_REQUEST
    );
    let unknown = env
        .post(
            &isp,
            "/verify/confirm",
            json!({"challenge_id": Uuid::new_v4(), "code": "123456"}),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);

    // Non-Kenyan or malformed numbers are refused before anything is sent.
    env.sender.clear();
    for bad in ["+447911123456", "12345", "0612345678", "not a number"] {
        assert_eq!(
            env.request_code(&isp, bad).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    assert!(!env.sender.sent());

    // Expiry: a correct code on an expired challenge is refused; the same row
    // alive is accepted. Rows are crafted with the server's own hash.
    let keyring = test_keyring(1);
    let mut tx = scoped(&env.app, Some(isp.tenant), None, true, false).await;
    let (version, dek) = secrets_store::active_data_key(&mut tx, &keyring, isp.tenant)
        .await
        .unwrap();
    let index = mac(dek.as_bytes(), &[b"stemic/public-support/index/v1"]);
    let phone_hmac = mac(&index, &[b"phone", isp.tenant.as_bytes(), b"+254799000001"]);
    for (alive, expect) in [(false, StatusCode::BAD_REQUEST), (true, StatusCode::OK)] {
        let challenge = Uuid::new_v4();
        let hash = mac(&index, &[b"otp", challenge.as_bytes(), b"654321"]);
        let expires = if alive {
            "now() + interval '5 minutes'"
        } else {
            "now() - interval '1 second'"
        };
        sqlx::query(&format!(
            "INSERT INTO isp.public_otp_challenges (tenant_id, id, phone_hmac, code_hash, phone_cipher, dek_version, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, {expires})"
        ))
        .bind(isp.tenant)
        .bind(challenge)
        .bind(&phone_hmac[..])
        .bind(&hash[..])
        .bind(vec![1_u8, 2, 3])
        .bind(version)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let reply = env
            .post(
                &isp,
                "/verify/confirm",
                json!({"challenge_id": challenge, "code": "654321"}),
            )
            .await;
        assert_eq!(reply.status, expect, "alive={alive}: {:?}", reply.body);
        tx = scoped(&env.app, Some(isp.tenant), None, true, false).await;
    }

    // An expired grant is refused with a clear, specific error.
    let mut token = [0_u8; 32];
    token[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    token[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    sqlx::query(
        "INSERT INTO isp.public_grants (tenant_id, token_hash, phone_hmac, phone_cipher, dek_version, expires_at) \
         VALUES ($1, $2, $3, $4, $5, now() - interval '1 second')",
    )
    .bind(isp.tenant)
    .bind(Sha256::digest(token).to_vec())
    .bind(&phone_hmac[..])
    .bind(vec![1_u8])
    .bind(version)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let expired = env
        .post(
            &isp,
            "/tickets/mine",
            json!({"grant": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token)}),
        )
        .await;
    assert_eq!(expired.status, StatusCode::FORBIDDEN);
    assert_eq!(expired.error(), "verification_required");
}

#[tokio::test]
async fn switches_and_separate_sms_budgets() {
    let _serial = SERIAL.lock().await;
    // Platform allowance 3, ISP A allows 2, ISP B allows 5.
    let Some(env) = start(3).await else { return };
    reset_platform_spend(&env.app).await;
    let a = env.isp(2).await;
    let b = env.isp(5).await;
    assert_eq!(
        env.request_code(&a, &phone()).await.status,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        env.request_code(&a, &phone()).await.status,
        StatusCode::ACCEPTED
    );
    // ISP A is out; B is not.
    env.sender.clear();
    let spent = env.request_code(&a, &phone()).await;
    assert_eq!(spent.status, StatusCode::CONFLICT, "{:?}", spent.body);
    assert!(!env.sender.sent(), "no text once the ISP allowance is used");
    assert_eq!(
        env.request_code(&b, &phone()).await.status,
        StatusCode::ACCEPTED
    );
    // The platform allowance (3) is now used up for everybody.
    env.sender.clear();
    let platform = env.request_code(&b, &phone()).await;
    assert_eq!(platform.status, StatusCode::CONFLICT, "{:?}", platform.body);
    assert!(!env.sender.sent());

    // The shared staff and customer SMS limit was never touched, and its own
    // counter does not move the public one.
    let page = env.public(&a, Method::GET, "", None).await;
    assert_eq!(page.body["verification_available"], true);

    // Switched off means the page itself is gone, including every action.
    let off = env.isp(5).await;
    assert_eq!(env.settings(&off, false, 5).await.status, StatusCode::OK);
    assert_eq!(
        env.public(&off, Method::GET, "", None).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.request_code(&off, &phone()).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.post(&off, "/tickets/mine", json!({"grant": "x"}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.public(
            &Isp {
                slug: "no-such-isp".into(),
                ..clone_isp(&off)
            },
            Method::GET,
            "",
            None
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );

    // Budget zero: opted in but no texts; the page says verification is unavailable.
    let zero = env.isp(0).await;
    env.sender.clear();
    let none = env.request_code(&zero, &phone()).await;
    assert_eq!(none.status, StatusCode::CONFLICT);
    assert!(!env.sender.sent());
    let page = env.public(&zero, Method::GET, "", None).await;
    assert_eq!(page.body["verification_available"], false);
}

fn clone_isp(isp: &Isp) -> Isp {
    Isp {
        tenant: isp.tenant,
        slug: isp.slug.clone(),
        owner: isp.owner.clone(),
        support: isp.support.clone(),
        viewer: isp.viewer.clone(),
    }
}

#[tokio::test]
async fn disabled_platform_sms_sends_nothing() {
    let _serial = SERIAL.lock().await;
    // Platform allowance 0 (the default): opted-in ISPs still cannot send.
    let Some(env) = start(0).await else { return };
    let isp = env.isp(50).await;
    let reply = env.request_code(&isp, &phone()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{:?}", reply.body);
    assert!(!env.sender.sent());
    assert_eq!(
        env.public(&isp, Method::GET, "", None).await.body["verification_available"],
        false
    );
}

#[tokio::test]
async fn open_ticket_cap_and_message_cap() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let isp = env.isp(50).await;
    let number = phone();
    let grant = env.verify(&isp, &number).await;
    let mut first = None;
    for i in 0..5 {
        let reply = env
            .open(
                &isp,
                &grant,
                &format!("Issue {i}"),
                &format!("cap-key-{i:04}"),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
        first.get_or_insert((
            reply.body["number"].as_i64().unwrap(),
            reply.body["access_token"].as_str().unwrap().to_string(),
        ));
    }
    let sixth = env.open(&isp, &grant, "Issue 6", "cap-key-0006").await;
    assert_eq!(sixth.status, StatusCode::CONFLICT, "{:?}", sixth.body);

    // Resolving one frees a place.
    let (n, token) = first.unwrap();
    let id = env.staff_ticket_id(&isp, n).await;
    env.staff_status(&isp, &id, "resolved").await;
    let seventh = env.open(&isp, &grant, "Issue 7", "cap-key-0007").await;
    assert_eq!(seventh.status, StatusCode::CREATED, "{:?}", seventh.body);

    // Bound the customer's text and the ticket's message count.
    let long = env
        .post(
            &isp,
            "/tickets/reply",
            json!({"number": n, "access_token": token, "message": "x".repeat(4001), "idempotency_key": unique("long")}),
        )
        .await;
    assert_eq!(long.status, StatusCode::BAD_REQUEST);
    let blank = env.reply(&isp, n, &token, " \n\t ").await;
    assert_eq!(blank.status, StatusCode::BAD_REQUEST);
    let ticket_id: Uuid = id.parse().unwrap();
    let mut tx = scoped(&env.app, Some(isp.tenant), None, true, false).await;
    // The ticket has two messages (the first, then none more) after opening.
    let have: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.ticket_messages WHERE tenant_id = $1 AND ticket_id = $2",
    )
    .bind(isp.tenant)
    .bind(ticket_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) \
         SELECT $1, $2, 'customer', 'public', 'filler ' || g FROM generate_series(1, $3) g",
    )
    .bind(isp.tenant)
    .bind(ticket_id)
    .bind(498 - have)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // 498 messages now; the 499th and 500th fit, the 501st does not.
    assert_eq!(
        env.reply(&isp, n, &token, "number 499").await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        env.reply(&isp, n, &token, "number 500").await.status,
        StatusCode::CREATED
    );
    let over = env.reply(&isp, n, &token, "number 501").await;
    assert_eq!(over.status, StatusCode::BAD_REQUEST, "{:?}", over.body);
}

#[tokio::test]
async fn direct_sql_is_denied_to_everyone_but_the_portal() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let a = env.isp(50).await;
    let b = env.isp(50).await;
    let app = &env.app;
    let grant_a = env.verify(&a, &phone()).await;
    let grant_b = env.verify(&b, &phone()).await;
    let made_a = env.open(&a, &grant_a, "A ticket", "denial-a-0001").await;
    let made_b = env.open(&b, &grant_b, "B ticket", "denial-b-0001").await;
    let number_a = made_a.body["number"].as_i64().unwrap();
    let id_a: Uuid = env.staff_ticket_id(&a, number_a).await.parse().unwrap();
    let id_b: Uuid = env
        .staff_ticket_id(&b, made_b.body["number"].as_i64().unwrap())
        .await
        .parse()
        .unwrap();
    // A staff-made ticket and an internal note exist in ISP A.
    let owner = user_id(app, &a.owner).await;
    let support = user_id(app, &a.support).await;
    let customer = app
        .post(
            "/api/customers",
            Some(&a.owner),
            json!({"name": "Staff customer", "phone": phone()}),
        )
        .await;
    let category = env.category(&a).await;
    let staff_made = app
        .post(
            "/api/tickets",
            Some(&a.support),
            json!({"subject": "Staff ticket", "category_id": category, "customer_id": customer.body["id"], "message": "hello"}),
        )
        .await;
    assert_eq!(
        staff_made.status,
        StatusCode::CREATED,
        "{:?}",
        staff_made.body
    );
    let note = app
        .post(
            &format!("/api/tickets/{id_a}/messages"),
            Some(&a.support),
            json!({"visibility": "internal", "body": "internal only"}),
        )
        .await;
    assert_eq!(note.status, StatusCode::CREATED);

    let secret_tables = [
        "public_otp_challenges",
        "public_grants",
        "public_ticket_access",
        "public_rate_events",
        "public_idempotency",
        "public_sms_spend",
    ];
    // The data exists, as the portal itself sees it.
    for table in secret_tables {
        let seen = count(
            app,
            Some(a.tenant),
            None,
            true,
            &format!("SELECT count(*) FROM isp.{table}"),
        )
        .await;
        assert!(seen > 0, "{table} should hold rows for the portal");
    }

    // No scope at all: nothing readable, nothing writable.
    for table in secret_tables
        .iter()
        .chain(["ticket_requesters", "ticket_portal_settings"].iter())
    {
        let seen = count(
            app,
            None,
            None,
            false,
            &format!("SELECT count(*) FROM isp.{table}"),
        )
        .await;
        assert_eq!(seen, 0, "{table} must be invisible without a scope");
    }
    assert!(blocked(app, None, None, false, false,
        "INSERT INTO isp.public_rate_events (tenant_id, kind, key_hash) VALUES (gen_random_uuid(), 'reply', decode(repeat('00', 32), 'hex'))").await);

    // Signed-in staff, even the owner: no codes, grants, token hashes or budgets.
    for table in secret_tables {
        let seen = count(
            app,
            Some(a.tenant),
            Some(owner),
            false,
            &format!("SELECT count(*) FROM isp.{table}"),
        )
        .await;
        assert_eq!(seen, 0, "staff must not read {table}");
    }
    assert!(blocked(app, Some(a.tenant), Some(owner), false, false,
        &format!("INSERT INTO isp.public_grants (tenant_id, token_hash, phone_hmac, phone_cipher, dek_version, expires_at) \
                  SELECT tenant_id, decode(repeat('01', 32), 'hex'), decode(repeat('02', 32), 'hex'), 'x', dek_version, now() + interval '1 hour' \
                  FROM isp.tenant_data_keys WHERE tenant_id = '{}' LIMIT 1", a.tenant)).await);
    assert!(
        blocked(
            app,
            Some(a.tenant),
            Some(owner),
            false,
            false,
            "UPDATE isp.public_sms_spend SET sent = 0"
        )
        .await
    );
    assert!(
        blocked(
            app,
            Some(a.tenant),
            Some(owner),
            false,
            false,
            "UPDATE isp.public_ticket_access SET revoked_at = now()"
        )
        .await
    );
    // Staff who manage tickets read the callback record of their own ISP only;
    // a viewer cannot, and the other ISP's is out of reach.
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            Some(support),
            false,
            "SELECT count(*) FROM isp.ticket_requesters"
        )
        .await,
        1
    );
    let viewer = user_id(app, &a.viewer).await;
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            Some(viewer),
            false,
            "SELECT count(*) FROM isp.ticket_requesters"
        )
        .await,
        0
    );
    // The ISP's own switch is visible to the owner, not to a viewer.
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            Some(owner),
            false,
            "SELECT count(*) FROM isp.ticket_portal_settings"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            Some(viewer),
            false,
            "SELECT count(*) FROM isp.ticket_portal_settings"
        )
        .await,
        0
    );

    // The portal is confined to its own ISP.
    for table in [
        "tickets",
        "ticket_requesters",
        "public_grants",
        "public_otp_challenges",
    ] {
        let other = count(
            app,
            Some(a.tenant),
            None,
            true,
            &format!(
                "SELECT count(*) FROM isp.{table} WHERE tenant_id = '{}'",
                b.tenant
            ),
        )
        .await;
        assert_eq!(other, 0, "portal of A must not see B's {table}");
    }
    assert!(blocked(app, Some(a.tenant), None, true, false,
        &format!("INSERT INTO isp.public_rate_events (tenant_id, kind, key_hash) VALUES ('{}', 'reply', decode(repeat('00', 32), 'hex'))", b.tenant)).await);

    // The portal sees portal tickets and public messages only.
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            None,
            true,
            "SELECT count(*) FROM isp.tickets WHERE source = 'staff'"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            None,
            true,
            "SELECT count(*) FROM isp.tickets WHERE source = 'portal'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            None,
            true,
            "SELECT count(*) FROM isp.ticket_messages WHERE visibility = 'internal'"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            app,
            Some(a.tenant),
            None,
            true,
            "SELECT count(*) FROM isp.ticket_events WHERE kind = 'note_added'"
        )
        .await,
        0
    );

    // The portal can only do what the customer flow does.
    let t = a.tenant;
    for sql in [
        // Staff-authored, internal or foreign-ticket messages.
        format!("INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) VALUES ('{t}', '{id_a}', 'staff', 'public', 'x')"),
        format!("INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) VALUES ('{t}', '{id_a}', 'customer', 'internal', 'x')"),
        format!("INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) VALUES ('{t}', '{id_b}', 'customer', 'public', 'x')"),
        // A staff-sourced or pre-assigned ticket.
        format!("INSERT INTO isp.tickets (tenant_id, number, subject, category_id, source, created_by_user_id) \
                 SELECT '{t}', 9001, 'x', category_id, 'staff', '{owner}' FROM isp.tickets WHERE id = '{id_a}'"),
        format!("INSERT INTO isp.tickets (tenant_id, number, subject, category_id, source, assignee_user_id) \
                 SELECT '{t}', 9002, 'x', category_id, 'portal', '{owner}' FROM isp.tickets WHERE id = '{id_a}'"),
        // Fields only staff may change.
        format!("UPDATE isp.tickets SET priority = 'urgent' WHERE id = '{id_a}'"),
        format!("UPDATE isp.tickets SET assignee_user_id = '{owner}' WHERE id = '{id_a}'"),
        format!("UPDATE isp.tickets SET subject = 'changed' WHERE id = '{id_a}'"),
        format!("UPDATE isp.tickets SET customer_id = NULL, status = 'in_progress' WHERE id = '{id_a}'"),
        // Status moves the customer cannot make.
        format!("UPDATE isp.tickets SET status = 'resolved' WHERE id = '{id_a}'"),
        format!("UPDATE isp.tickets SET status = 'closed', closed_at = now() WHERE id = '{id_a}'"),
        format!("UPDATE isp.tickets SET status = 'pending_customer' WHERE id = '{id_a}'"),
        // Removing evidence.
        format!("DELETE FROM isp.tickets WHERE id = '{id_a}'"),
        format!("DELETE FROM isp.ticket_messages WHERE ticket_id = '{id_a}'"),
        format!("DELETE FROM isp.ticket_events WHERE ticket_id = '{id_a}'"),
        format!("UPDATE isp.ticket_messages SET body = 'edited' WHERE ticket_id = '{id_a}'"),
        format!("UPDATE isp.ticket_requesters SET phone_hmac = decode(repeat('00', 32), 'hex') WHERE ticket_id = '{id_a}'"),
        format!("DELETE FROM isp.ticket_requesters WHERE ticket_id = '{id_a}'"),
        // Cleanup powers need the worker setting too.
        "DELETE FROM isp.public_rate_events".to_string(),
        "DELETE FROM isp.public_sms_spend".to_string(),
        "UPDATE isp.public_otp_challenges SET expires_at = now() + interval '1 year'".to_string(),
        "UPDATE isp.ticket_portal_settings SET public_enabled = true, sms_daily_budget = 100".to_string(),
    ] {
        assert!(blocked(app, Some(t), None, true, false, &sql).await, "must be blocked: {sql}");
    }

    // A closed ticket cannot be touched by the portal, in any way.
    env.staff_status(&a, &id_a.to_string(), "resolved").await;
    env.staff_status(&a, &id_a.to_string(), "closed").await;
    for sql in [
        format!("UPDATE isp.tickets SET status = 'open' WHERE id = '{id_a}'"),
        format!("UPDATE isp.tickets SET status = 'in_progress' WHERE id = '{id_a}'"),
        format!("INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) VALUES ('{t}', '{id_a}', 'customer', 'public', 'late')"),
    ] {
        assert!(blocked(app, Some(t), None, true, false, &sql).await, "closed must stay closed: {sql}");
    }

    // Cleanup removes only what is already past retention, and only with both settings.
    assert!(
        blocked(
            app,
            Some(t),
            None,
            true,
            true,
            "DELETE FROM isp.public_grants WHERE true"
        )
        .await,
        "fresh rows are not removable even by the cleanup worker"
    );
    assert_eq!(
        count(
            app,
            Some(t),
            None,
            true,
            "SELECT count(*) FROM isp.public_grants"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn master_key_rotation_keeps_callback_numbers_and_lookups() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let isp = env.isp(50).await;
    let number = phone();
    let grant = env.verify(&isp, &number).await;
    let made = env
        .open(&isp, &grant, "Before rotation", "rotation-0001")
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let ticket = made.body["number"].as_i64().unwrap();
    let token = made.body["access_token"].as_str().unwrap().to_string();
    let id = env.staff_ticket_id(&isp, ticket).await;

    // Rotate to master key 2, then run as a server that no longer has key 1.
    let rewrapped = secrets_store::rotate_master_key(&env.app.app_pool, &test_keyring(2))
        .await
        .unwrap();
    assert!(rewrapped >= 1);
    let only_two = Keyring::parse(&format!("2:{}", STANDARD.encode([22_u8; 32])), "2").unwrap();
    let mut config = (*env.app.state.config).clone();
    config.keyring = Arc::new(only_two);
    let state = AppState {
        config: Arc::new(config),
        ..env.app.state.clone()
    };
    let rotated = TestApp {
        router: isp_api::app(state.clone()),
        state,
        app_pool: env.app.app_pool.clone(),
        migrator_pool: env.app.migrator_pool.clone(),
    };
    let after = Env {
        app: rotated,
        sender: Sender {
            dir: env.sender.dir.clone(),
        },
    };

    // Access tokens are hashes: unaffected. The sealed callback number opens.
    assert_eq!(
        after.view(&isp, ticket, &token).await.status,
        StatusCode::OK
    );
    let callback = after
        .app
        .get(&format!("/api/tickets/{id}/callback"), &isp.support)
        .await;
    assert_eq!(callback.status, StatusCode::OK, "{:?}", callback.body);
    assert_eq!(callback.body["phone"], e164(&number));
    // The grant from before rotation still opens its sealed number and finds
    // the ticket through the keyed index, which also survived.
    let mine = after
        .post(&isp, "/tickets/mine", json!({"grant": grant}))
        .await;
    assert_eq!(mine.status, StatusCode::OK, "{:?}", mine.body);
    assert_eq!(mine.body["items"][0]["number"], ticket);
    let second = after
        .open(&isp, &grant, "After rotation", "rotation-0002")
        .await;
    assert_eq!(second.status, StatusCode::CREATED, "{:?}", second.body);
    // A new verification after rotation produces working codes and grants.
    let fresh_number = phone();
    let fresh = after.verify(&isp, &fresh_number).await;
    let third = after
        .open(&isp, &fresh, "New person", "rotation-0003")
        .await;
    assert_eq!(third.status, StatusCode::CREATED, "{:?}", third.body);
    let third_id = after
        .staff_ticket_id(&isp, third.body["number"].as_i64().unwrap())
        .await;
    let callback = after
        .app
        .get(&format!("/api/tickets/{third_id}/callback"), &isp.support)
        .await;
    assert_eq!(callback.body["phone"], e164(&fresh_number));
    std::mem::forget(after.sender);
}

#[tokio::test]
async fn cleanup_removes_only_expired_records() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let isp = env.isp(50).await;
    let app = &env.app;
    let grant = env.verify(&isp, &phone()).await;
    assert!(!grant.is_empty());
    let keyring = test_keyring(1);
    let mut tx = scoped(app, Some(isp.tenant), None, true, false).await;
    let (version, _) = secrets_store::active_data_key(&mut tx, &keyring, isp.tenant)
        .await
        .unwrap();
    // Old rows, as they would be after their retention.
    for sql in [
        "INSERT INTO isp.public_rate_events (tenant_id, kind, key_hash, at) VALUES ($1, 'reply', decode(repeat('0a', 32), 'hex'), now() - interval '49 hours')",
        "INSERT INTO isp.public_sms_spend (day, scope, sent) VALUES (current_date - 100, 'platform', 3) ON CONFLICT DO NOTHING",
    ] {
        sqlx::query(sql).bind(isp.tenant).execute(&mut *tx).await.ok();
    }
    sqlx::query(
        "INSERT INTO isp.public_otp_challenges (tenant_id, phone_hmac, code_hash, phone_cipher, dek_version, expires_at, created_at) \
         VALUES ($1, decode(repeat('0b', 32), 'hex'), decode(repeat('0c', 32), 'hex'), 'x', $2, now() - interval '25 hours', now() - interval '25 hours')",
    )
    .bind(isp.tenant)
    .bind(version)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO isp.public_rate_events (tenant_id, kind, key_hash) VALUES ($1, 'reply', decode(repeat('0d', 32), 'hex'))",
    )
    .bind(isp.tenant)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let removed = isp_api::routes::support_portal::cleanup(&app.state)
        .await
        .unwrap();
    assert!(removed >= 2, "old rows are removed (removed {removed})");
    let fresh_grants = count(
        app,
        Some(isp.tenant),
        None,
        true,
        "SELECT count(*) FROM isp.public_grants",
    )
    .await;
    let fresh_events = count(app, Some(isp.tenant), None, true, "SELECT count(*) FROM isp.public_rate_events WHERE key_hash = decode(repeat('0d', 32), 'hex')").await;
    let old_events = count(app, Some(isp.tenant), None, true, "SELECT count(*) FROM isp.public_rate_events WHERE key_hash = decode(repeat('0a', 32), 'hex')").await;
    let old_codes = count(app, Some(isp.tenant), None, true, "SELECT count(*) FROM isp.public_otp_challenges WHERE phone_hmac = decode(repeat('0b', 32), 'hex')").await;
    assert_eq!(fresh_grants, 1, "a live grant stays");
    assert_eq!(fresh_events, 1, "a fresh rate record stays");
    assert_eq!(old_events, 0);
    assert_eq!(old_codes, 0);
    // The grant still works after a pass.
    let mine = env
        .post(&isp, "/tickets/mine", json!({"grant": grant}))
        .await;
    assert_eq!(mine.status, StatusCode::OK);
}

#[tokio::test]
async fn staff_settings_permissions_validation_and_headers() {
    let _serial = SERIAL.lock().await;
    let Some(env) = start(100_000).await else {
        return;
    };
    let isp = env.isp(10).await;
    let app = &env.app;
    let read = app.get("/api/tickets/portal-settings", &isp.owner).await;
    assert_eq!(read.status, StatusCode::OK, "{:?}", read.body);
    assert_eq!(read.body["public_enabled"], true);
    assert_eq!(read.body["sms_daily_budget"], 10);
    assert_eq!(read.body["sms_available"], true);
    assert_eq!(read.body["slug"], isp.slug);
    // Support and viewer roles cannot read or change the switch.
    for cookie in [&isp.support, &isp.viewer] {
        assert_eq!(
            app.get("/api/tickets/portal-settings", cookie).await.status,
            StatusCode::FORBIDDEN
        );
        let put = app
            .call(
                Method::PUT,
                "/api/tickets/portal-settings",
                Some(cookie),
                Some(json!({"public_enabled": false, "sms_daily_budget": 0})),
            )
            .await;
        assert_eq!(put.status, StatusCode::FORBIDDEN);
    }
    // The allowance is bounded and unknown fields are refused.
    for budget in [-1, 101, 5000] {
        assert_eq!(
            env.settings(&isp, true, budget).await.status,
            StatusCode::BAD_REQUEST
        );
    }
    let extra = app
        .call(
            Method::PUT,
            "/api/tickets/portal-settings",
            Some(&isp.owner),
            Some(json!({"public_enabled": true, "sms_daily_budget": 5, "slug": "other"})),
        )
        .await;
    assert!(extra.status.is_client_error());
    // The default for an ISP that never opted in is off and zero.
    let platform = app.platform_session().await;
    let (_, email) = app.create_isp(&platform).await;
    let fresh = app.owner_session(&email).await;
    let defaults = app.get("/api/tickets/portal-settings", &fresh).await;
    assert_eq!(defaults.body["public_enabled"], false);
    assert_eq!(defaults.body["sms_daily_budget"], 0);
    // Cross-site writes to the public routes are refused like any other write.
    let foreign = app
        .call_with_origin(
            Method::POST,
            &format!("/api/public/support/{}/verify", isp.slug),
            None,
            Some(json!({"phone": phone()})),
            Some("https://evil.example"),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    // Every API response carries a restrictive content security policy.
    let page = env.public(&isp, Method::GET, "", None).await;
    let policy = page.headers["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("default-src 'none'") && policy.contains("frame-ancestors 'none'"));
}
