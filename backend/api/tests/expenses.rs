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

#[tokio::test]
async fn a_monthly_reminder_turns_paid_when_the_expense_is_recorded() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let bandwidth = category(&app, &owner).await;

    let made = app
        .post(
            "/api/expenses/reminders",
            Some(&owner),
            json!({"account_id": bandwidth, "label": "Upstream link", "supplier": "Upstream Ltd",
                   "amount_minor": 1_500_000, "day_of_month": 1}),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    assert_eq!(made.body["category"], "Bandwidth and upstream");
    assert_eq!(made.body["active"], true);
    // Day 1 has come by now, and nothing is recorded yet.
    assert_eq!(made.body["status"], "due");
    let id = made.body["id"].as_str().unwrap().to_string();

    // Recording that supplier's expense for today makes it paid; another supplier does not.
    let other = app
        .post(
            "/api/expenses",
            Some(&owner),
            json!({"account_id": bandwidth, "method": "cash", "amount_minor": 100, "paid_on": "2020-01-01",
                   "supplier": "Someone else", "idempotency_key": unique("exp")}),
        )
        .await;
    assert_eq!(other.status, StatusCode::CREATED, "{:?}", other.body);
    let list = app.get("/api/expenses/reminders", &owner).await;
    assert_eq!(list.body[0]["status"], "due");

    // Today in Nairobi (UTC+3), the same day the server uses.
    let nairobi = time::OffsetDateTime::now_utc() + time::Duration::hours(3);
    let day = format!(
        "{:04}-{:02}-{:02}",
        nairobi.year(),
        u8::from(nairobi.month()),
        nairobi.day()
    );
    let paid = app
        .post(
            "/api/expenses",
            Some(&owner),
            json!({"account_id": bandwidth, "method": "mpesa", "amount_minor": 1_500_000, "paid_on": day,
                   "supplier": "Upstream Ltd", "idempotency_key": unique("exp")}),
        )
        .await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    let list = app.get("/api/expenses/reminders", &owner).await;
    assert_eq!(list.body[0]["status"], "paid");

    // Voiding the expense makes it due again.
    let void = app
        .post(
            &format!("/api/expenses/{}/void", paid.body["id"].as_str().unwrap()),
            Some(&owner),
            json!({}),
        )
        .await;
    assert_eq!(void.status, StatusCode::OK, "{:?}", void.body);
    let list = app.get("/api/expenses/reminders", &owner).await;
    assert_eq!(list.body[0]["status"], "due");

    // Switch it off; it stays listed, marked inactive.
    let off = app
        .post(
            &format!("/api/expenses/reminders/{id}"),
            Some(&owner),
            json!({"active": false}),
        )
        .await;
    assert_eq!(off.status, StatusCode::OK, "{:?}", off.body);
    assert_eq!(off.body["active"], false);

    // Bad input is refused.
    for body in [
        json!({"account_id": bandwidth, "label": "", "day_of_month": 5}),
        json!({"account_id": bandwidth, "label": "x", "day_of_month": 29}),
        json!({"account_id": bandwidth, "label": "x", "day_of_month": 5, "amount_minor": 0}),
    ] {
        let bad = app
            .post("/api/expenses/reminders", Some(&owner), body)
            .await;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.body);
    }
    let not_expense = app.get("/api/accounts", &owner).await.body[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let wrong = app
        .post(
            "/api/expenses/reminders",
            Some(&owner),
            json!({"account_id": not_expense, "label": "x", "day_of_month": 5}),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST, "{:?}", wrong.body);
}
