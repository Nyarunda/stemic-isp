//! SMS credits: nothing changes until platform staff turn counting on; then each text sent uses
//! one credit, an ISP with none left stops sending, and only platform staff can change credits.
#![allow(clippy::unwrap_used)]

mod common;

/// `run_once` works through every queued notice in the database, so these two tests must not
/// run at the same time or one sends the other's message.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

use axum::http::{Method, StatusCode};
use isp_api::sms::SmsConfig;
use isp_api::sms_notices::run_once;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use uuid::Uuid;

fn sender() -> SmsConfig {
    let dir = std::env::temp_dir().join(format!("sms-credits-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("send");
    std::fs::write(&path, "#!/bin/sh\ncat >/dev/null\nexit 0\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    SmsConfig {
        enabled: true,
        command: path.to_string_lossy().into_owned(),
        sender_id: None,
        timeout: Duration::from_secs(5),
        daily_limit: 1000,
        public_daily_limit: 1000,
    }
}

#[tokio::test]
async fn credits_are_used_one_per_text_and_an_empty_isp_stops_sending() {
    let _one_at_a_time = ONE_AT_A_TIME.lock().await;
    let Some(app) = common::setup_with_sms(sender()).await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let settings = json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null,
        "receipts_enabled": true, "passes_enabled": true, "daily_cap": 200});
    assert_eq!(
        app.call(
            Method::PUT,
            "/api/sms/settings",
            Some(&owner),
            Some(settings)
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        app.call(
            Method::PUT,
            "/api/sms/provider",
            Some(&owner),
            Some(json!({"username": "u", "api_key": "k"}))
        )
        .await
        .status,
        StatusCode::NO_CONTENT
    );
    let test = |n: u32| {
        app.call(
            Method::POST,
            "/api/sms/test",
            Some(&owner),
            Some(json!({"phone": format!("07120000{n:02}")})),
        )
    };

    // Not counted yet: sends freely and shows no credit figure.
    assert_eq!(test(1).await.status, StatusCode::ACCEPTED);
    assert_eq!(run_once(&app.state).await.unwrap().sent, 1);
    assert!(app.get("/api/sms/settings", &owner).await.body["credits"].is_null());

    // An ISP cannot change its own credits; platform staff can.
    let url = format!("/api/platform/tenants/{tenant}/sms-credits");
    let denied = app
        .call(Method::POST, &url, Some(&owner), Some(json!({"add": 5})))
        .await;
    assert!(
        matches!(
            denied.status,
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
        ),
        "{:?}",
        denied.status
    );
    for bad in [json!({}), json!({"add": 0}), json!({"add": 100_001})] {
        let r = app
            .call(Method::POST, &url, Some(&platform), Some(bad))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    let on = app
        .call(
            Method::POST,
            &url,
            Some(&platform),
            Some(json!({"add": 1, "enforced": true})),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
    assert_eq!(on.body["balance"], 1);
    assert_eq!(
        app.get("/api/sms/settings", &owner).await.body["credits"],
        1
    );

    // One text uses the last credit; the next is skipped, not sent.
    assert_eq!(test(2).await.status, StatusCode::ACCEPTED);
    assert_eq!(run_once(&app.state).await.unwrap().sent, 1);
    assert_eq!(
        app.get("/api/sms/settings", &owner).await.body["credits"],
        0
    );
    assert_eq!(test(3).await.status, StatusCode::ACCEPTED);
    let report = run_once(&app.state).await.unwrap();
    assert_eq!((report.sent, report.skipped), (0, 1), "{report:?}");

    // A top-up lets it send again.
    let again = app
        .call(Method::POST, &url, Some(&platform), Some(json!({"add": 5})))
        .await;
    assert_eq!(again.body["balance"], 5);
    let status = app.get(&url, &platform).await;
    assert_eq!(status.status, StatusCode::OK);
    assert_eq!(status.body["enforced"], true);
}

#[tokio::test]
async fn an_isp_on_the_platform_provider_sends_with_the_platform_login_and_credits() {
    let _one_at_a_time = ONE_AT_A_TIME.lock().await;
    let dir = std::env::temp_dir().join(format!("sms-source-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let script = dir.join("send");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ncat >> {}/stdin\nexit 0\n", dir.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = SmsConfig {
        enabled: true,
        command: script.to_string_lossy().into_owned(),
        sender_id: None,
        timeout: Duration::from_secs(5),
        daily_limit: 1000,
        public_daily_limit: 1000,
    };
    let platform_login = isp_api::sms::ProviderCredentials {
        username: "platuser".into(),
        api_key: "plat-key-123".into(),
    };
    let Some(app) = common::setup_with_platform_sms(config, platform_login).await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let settings = json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null,
        "receipts_enabled": true, "passes_enabled": true, "daily_cap": 200});
    assert_eq!(
        app.call(
            Method::PUT,
            "/api/sms/settings",
            Some(&owner),
            Some(settings)
        )
        .await
        .status,
        StatusCode::OK
    );
    let test = |n: u32| {
        app.call(
            Method::POST,
            "/api/sms/test",
            Some(&owner),
            Some(json!({"phone": format!("07130000{n:02}")})),
        )
    };
    let url = format!("/api/platform/tenants/{tenant}/sms-credits");

    // Own provider with no login saved: nothing is sent.
    assert_eq!(test(1).await.status, StatusCode::ACCEPTED);
    let report = run_once(&app.state).await.unwrap();
    assert_eq!((report.sent, report.skipped), (0, 1), "{report:?}");

    // Bad values are refused.
    for bad in [
        json!({"source": "somebody"}),
        json!({"agreed_price_minor": -1}),
        json!({"note": "x".repeat(201)}),
    ] {
        let r = app
            .call(Method::POST, &url, Some(&platform), Some(bad))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    // Move the ISP onto the platform's provider with credits and an agreed price.
    let moved = app
        .call(
            Method::POST,
            &url,
            Some(&platform),
            Some(
                json!({"source": "platform", "add": 5, "agreed_price_minor": 80,
                "note": "Agreed with Ezra, 0.80 per text"}),
            ),
        )
        .await;
    assert_eq!(moved.status, StatusCode::OK, "{:?}", moved.body);
    assert_eq!(moved.body["source"], "platform");
    assert_eq!(moved.body["enforced"], true, "counted by default");
    assert_eq!(moved.body["agreed_price_minor"], 80);
    let overview = app.get("/api/sms/settings", &owner).await;
    assert_eq!(overview.body["source"], "platform");
    assert_eq!(overview.body["provider_configured"], true);
    assert!(!overview.body.to_string().contains("plat-key-123"));
    assert!(!moved.body.to_string().contains("plat-key-123"));

    assert_eq!(test(2).await.status, StatusCode::ACCEPTED);
    let report = run_once(&app.state).await.unwrap();
    assert_eq!(report.sent, 1, "{report:?}");
    let stdin = std::fs::read_to_string(dir.join("stdin")).unwrap();
    assert!(
        stdin.starts_with("AT_USERNAME=platuser\nAT_API_KEY=plat-key-123\n"),
        "{stdin}"
    );
    assert_eq!(
        app.get("/api/sms/settings", &owner).await.body["credits"],
        4
    );
}
