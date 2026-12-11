//! Staff ticket API smoke and privacy regression.
#![allow(clippy::unwrap_used)]
mod common;
use axum::http::{Method, StatusCode};
use common::{unique, PASSWORD};
use serde_json::json;

#[tokio::test]
async fn staff_ticket_create_reply_note_revision_and_viewer_privacy() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let support_email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support_email, "support").await;
    let support = app.login(&support_email, PASSWORD).await.cookie().unwrap();
    let viewer_email = format!("{}@isp.test", unique("viewer"));
    app.invite_member(&owner, &viewer_email, "viewer").await;
    let viewer = app.login(&viewer_email, PASSWORD).await.cookie().unwrap();
    let customer = app
        .post(
            "/api/customers",
            Some(&owner),
            json!({"name":"Ticket customer","phone":"0712345678"}),
        )
        .await;
    assert_eq!(customer.status, StatusCode::CREATED, "{:?}", customer.body);
    let categories = app.get("/api/tickets/categories", &support).await;
    assert_eq!(categories.status, StatusCode::OK, "{:?}", categories.body);
    assert_eq!(categories.body.as_array().unwrap().len(), 6);
    let payload = json!({"subject":"Connection issue","category_id":categories.body[0]["id"],"customer_id":customer.body["id"],"message":"Please investigate"});
    let denied = app
        .post("/api/tickets", Some(&viewer), payload.clone())
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let created = app.post("/api/tickets", Some(&support), payload).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(created.body["number"], 1);
    let path = format!("/api/tickets/{}", created.body["id"].as_str().unwrap());
    let note = app
        .post(
            &format!("{path}/messages"),
            Some(&support),
            json!({"visibility":"internal","body":"private note"}),
        )
        .await;
    assert_eq!(note.status, StatusCode::CREATED, "{:?}", note.body);
    let view = app.get(&path, &viewer).await;
    assert_eq!(view.status, StatusCode::OK);
    assert!(!view.body.to_string().contains("private note"));
    assert!(!view.body.to_string().contains("note_added"));
    let conflict = app
        .call(
            Method::PATCH,
            &path,
            Some(&support),
            Some(json!({"revision":1,"status":"in_progress"})),
        )
        .await;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    let list = app
        .get("/api/tickets?search=Connection&limit=1", &viewer)
        .await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body["total"], 1);
}
