//! Mobile number verification by SMS code. The sender is a small script
//! that stores the message, so the tests can read the code the way a phone
//! would receive it. No SMS provider is contacted.
#![allow(clippy::unwrap_used)]
#![cfg(unix)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use isp_api::sms::SmsConfig;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

struct Sender {
    dir: PathBuf,
}

impl Sender {
    fn new() -> (Self, SmsConfig) {
        let dir = std::env::temp_dir().join(format!("stemic-sms-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("send.sh");
        let outbox = dir.join("outbox.txt");
        // The sender receives the text on standard input.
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
            public_daily_limit: 1000,
        };
        (Self { dir }, config)
    }

    /// The last code sent, removing the message.
    fn take_code(&self) -> String {
        let outbox = self.dir.join("outbox.txt");
        let text = std::fs::read_to_string(&outbox).unwrap();
        std::fs::remove_file(&outbox).unwrap();
        text.split_whitespace()
            .find(|word| {
                let word = word.trim_end_matches('.');
                word.len() == 6 && word.bytes().all(|b| b.is_ascii_digit())
            })
            .unwrap()
            .trim_end_matches('.')
            .to_string()
    }

    fn sent(&self) -> bool {
        self.dir.join("outbox.txt").exists()
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn owner_with_phone(app: &TestApp) -> (String, String) {
    let admin = app.platform_session().await;
    let (_, owner) = app.create_isp(&admin).await;
    let cookie = app.owner_session(&owner).await;
    let digits = format!("7{:08}", uuid::Uuid::new_v4().as_u128() % 100_000_000);
    let e164 = format!("+254{digits}");
    let set = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&cookie),
            Some(json!({ "phone": e164 })),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    assert_eq!(set.body["phone_verified"], false);
    (cookie, e164)
}

#[tokio::test]
async fn nothing_is_sent_while_sms_is_disabled() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (cookie, _) = owner_with_phone(&app).await;
    let me = app.get("/api/auth/me", &cookie).await;
    assert_eq!(me.body["sms_enabled"], false);
    assert_eq!(me.body["phone_verified"], false);
    let request = app
        .post("/api/auth/phone/code", Some(&cookie), json!({}))
        .await;
    assert_eq!(request.status, StatusCode::CONFLICT, "{:?}", request.body);
    let unauthenticated = app.post("/api/auth/phone/code", None, json!({})).await;
    assert_eq!(unauthenticated.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_code_verifies_the_number_once_and_changing_the_number_undoes_it() {
    let (sender, config) = Sender::new();
    let Some(app) = common::setup_with_sms(config).await else {
        return;
    };
    let (cookie, _) = owner_with_phone(&app).await;
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.body["sms_enabled"],
        true
    );

    let request = app
        .post("/api/auth/phone/code", Some(&cookie), json!({}))
        .await;
    assert_eq!(request.status, StatusCode::NO_CONTENT, "{:?}", request.body);
    let code = sender.take_code();

    // One code a minute.
    let again = app
        .post("/api/auth/phone/code", Some(&cookie), json!({}))
        .await;
    assert_eq!(again.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(!sender.sent(), "a refused request must not send a message");

    // A malformed or wrong code is refused and the session stays signed in.
    let malformed = app
        .post(
            "/api/auth/phone/verify",
            Some(&cookie),
            json!({ "code": "12ab" }),
        )
        .await;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
    let wrong_code = if code == "000000" { "000001" } else { "000000" };
    let wrong = app
        .post(
            "/api/auth/phone/verify",
            Some(&cookie),
            json!({ "code": wrong_code }),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.status,
        StatusCode::OK
    );

    let verified = app
        .post(
            "/api/auth/phone/verify",
            Some(&cookie),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(verified.status, StatusCode::OK, "{:?}", verified.body);
    assert_eq!(verified.body["phone_verified"], true);
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.body["phone_verified"],
        true
    );

    // The code cannot be used twice, and a verified number needs no code.
    let reuse = app
        .post(
            "/api/auth/phone/verify",
            Some(&cookie),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(reuse.status, StatusCode::BAD_REQUEST);
    let resend = app
        .post("/api/auth/phone/code", Some(&cookie), json!({}))
        .await;
    assert_eq!(resend.status, StatusCode::CONFLICT);

    // Saving the same number keeps it verified; a new number does not.
    let me = app.get("/api/auth/me", &cookie).await;
    let same = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&cookie),
            Some(json!({ "phone": me.body["phone"] })),
        )
        .await;
    assert_eq!(same.status, StatusCode::OK);
    assert_eq!(same.body["phone_verified"], true);
    let digits = format!("7{:08}", uuid::Uuid::new_v4().as_u128() % 100_000_000);
    let changed = app
        .call(
            Method::PATCH,
            "/api/auth/profile",
            Some(&cookie),
            Some(json!({ "phone": format!("+254{digits}") })),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{:?}", changed.body);
    assert_eq!(changed.body["phone_verified"], false);
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.body["phone_verified"],
        false
    );
}

#[tokio::test]
async fn five_wrong_attempts_lock_the_code() {
    let (sender, config) = Sender::new();
    let Some(app) = common::setup_with_sms(config).await else {
        return;
    };
    let (cookie, _) = owner_with_phone(&app).await;
    let request = app
        .post("/api/auth/phone/code", Some(&cookie), json!({}))
        .await;
    assert_eq!(request.status, StatusCode::NO_CONTENT, "{:?}", request.body);
    let code = sender.take_code();
    let wrong_code = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..5 {
        let wrong = app
            .post(
                "/api/auth/phone/verify",
                Some(&cookie),
                json!({ "code": wrong_code }),
            )
            .await;
        assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    }
    // Even the right code no longer works: a new code is needed.
    let late = app
        .post(
            "/api/auth/phone/verify",
            Some(&cookie),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(late.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        app.get("/api/auth/me", &cookie).await.body["phone_verified"],
        false
    );
}

#[tokio::test]
async fn a_code_for_one_account_does_not_verify_another() {
    let (sender, config) = Sender::new();
    let Some(app) = common::setup_with_sms(config).await else {
        return;
    };
    let (first, _) = owner_with_phone(&app).await;
    let (second, _) = owner_with_phone(&app).await;
    let request = app
        .post("/api/auth/phone/code", Some(&first), json!({}))
        .await;
    assert_eq!(request.status, StatusCode::NO_CONTENT, "{:?}", request.body);
    let code = sender.take_code();
    // The second account has no live code, whatever it sends.
    let other = app
        .post(
            "/api/auth/phone/verify",
            Some(&second),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(other.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        app.get("/api/auth/me", &second).await.body["phone_verified"],
        false
    );
}

#[tokio::test]
async fn the_application_role_cannot_read_codes_directly() {
    let Some(app) = common::setup().await else {
        return;
    };
    let denied = sqlx::query("SELECT code_hash FROM isp.phone_verification_codes LIMIT 1")
        .fetch_optional(&app.app_pool)
        .await;
    assert!(denied.is_err(), "isp_app must not read verification codes");
}
