//! Pay-later promises: recorded by staff who manage customers, limited to two weeks ahead, one standing
//! promise per customer, cancelled by hand, and never visible across ISPs.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};

fn day(offset: i64) -> String {
    // Nairobi is UTC+3 all year.
    let d = (OffsetDateTime::now_utc() + Duration::hours(3) + Duration::days(offset)).date();
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

async fn customer(app: &common::TestApp, cookie: &str, phone: &str) -> String {
    let made = app
        .post(
            "/api/customers",
            Some(cookie),
            json!({"name": "Achieng", "phone": phone, "email": null, "site": "Ruaka", "notes": ""}),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    made.body["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_promise_is_recorded_limited_listed_and_cancelled() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let id = customer(&app, &owner, "0712300001").await;
    let path = format!("/api/customers/{id}/promises");

    // Bad dates and notes are refused.
    for (date, note) in [
        (day(-1), String::new()),
        (day(15), String::new()),
        ("soon".into(), String::new()),
        (day(3), "x".repeat(201)),
    ] {
        let r = app
            .post(
                &path,
                Some(&owner),
                json!({"promised_on": date, "note": note}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{date}: {:?}", r.body);
    }

    let ok = app
        .post(
            &path,
            Some(&owner),
            json!({"promised_on": day(14), "note": "Pays on Friday"}),
        )
        .await;
    assert_eq!(ok.status, StatusCode::CREATED, "{:?}", ok.body);
    assert_eq!(ok.body["state"], "standing");
    assert_eq!(ok.body["promised_on"], day(14));
    let promise = ok.body["id"].as_str().unwrap().to_string();

    // A second standing promise is refused.
    let twice = app
        .post(&path, Some(&owner), json!({"promised_on": day(2)}))
        .await;
    assert_eq!(twice.status, StatusCode::CONFLICT, "{:?}", twice.body);

    let mine = app.get(&path, &owner).await;
    assert_eq!(mine.status, StatusCode::OK);
    assert_eq!(mine.body.as_array().unwrap().len(), 1);
    let all = app.get("/api/promises", &owner).await;
    assert_eq!(all.status, StatusCode::OK);
    assert!(all
        .body
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == promise.as_str() && p["account_number"].is_string()));

    let cancel = app
        .post(
            &format!("/api/promises/{promise}/cancel"),
            Some(&owner),
            json!({}),
        )
        .await;
    assert_eq!(cancel.status, StatusCode::OK, "{:?}", cancel.body);
    assert_eq!(cancel.body["state"], "cancelled");
    let again = app
        .post(
            &format!("/api/promises/{promise}/cancel"),
            Some(&owner),
            json!({}),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    // After cancelling, a new one can be recorded.
    let fresh = app
        .post(&path, Some(&owner), json!({"promised_on": day(0)}))
        .await;
    assert_eq!(fresh.status, StatusCode::CREATED, "{:?}", fresh.body);
}

#[tokio::test]
async fn an_expired_promise_is_shown_lapsed_and_makes_way_for_a_new_one() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let id = customer(&app, &owner, "0712300002").await;
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let user: uuid::Uuid =
        sqlx::query_scalar("SELECT created_by FROM isp.customers WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(user),
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO isp.payment_promises (tenant_id, customer_id, promised_on, created_by) \
         SELECT tenant_id, id, ((now() AT TIME ZONE 'Africa/Nairobi')::date) - 3, created_by \
           FROM isp.customers WHERE tenant_id = $1",
    )
    .bind(tenant)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let path = format!("/api/customers/{id}/promises");
    let shown = app.get(&path, &owner).await;
    assert_eq!(shown.body[0]["state"], "lapsed", "{:?}", shown.body);
    let fresh = app
        .post(&path, Some(&owner), json!({"promised_on": day(5)}))
        .await;
    assert_eq!(fresh.status, StatusCode::CREATED, "{:?}", fresh.body);
    let list: Value = app.get(&path, &owner).await.body;
    let states: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["standing", "lapsed"]);
}

#[tokio::test]
async fn promises_stay_inside_their_isp_and_need_the_right_role() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, a_email) = app.create_isp(&platform).await;
    let (_, b_email) = app.create_isp(&platform).await;
    let a = app.owner_session(&a_email).await;
    let b = app.owner_session(&b_email).await;
    let id = customer(&app, &a, "0712300003").await;
    let path = format!("/api/customers/{id}/promises");
    let made = app
        .post(&path, Some(&a), json!({"promised_on": day(1)}))
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let promise = made.body["id"].as_str().unwrap().to_string();

    assert_eq!(app.get(&path, &b).await.status, StatusCode::NOT_FOUND);
    let steal = app
        .post(&path, Some(&b), json!({"promised_on": day(1)}))
        .await;
    assert_eq!(steal.status, StatusCode::NOT_FOUND);
    let cancel = app
        .post(
            &format!("/api/promises/{promise}/cancel"),
            Some(&b),
            json!({}),
        )
        .await;
    assert_eq!(cancel.status, StatusCode::CONFLICT);
    let listed = app.get("/api/promises", &b).await;
    assert!(listed.body.as_array().unwrap().is_empty());

    let viewer = format!("{}@isp.test", common::unique("viewer"));
    app.invite_member(&a, &viewer, "viewer").await;
    let viewer = app.login(&viewer, common::PASSWORD).await.cookie().unwrap();
    let denied = app
        .post(&path, Some(&viewer), json!({"promised_on": day(1)}))
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}
