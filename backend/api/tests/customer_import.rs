//! CSV import of customers: a preview changes nothing, a file with any bad row adds no one, a good
//! file adds everyone once, a repeat is refused, support staff cannot import, and another ISP
//! is untouched.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, PASSWORD};
use serde_json::json;

async fn call(app: &common::TestApp, cookie: &str, body: serde_json::Value) -> common::Reply {
    app.call(
        Method::POST,
        "/api/customers/import",
        Some(cookie),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn csv_import_previews_then_adds_all_or_nothing() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let support_email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support_email, "support").await;
    let support = app.login(&support_email, PASSWORD).await.cookie().unwrap();
    let count = || async {
        app.get("/api/customers?limit=200", &owner)
            .await
            .body
            .as_array()
            .unwrap()
            .len()
    };
    let good = "name,phone,email,site,notes\n\
                \"Doe, Jane\",0712300001,jane@example.com,Roof,\"line one\nline two\"\n\
                John Roe,0712 300 002,,,\n";

    // Support staff cannot import.
    assert_eq!(
        call(&app, &support, json!({"csv": good, "dry_run": false}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // A preview reports every row and adds no one.
    let preview = call(&app, &owner, json!({"csv": good})).await;
    assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.body);
    assert_eq!(preview.body["dry_run"], true);
    assert_eq!(preview.body["rows"], 2);
    assert_eq!(preview.body["problems"], 0);
    assert_eq!(count().await, 0);

    // One bad row stops everything and says which row, without echoing its data.
    let mixed = "name,phone\nGood One,0712300003\nBad Number,12\nGood One Again,0712300003\n";
    let seen = call(&app, &owner, json!({"csv": mixed})).await;
    assert_eq!(seen.body["problems"], 2, "{:?}", seen.body);
    assert_eq!(seen.body["report"][0]["ok"], true);
    assert_eq!(seen.body["report"][1]["row"], 3);
    assert!(!seen.body.to_string().contains("0712300003"));
    let refused = call(&app, &owner, json!({"csv": mixed, "dry_run": false})).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(count().await, 0);

    // A good file adds everyone, with account numbers.
    let done = call(&app, &owner, json!({"csv": good, "dry_run": false})).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["imported"], 2);
    assert_eq!(count().await, 2);
    let list = app.get("/api/customers?limit=200", &owner).await.body;
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["account_number"].is_string()));

    // The same file again is refused: the numbers now exist.
    let again = call(&app, &owner, json!({"csv": good, "dry_run": false})).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(count().await, 2);

    // Bad files.
    for csv in [
        "",
        "name\nOnly Name",
        "name,phone,colour\nA B,0712300009,red",
        "name,phone\n\"open,0712300009",
        "name,phone\n",
    ] {
        let r = call(&app, &owner, json!({"csv": csv})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{csv:?}: {:?}", r.body);
    }
    let big: String = std::iter::once("name,phone\n".to_string())
        .chain((0..501).map(|n| format!("C{n},07124{n:05}\n")))
        .collect();
    assert_eq!(
        call(&app, &owner, json!({"csv": big})).await.status,
        StatusCode::BAD_REQUEST
    );

    // Another ISP sees none of it and may use the same numbers.
    let (_, other_email) = app.create_isp(&platform).await;
    let other = app.owner_session(&other_email).await;
    assert_eq!(
        call(&app, &other, json!({"csv": good, "dry_run": false}))
            .await
            .body["imported"],
        2
    );
}
