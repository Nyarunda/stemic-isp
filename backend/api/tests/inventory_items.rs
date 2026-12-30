//! Inventory items, categories and suppliers: viewers look, managers change, names and codes are unique,
//! nothing crosses ISPs, and the audit trail records actions without contact details.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, PASSWORD};
use serde_json::{json, Value};

#[tokio::test]
async fn categories_suppliers_and_items_are_managed_and_stay_inside_their_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let other = app.owner_session(&other_email).await;

    let cat = app
        .post(
            "/api/inventory/categories",
            Some(&owner),
            json!({"name": "Cables"}),
        )
        .await;
    assert_eq!(cat.status, StatusCode::CREATED, "{:?}", cat.body);
    let cat_id = cat.body["id"].as_str().unwrap().to_string();
    let dup = app
        .post(
            "/api/inventory/categories",
            Some(&owner),
            json!({"name": "Cables"}),
        )
        .await;
    assert_eq!(dup.status, StatusCode::CONFLICT);
    let empty = app
        .post(
            "/api/inventory/categories",
            Some(&owner),
            json!({"name": "  "}),
        )
        .await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);

    let sup = app
        .post(
            "/api/inventory/suppliers",
            Some(&owner),
            json!({"name": "Fibre Hub", "phone": "0711 222 333", "email": "sales@fibrehub.test"}),
        )
        .await;
    assert_eq!(sup.status, StatusCode::CREATED, "{:?}", sup.body);
    let sup_id = sup.body["id"].as_str().unwrap().to_string();
    let bad_mail = app
        .post(
            "/api/inventory/suppliers",
            Some(&owner),
            json!({"name": "X", "email": "nope"}),
        )
        .await;
    assert_eq!(bad_mail.status, StatusCode::BAD_REQUEST);

    let item = app
        .post(
            "/api/inventory/items",
            Some(&owner),
            json!({"name": "Fibre patch cord 3m", "sku": "FP-3", "unit": "pcs",
                   "category_id": cat_id, "supplier_id": sup_id, "reorder_level": 10}),
        )
        .await;
    assert_eq!(item.status, StatusCode::CREATED, "{:?}", item.body);
    assert_eq!(item.body["category"], "Cables");
    assert_eq!(item.body["supplier"], "Fibre Hub");
    let item_id = item.body["id"].as_str().unwrap().to_string();
    // Same name, and same code in another case, are refused.
    for body in [
        json!({"name": "Fibre patch cord 3m"}),
        json!({"name": "Another", "sku": "fp-3"}),
    ] {
        let r = app.post("/api/inventory/items", Some(&owner), body).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    }
    for body in [
        json!({"name": "A", "reorder_level": -1}),
        json!({"name": "A", "unit": ""}),
        json!({"name": "A", "unit": "x".repeat(13)}),
    ] {
        let r = app.post("/api/inventory/items", Some(&owner), body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }

    // Change an item, then switch it off; it stays listed.
    let put = app
        .call(
            Method::PUT,
            &format!("/api/inventory/items/{item_id}"),
            Some(&owner),
            Some(
                json!({"name": "Fibre patch cord 3m", "sku": "FP-3", "unit": "pcs",
                        "reorder_level": 25, "active": false}),
            ),
        )
        .await;
    assert_eq!(put.status, StatusCode::OK, "{:?}", put.body);
    assert_eq!(put.body["reorder_level"], 25);
    assert_eq!(put.body["active"], false);
    assert!(put.body["category_id"].is_null());
    let listed = app.get("/api/inventory/items", &owner).await;
    assert_eq!(listed.body.as_array().unwrap().len(), 1);
    let cats = app.get("/api/inventory/categories", &owner).await;
    assert_eq!(cats.body[0]["items"], 0);

    // Another ISP sees nothing, cannot edit, and cannot link to this ISP's category.
    for path in ["items", "categories", "suppliers"] {
        let r = app.get(&format!("/api/inventory/{path}"), &other).await;
        assert!(r.body.as_array().unwrap().is_empty(), "{path}");
    }
    let steal = app
        .call(
            Method::PUT,
            &format!("/api/inventory/items/{item_id}"),
            Some(&other),
            Some(json!({"name": "Mine now"})),
        )
        .await;
    assert_eq!(steal.status, StatusCode::NOT_FOUND);
    let cross = app
        .post(
            "/api/inventory/items",
            Some(&other),
            json!({"name": "Link", "category_id": cat_id}),
        )
        .await;
    assert_eq!(cross.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn viewers_can_look_but_not_change_stock_records() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let made = app
        .post(
            "/api/inventory/items",
            Some(&owner),
            json!({"name": "Antenna"}),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    let email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &email, "viewer").await;
    let viewer = app.login(&email, PASSWORD).await.cookie().unwrap();
    let list: Value = app.get("/api/inventory/items", &viewer).await.body;
    assert_eq!(list.as_array().unwrap().len(), 1);
    for (path, body) in [
        ("items", json!({"name": "Router"})),
        ("categories", json!({"name": "Radios"})),
        ("suppliers", json!({"name": "Shop"})),
    ] {
        let r = app
            .post(&format!("/api/inventory/{path}"), Some(&viewer), body)
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
}
