//! ISP dashboard summary: numbers are right and each role only receives the
//! sections it may read elsewhere.
#![allow(clippy::unwrap_used)]
mod common;
use axum::http::StatusCode;
use common::{unique, PASSWORD};
use serde_json::json;

#[tokio::test]
async fn summary_counts_and_hides_sections_by_permission() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;

    // Empty ISP: every section present with zeros, seven zero-filled days.
    let empty = app.get("/api/dashboard/summary", &owner).await;
    assert_eq!(empty.status, StatusCode::OK, "{:?}", empty.body);
    assert_eq!(empty.body["customers"]["total"], 0);
    assert_eq!(empty.body["customers"]["no_pass"], 0);
    assert_eq!(empty.body["customers"]["renewals_due_5_days"], 0);
    assert_eq!(empty.body["payments"]["month_minor"], 0);
    assert_eq!(empty.body["payments"]["expenses_month_minor"], 0);
    assert_eq!(empty.body["tickets"]["open"], 0);
    assert_eq!(empty.body["payments"]["days"].as_array().unwrap().len(), 7);
    assert_eq!(empty.body["payments"]["total_minor"], 0);
    assert_eq!(empty.body["routers"]["active"], 0);
    // M-Pesa items that need a person: all zero for a new ISP, counted as numbers only.
    for field in [
        "unmatched_test",
        "unmatched_live",
        "awaiting_test",
        "awaiting_live",
        "failed_prompts_7_days",
    ] {
        assert_eq!(empty.body["mpesa"][field], 0, "{field}");
    }

    let customer = app
        .post(
            "/api/customers",
            Some(&owner),
            json!({"name":"Dash customer","phone":"0712345678"}),
        )
        .await;
    assert_eq!(customer.status, StatusCode::CREATED, "{:?}", customer.body);
    let customer_id = customer.body["id"].as_str().unwrap().to_string();
    let paid = app
        .post(
            &format!("/api/customers/{customer_id}/payments"),
            Some(&owner),
            json!({"amount_minor": 250_000, "method":"cash", "external_ref": null,
                   "idempotency_key": unique("dash")}),
        )
        .await;
    assert_eq!(paid.status, StatusCode::CREATED, "{:?}", paid.body);
    let categories = app.get("/api/tickets/categories", &owner).await;
    let ticket = app
        .post(
            "/api/tickets",
            Some(&owner),
            json!({"subject":"Slow internet","category_id":categories.body[0]["id"],
                   "customer_id": customer_id, "message":"Please check"}),
        )
        .await;
    assert_eq!(ticket.status, StatusCode::CREATED, "{:?}", ticket.body);

    let summary = app.get("/api/dashboard/summary", &owner).await;
    assert_eq!(summary.body["customers"]["total"], 1);
    assert_eq!(summary.body["customers"]["active"], 1);
    assert_eq!(summary.body["customers"]["new_7_days"], 1);
    assert_eq!(summary.body["customers"]["new_this_month"], 1);
    assert_eq!(summary.body["payments"]["unpaid_invoices"], 0);
    assert_eq!(summary.body["payments"]["unpaid_minor"], 0);
    assert_eq!(summary.body["tickets"]["open"], 1);
    assert_eq!(summary.body["tickets"]["unassigned"], 1);
    assert_eq!(
        summary.body["tickets"]["attention"][0]["subject"],
        "Slow internet"
    );
    assert_eq!(summary.body["payments"]["total_minor"], 250_000);
    assert_eq!(summary.body["payments"]["today_minor"], 250_000);
    // Received this month; the customer has no paid period, so they have no active pass.
    assert_eq!(summary.body["payments"]["month_minor"], 250_000);
    assert_eq!(summary.body["customers"]["no_pass"], 1);
    let no_pass = app.get("/api/customers?status=no_pass", &owner).await;
    assert_eq!(no_pass.status, StatusCode::OK, "{:?}", no_pass.body);
    assert_eq!(no_pass.body.as_array().unwrap().len(), 1);
    let nonsense = app.get("/api/customers?status=expired", &owner).await;
    assert_eq!(nonsense.status, StatusCode::BAD_REQUEST);

    // A viewer receives only what a viewer can read elsewhere, and a request
    // with no session gets nothing.
    let viewer_email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &viewer_email, "viewer").await;
    let viewer = app.login(&viewer_email, PASSWORD).await.cookie().unwrap();
    let seen = app.get("/api/dashboard/summary", &viewer).await;
    assert_eq!(seen.status, StatusCode::OK, "{:?}", seen.body);
    for (section, permission) in [
        ("customers", "/api/customers"),
        ("tickets", "/api/tickets"),
        ("payments", "/api/payments"),
        ("mpesa", "/api/payments"),
        ("routers", "/api/routers"),
    ] {
        let allowed = app.get(permission, &viewer).await.status == StatusCode::OK;
        assert_eq!(
            seen.body.get(section).is_some(),
            allowed,
            "{section} must be present exactly when {permission} is readable"
        );
    }
    let anonymous = app.get("/api/dashboard/summary", "").await;
    assert_ne!(anonymous.status, StatusCode::OK);
}
