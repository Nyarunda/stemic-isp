//! Stock movements: quantities are the sum of an append-only log, stock never goes below zero (even with two
//! people taking it at once), only purchases carry cost and supplier, and nothing crosses ISPs.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{unique, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};

async fn item(app: &common::TestApp, cookie: &str, name: &str, reorder: i32) -> String {
    let made = app
        .post(
            "/api/inventory/items",
            Some(cookie),
            json!({"name": name, "reorder_level": reorder}),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    made.body["id"].as_str().unwrap().to_string()
}

async fn quantity(app: &common::TestApp, cookie: &str, item: &str) -> i64 {
    let stock = app.get("/api/inventory/stock", cookie).await;
    assert_eq!(stock.status, StatusCode::OK);
    stock
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["item_id"] == item)
        .unwrap()["quantity"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn quantity_is_the_sum_of_movements_and_never_goes_below_zero() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let cord = item(&app, &owner, "Patch cord", 5).await;
    let supplier = app
        .post(
            "/api/inventory/suppliers",
            Some(&owner),
            json!({"name": "Fibre Hub"}),
        )
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_string();
    let move_ = |body: Value| app.post("/api/inventory/movements", Some(&owner), body);

    // Bring in 20 at a cost from a supplier.
    let bought = move_(json!({"item_id": cord, "kind": "purchase", "quantity": 20,
        "unit_cost_minor": 15000, "supplier_id": supplier, "reference": "Invoice 77"}))
    .await;
    assert_eq!(bought.status, StatusCode::CREATED, "{:?}", bought.body);
    assert_eq!(bought.body["delta"], 20);
    assert_eq!(bought.body["supplier"], "Fibre Hub");
    assert_eq!(quantity(&app, &owner, &cord).await, 20);

    // Take some out, including a damaged one; the sign follows the kind.
    let issued = move_(
        json!({"item_id": cord, "kind": "issue", "quantity": 8, "reference": "Ruaka install"}),
    )
    .await;
    assert_eq!(issued.body["delta"], -8);
    let broken = move_(json!({"item_id": cord, "kind": "damaged", "quantity": 2})).await;
    assert_eq!(broken.status, StatusCode::CREATED);
    assert_eq!(quantity(&app, &owner, &cord).await, 10);

    // Below zero is refused and nothing is written.
    let too_many = move_(json!({"item_id": cord, "kind": "issue", "quantity": 11})).await;
    assert_eq!(too_many.status, StatusCode::CONFLICT, "{:?}", too_many.body);
    assert_eq!(quantity(&app, &owner, &cord).await, 10);

    // Cost and supplier belong to purchases only; bad kinds and quantities are refused.
    for body in [
        json!({"item_id": cord, "kind": "issue", "quantity": 1, "unit_cost_minor": 5}),
        json!({"item_id": cord, "kind": "return", "quantity": 1, "supplier_id": supplier}),
        json!({"item_id": cord, "kind": "steal", "quantity": 1}),
        json!({"item_id": cord, "kind": "issue", "quantity": 0}),
        json!({"item_id": cord, "kind": "purchase", "quantity": 1, "unit_cost_minor": -1}),
    ] {
        let r = move_(body.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {:?}", r.body);
    }

    // A count correction puts a mistake right without touching history.
    let fix =
        move_(json!({"item_id": cord, "kind": "count_down", "quantity": 3, "note": "Stock take"}))
            .await;
    assert_eq!(fix.status, StatusCode::CREATED);
    assert_eq!(quantity(&app, &owner, &cord).await, 7);
    let log = app
        .get(&format!("/api/inventory/movements?item_id={cord}"), &owner)
        .await;
    assert_eq!(log.body.as_array().unwrap().len(), 4);
    assert_eq!(log.body[0]["kind"], "count_down");

    // Low stock is flagged once at or under the reorder level, and shown first.
    let stock = app.get("/api/inventory/stock", &owner).await;
    assert_eq!(stock.body[0]["low"], false);
    let _ = move_(json!({"item_id": cord, "kind": "issue", "quantity": 2})).await;
    let stock = app.get("/api/inventory/stock", &owner).await;
    assert_eq!(stock.body[0]["quantity"], 5);
    assert_eq!(stock.body[0]["low"], true);

    // The log cannot be edited or emptied, even by the application itself.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    assert!(
        sqlx::query("UPDATE isp.inventory_movements SET delta = 1000")
            .execute(&mut *tx)
            .await
            .is_err()
    );
    drop(tx);
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    assert!(sqlx::query("DELETE FROM isp.inventory_movements")
        .execute(&mut *tx)
        .await
        .is_err());
}

#[tokio::test]
async fn two_people_cannot_take_the_same_stock() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let radio = item(&app, &owner, "Radio", 0).await;
    let bought = app
        .post(
            "/api/inventory/movements",
            Some(&owner),
            json!({"item_id": radio, "kind": "purchase", "quantity": 5}),
        )
        .await;
    assert_eq!(bought.status, StatusCode::CREATED);
    let take = |n: u32| {
        app.post(
            "/api/inventory/movements",
            Some(&owner),
            json!({"item_id": radio, "kind": "issue", "quantity": 3, "reference": format!("job {n}")}),
        )
    };
    let (a, b) = tokio::join!(take(1), take(2));
    let mut codes = [a.status, b.status];
    codes.sort();
    assert_eq!(
        codes,
        [StatusCode::CREATED, StatusCode::CONFLICT],
        "{:?} {:?}",
        a.body,
        b.body
    );
    assert_eq!(quantity(&app, &owner, &radio).await, 2);
}

#[tokio::test]
async fn movements_respect_isp_boundaries_roles_and_switched_off_items() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let other = app.owner_session(&other_email).await;
    let cable = item(&app, &owner, "Cable", 0).await;
    let body = json!({"item_id": cable, "kind": "purchase", "quantity": 4});

    // Another ISP cannot move or see this stock.
    let steal = app
        .post("/api/inventory/movements", Some(&other), body.clone())
        .await;
    assert_eq!(steal.status, StatusCode::NOT_FOUND);
    assert!(app
        .get("/api/inventory/stock", &other)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());

    // A viewer can look but not move stock.
    let email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &email, "viewer").await;
    let viewer = app.login(&email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        app.get("/api/inventory/stock", &viewer).await.status,
        StatusCode::OK
    );
    let denied = app
        .post("/api/inventory/movements", Some(&viewer), body.clone())
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);

    // A switched-off item takes no new movements.
    let off = app
        .call(
            axum::http::Method::PUT,
            &format!("/api/inventory/items/{cable}"),
            Some(&owner),
            Some(json!({"name": "Cable", "active": false})),
        )
        .await;
    assert_eq!(off.status, StatusCode::OK);
    let r = app
        .post("/api/inventory/movements", Some(&owner), body)
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}
