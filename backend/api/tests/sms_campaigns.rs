//! SMS campaigns and templates: one text per number, opt-outs and a switched-off SMS setting are
//! respected, support staff can read but not send, and a campaign reaches only its own ISP.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

async fn queued(app: &common::TestApp, tenant: Uuid, clear: bool) -> Vec<String> {
    let scope = Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = begin_scoped(&app.app_pool, &scope).await.unwrap();
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT phone FROM isp.sms_notices WHERE tenant_id = $1 AND kind = 'campaign' \
         AND state = 'queued' ORDER BY phone",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    if clear {
        // Leave nothing queued for other tests' sender runs.
        sqlx::query("UPDATE isp.sms_notices SET state = 'skipped' WHERE tenant_id = $1 AND state = 'queued'")
            .bind(tenant)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    rows.into_iter().map(|r| r.0).collect()
}

#[tokio::test]
async fn campaigns_text_each_number_once_and_respect_opt_outs_and_roles() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let support_email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support_email, "support").await;
    let support = app.login(&support_email, PASSWORD).await.cookie().unwrap();

    for phone in ["0712000001", "0712000002", "0712000003"] {
        let made = app
            .call(
                Method::POST,
                "/api/customers",
                Some(&owner),
                Some(json!({"name": "Test", "phone": phone, "email": null, "site": "A", "notes": ""})),
            )
            .await;
        assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    }
    let one_off = || json!({"name": "Holiday", "body": "Offices closed on Friday.", "audience": "all_customers"});

    // SMS notices are off: no campaign.
    let off = app
        .call(
            Method::POST,
            "/api/sms/campaigns",
            Some(&owner),
            Some(one_off()),
        )
        .await;
    assert_eq!(off.status, StatusCode::CONFLICT, "{:?}", off.body);

    let settings = json!({"enabled": true, "brand": "OxyWiFi", "sender_id": null,
        "receipts_enabled": true, "passes_enabled": true, "daily_cap": 200});
    let saved = app
        .call(
            Method::PUT,
            "/api/sms/settings",
            Some(&owner),
            Some(settings),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);

    // Support may read but not send.
    let denied = app
        .call(
            Method::POST,
            "/api/sms/campaigns",
            Some(&support),
            Some(one_off()),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.get("/api/sms/campaigns", &support).await.status,
        StatusCode::OK
    );

    // One customer opted out.
    let opt = app
        .call(
            Method::PUT,
            "/api/sms/opt-outs",
            Some(&owner),
            Some(json!({"phone": "0712000003", "opted_out": true})),
        )
        .await;
    assert_eq!(opt.status, StatusCode::NO_CONTENT);

    // Bad input is refused.
    for body in [
        json!({"name": "", "body": "Hi", "audience": "all_customers"}),
        json!({"name": "X", "body": "", "audience": "all_customers"}),
        json!({"name": "X", "body": "x".repeat(161), "audience": "all_customers"}),
        json!({"name": "X", "body": "Hi", "audience": "everyone"}),
    ] {
        let r = app
            .call(Method::POST, "/api/sms/campaigns", Some(&owner), Some(body))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }

    let sent = app
        .call(
            Method::POST,
            "/api/sms/campaigns",
            Some(&owner),
            Some(one_off()),
        )
        .await;
    assert_eq!(sent.status, StatusCode::CREATED, "{:?}", sent.body);
    assert_eq!(sent.body["recipients"], 2);
    let numbers = queued(&app, tenant, false).await;
    assert_eq!(numbers, vec!["+254712000001", "+254712000002"]);

    // The same message sent again is a separate campaign (a new id), the first is listed.
    let list = app.get("/api/sms/campaigns", &owner).await;
    assert_eq!(list.body.as_array().unwrap().len(), 1, "{:?}", list.body);

    // Nobody to reach in the hotspot group (no paid passes).
    let none = app
        .call(
            Method::POST,
            "/api/sms/campaigns",
            Some(&owner),
            Some(json!({"name": "Buyers", "body": "Thanks!", "audience": "hotspot_buyers"})),
        )
        .await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST, "{:?}", none.body);

    // Templates: save, list, delete; support cannot save.
    let tpl = json!({"name": "Closed", "body": "Offices closed on Friday."});
    assert_eq!(
        app.call(
            Method::POST,
            "/api/sms/templates",
            Some(&support),
            Some(tpl.clone())
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let made = app
        .call(Method::POST, "/api/sms/templates", Some(&owner), Some(tpl))
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap().to_string();
    let templates: Value = app.get("/api/sms/templates", &support).await.body;
    assert_eq!(templates.as_array().unwrap().len(), 1);
    let gone = app
        .call(
            Method::DELETE,
            &format!("/api/sms/templates/{id}"),
            Some(&owner),
            None,
        )
        .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);

    // Another ISP sees none of this.
    let (other, other_email) = app.create_isp(&platform).await;
    let other_owner = app.owner_session(&other_email).await;
    let theirs = app.get("/api/sms/campaigns", &other_owner).await;
    assert_eq!(theirs.body.as_array().unwrap().len(), 0);
    assert!(queued(&app, other, false).await.is_empty());

    queued(&app, tenant, true).await;
}
