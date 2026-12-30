//! The inventory report: opening and closing stock, what came in and went out, spend on purchases and stock
//! value at the newest purchase cost, for a range of Nairobi days.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};

fn day(offset: i64) -> String {
    // Nairobi is UTC+3 all year.
    let d = (OffsetDateTime::now_utc() + Duration::hours(3) + Duration::days(offset)).date();
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

fn line<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == name)
        .unwrap()
}

#[tokio::test]
async fn the_report_adds_up_movements_spend_and_value() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let mut ids = Vec::new();
    for name in ["Router", "Cable"] {
        let made = app
            .post("/api/inventory/items", Some(&owner), json!({"name": name}))
            .await;
        ids.push(made.body["id"].as_str().unwrap().to_string());
    }
    let (router, cable) = (&ids[0], &ids[1]);
    for body in [
        json!({"item_id": router, "kind": "purchase", "quantity": 10, "unit_cost_minor": 10000}),
        json!({"item_id": router, "kind": "purchase", "quantity": 5, "unit_cost_minor": 12000}),
        json!({"item_id": router, "kind": "issue", "quantity": 4}),
        json!({"item_id": router, "kind": "damaged", "quantity": 1}),
        json!({"item_id": router, "kind": "count_down", "quantity": 1}),
        json!({"item_id": cable, "kind": "purchase", "quantity": 7}),
    ] {
        let r = app
            .post("/api/inventory/movements", Some(&owner), body)
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    }

    let today = app
        .get(
            &format!("/api/inventory/report?from={0}&to={0}", day(0)),
            &owner,
        )
        .await;
    assert_eq!(today.status, StatusCode::OK, "{:?}", today.body);
    let r = line(&today.body, "Router");
    assert_eq!(r["opening"], 0);
    assert_eq!(r["bought"], 15);
    assert_eq!(r["used"], 4);
    assert_eq!(r["damaged"], 1);
    assert_eq!(r["corrections"], -1);
    assert_eq!(r["closing"], 9);
    assert_eq!(r["spent_minor"], 160_000);
    assert_eq!(r["last_cost_minor"], 12_000);
    assert_eq!(r["value_minor"], 108_000);
    // Stock with no known cost is counted, but left out of the value and called out.
    let c = line(&today.body, "Cable");
    assert_eq!(c["closing"], 7);
    assert!(c["value_minor"].is_null());
    assert_eq!(today.body["spent_minor"], 160_000);
    assert_eq!(today.body["value_minor"], 108_000);
    assert_eq!(today.body["unpriced"], 1);

    // Tomorrow's report opens with today's closing and has no movements of its own.
    let later = app
        .get(
            &format!("/api/inventory/report?from={0}&to={0}", day(1)),
            &owner,
        )
        .await;
    let r = line(&later.body, "Router");
    assert_eq!(
        (
            r["opening"].as_i64(),
            r["closing"].as_i64(),
            r["bought"].as_i64()
        ),
        (Some(9), Some(9), Some(0))
    );
    // Yesterday's closes before anything happened.
    let before = app
        .get(
            &format!("/api/inventory/report?from={0}&to={0}", day(-1)),
            &owner,
        )
        .await;
    let r = line(&before.body, "Router");
    assert_eq!(r["closing"], 0);
    assert!(r["value_minor"].is_null());
    // No dates means the last 30 days, ending today.
    let default = app.get("/api/inventory/report", &owner).await;
    assert_eq!(default.body["to"], day(0));
    assert_eq!(default.body["from"], day(-29));
    assert_eq!(line(&default.body, "Router")["closing"], 9);

    for query in [
        format!("from={}&to={}", day(1), day(0)),
        "from=nonsense".to_string(),
        format!("from={}&to={}", day(-400), day(0)),
    ] {
        let bad = app
            .get(&format!("/api/inventory/report?{query}"), &owner)
            .await;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn the_report_only_shows_this_isps_stock() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, a_email) = app.create_isp(&platform).await;
    let (_, b_email) = app.create_isp(&platform).await;
    let a = app.owner_session(&a_email).await;
    let b = app.owner_session(&b_email).await;
    let made = app
        .post("/api/inventory/items", Some(&a), json!({"name": "Mast"}))
        .await;
    let id = made.body["id"].as_str().unwrap();
    let bought = app
        .post(
            "/api/inventory/movements",
            Some(&a),
            json!({"item_id": id, "kind": "purchase", "quantity": 2, "unit_cost_minor": 500000}),
        )
        .await;
    assert_eq!(bought.status, StatusCode::CREATED);
    let theirs = app.get("/api/inventory/report", &b).await;
    assert_eq!(theirs.status, StatusCode::OK);
    assert!(theirs.body["lines"].as_array().unwrap().is_empty());
    assert_eq!(theirs.body["value_minor"], 0);
}
