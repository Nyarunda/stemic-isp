//! Expenses: recorded into the journal, listed, voided by reversal; categories and amounts are checked.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{unique, TestApp};
use serde_json::{json, Value};

async fn category(app: &TestApp, owner: &str) -> String {
    let accounts = app.get("/api/accounts", owner).await;
    accounts.body.as_array().unwrap()[..]
        .iter()
        .find(|a| a["code"] == "5100")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn an_expense_is_recorded_listed_and_voided() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let bandwidth = category(&app, &owner).await;
    let key = unique("exp");
    let body = json!({
        "account_id": bandwidth, "method": "mpesa", "amount_minor": 1_500_000,
        "paid_on": "2020-03-05", "supplier": "Upstream Ltd", "note": "March link",
        "idempotency_key": key,
    });
    let made = app.post("/api/expenses", Some(&owner), body.clone()).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    assert_eq!(made.body["category"], "Bandwidth and upstream");
    assert_eq!(made.body["voided"], false);
    let id = made.body["id"].as_str().unwrap().to_string();

    // A retry with the same key does not record it twice.
    let again = app.post("/api/expenses", Some(&owner), body).await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(again.body["id"], made.body["id"]);
    let list = app.get("/api/expenses", &owner).await;
    assert_eq!(list.body.as_array().unwrap().len(), 1);

    // The journal shows the matching entry: money out of M-Pesa, cost into the category.
    let entries = app.get("/api/journal/entries?limit=5", &owner).await;
    let lines = entries.body[0]["lines"].as_array().unwrap();
    assert!(lines
        .iter()
        .any(|l| l["account_code"] == "5100" && l["debit_minor"] == 1_500_000));
    assert!(lines
        .iter()
        .any(|l| l["account_code"] == "1020" && l["credit_minor"] == 1_500_000));

    // Date filters.
    let inside = app
        .get("/api/expenses?from=2020-03-01&to=2020-03-31", &owner)
        .await;
    assert_eq!(inside.body.as_array().unwrap().len(), 1);
    let outside = app.get("/api/expenses?from=2021-01-01", &owner).await;
    assert_eq!(outside.body.as_array().unwrap().len(), 0);
    let nonsense = app.get("/api/expenses?from=2020-13-45", &owner).await;
    assert_eq!(nonsense.status, StatusCode::BAD_REQUEST);

    let voided = app
        .post(&format!("/api/expenses/{id}/void"), Some(&owner), json!({}))
        .await;
    assert_eq!(voided.status, StatusCode::OK, "{:?}", voided.body);
    assert_eq!(voided.body["voided"], true);
}

#[tokio::test]
async fn expenses_refuse_bad_input_and_non_expense_accounts() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let bandwidth = category(&app, &owner).await;
    let accounts: Value = app.get("/api/accounts", &owner).await.body;
    let cash = accounts.as_array().unwrap()[..]
        .iter()
        .find(|a| a["code"] == "1010")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let base = |account: &str, amount: i64, date: &str, method: &str| {
        json!({ "account_id": account, "method": method, "amount_minor": amount,
                "paid_on": date, "idempotency_key": unique("bad") })
    };
    for (body, why) in [
        (
            base(&cash, 100, "2020-01-01", "cash"),
            "not an expense account",
        ),
        (base(&bandwidth, 0, "2020-01-01", "cash"), "zero amount"),
        (base(&bandwidth, 100, "2999-01-01", "cash"), "future date"),
        (
            base(&bandwidth, 100, "2020-02-30", "cash"),
            "impossible date",
        ),
        (
            base(&bandwidth, 100, "2020-01-01", "crypto"),
            "unknown method",
        ),
    ] {
        let reply = app.post("/api/expenses", Some(&owner), body).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{why}: {:?}",
            reply.body
        );
    }
    // A viewer can read nothing here and record nothing.
    let viewer_email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &viewer_email, "viewer").await;
    let viewer = app.owner_session(&viewer_email).await;
    let denied = app
        .post(
            "/api/expenses",
            Some(&viewer),
            base(&bandwidth, 100, "2020-01-01", "cash"),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{:?}", denied.body);
}
