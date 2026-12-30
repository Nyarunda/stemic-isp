//! The router login page made from branding: text only, owner only, nothing sent to a router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{setup, unique, PASSWORD};
use serde_json::json;

#[tokio::test]
async fn the_page_follows_the_branding_and_the_enabled_options_and_is_owner_only() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let saved = app
        .call(
            Method::PUT,
            "/api/portal-settings",
            Some(&owner),
            Some(json!({"display_name": "Oxy <b>WiFi</b>", "theme": "forest", "accent_color": "#0f766e",
                "care_phone": "0725 622 461", "notice": "Be kind", "enabled": true})),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);

    let start = app.get("/api/hotspot-login-page", &owner).await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    let html = start.body["html"].as_str().unwrap();
    assert_eq!(start.body["filename"], "login.html");
    assert!(html.contains("action=\"$(link-login-only)\""));
    assert!(
        html.contains("Oxy &lt;b&gt;WiFi&lt;/b&gt;"),
        "name must be escaped"
    );
    assert!(!html.contains("<b>WiFi"));
    assert!(html.contains("#0f766e") && html.contains("0725 622 461"));
    // Everything optional is off by default, and with no web address handed out there is no pay link.
    assert_eq!(start.body["trial_enabled"], false);
    assert_eq!(start.body["remember_enabled"], false);
    assert_eq!(start.body["has_pay_link"], false);
    assert!(
        !html.contains("value=\"trial\"")
            && !html.contains("$(mac)")
            && !html.contains("Buy a pass")
    );

    // Turning the options on changes the page.
    app.call(
        Method::PUT,
        "/api/hotspot-trial",
        Some(&owner),
        Some(json!({"enabled": true, "minutes": 5, "up_kbps": 256, "down_kbps": 512, "daily_cap": 10})),
    )
    .await;
    app.call(
        Method::PUT,
        "/api/hotspot-remember",
        Some(&owner),
        Some(json!({"enabled": true, "days": 30})),
    )
    .await;
    let on = app.get("/api/hotspot-login-page", &owner).await;
    let html = on.body["html"].as_str().unwrap();
    assert!(html.contains("value=\"trial\"") && html.contains("$(mac)"));

    // A notice the router would misread is refused with a plain message, not sent out.
    app.call(
        Method::PUT,
        "/api/portal-settings",
        Some(&owner),
        Some(
            json!({"display_name": "OxyWiFi", "theme": "clean", "accent_color": "#0f766e",
            "care_phone": "", "notice": "Pay $(password) now", "enabled": true}),
        ),
    )
    .await;
    let bad = app.get("/api/hotspot-login-page", &owner).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.body);

    // Staff without the owner-level permission cannot read it.
    let support = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support, "viewer").await;
    let viewer = app.login(&support, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/hotspot-login-page", &viewer).await.status,
        StatusCode::FORBIDDEN
    );
}
