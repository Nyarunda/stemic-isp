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

async fn fixture(app: &common::TestApp) -> (uuid::Uuid, String, serde_json::Value) {
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let customer = app
        .post(
            "/api/customers",
            Some(&owner),
            json!({"name":"Ticket fixture","phone":"0712345678"}),
        )
        .await;
    assert_eq!(customer.status, StatusCode::CREATED);
    let categories = app.get("/api/tickets/categories", &owner).await;
    assert_eq!(categories.status, StatusCode::OK);
    let payload = json!({"subject":"Issue 100%_literal","category_id":categories.body[0]["id"],"customer_id":customer.body["id"],"message":"Initial text"});
    (tenant, owner, payload)
}

async fn member(app: &common::TestApp, owner: &str, role: &str) -> (String, uuid::Uuid) {
    let email = format!("{}@isp.test", unique(role));
    app.invite_member(owner, &email, role).await;
    let cookie = if role == "finance" {
        app.login_with_mfa(&email, None).await.0
    } else {
        app.login(&email, PASSWORD).await.cookie().unwrap()
    };
    let me = app.get("/api/auth/me", &cookie).await;
    assert_eq!(me.status, StatusCode::OK);
    let id = me.body["user_id"].as_str().unwrap().parse().unwrap();
    (cookie, id)
}

#[tokio::test]
async fn concurrent_ticket_numbers_and_customer_cap() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (_, owner, payload) = fixture(&app).await;
    let (a, b, c, d, e, f) = tokio::join!(
        app.post("/api/tickets", Some(&owner), payload.clone()),
        app.post("/api/tickets", Some(&owner), payload.clone()),
        app.post("/api/tickets", Some(&owner), payload.clone()),
        app.post("/api/tickets", Some(&owner), payload.clone()),
        app.post("/api/tickets", Some(&owner), payload.clone()),
        app.post("/api/tickets", Some(&owner), payload.clone()),
    );
    let mut numbers = Vec::new();
    let mut conflicts = 0;
    for reply in [a, b, c, d, e, f] {
        if reply.status == StatusCode::CREATED {
            numbers.push(reply.body["number"].as_i64().unwrap());
        } else {
            assert_eq!(reply.status, StatusCode::CONFLICT, "{:?}", reply.body);
            conflicts += 1;
        }
    }
    numbers.sort_unstable();
    assert_eq!(numbers, vec![1, 2, 3, 4, 5]);
    assert_eq!(conflicts, 1);
    let first = app.get("/api/tickets?limit=2&sort=created", &owner).await;
    let second = app
        .get("/api/tickets?limit=2&offset=2&sort=created", &owner)
        .await;
    assert_eq!(first.body["total"], 5);
    assert_eq!(second.body["total"], 5);
    assert_ne!(first.body["items"][0]["id"], second.body["items"][0]["id"]);
    let literal = app.get("/api/tickets?search=%25_", &owner).await;
    assert_eq!(literal.body["total"], 5);
    let absent = app.get("/api/tickets?search=%25%25", &owner).await;
    assert_eq!(absent.body["total"], 0);
}

#[tokio::test]
async fn real_roles_assignment_privacy_and_direct_sql() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (tenant, owner, payload) = fixture(&app).await;
    let created = app
        .post("/api/tickets", Some(&owner), payload.clone())
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let id: uuid::Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/api/tickets/{id}");
    let (tech, tech_id) = member(&app, &owner, "technician").await;
    let denied = app
        .post(
            &format!("{path}/messages"),
            Some(&tech),
            json!({"visibility":"public","body":"not assigned"}),
        )
        .await;
    // SELECT FOR UPDATE may hide the unassigned row under RLS.
    assert!(matches!(
        denied.status,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));
    let assigned = app
        .post(
            &format!("{path}/assign"),
            Some(&owner),
            json!({"assignee_user_id":tech_id,"revision":1}),
        )
        .await;
    assert_eq!(assigned.status, StatusCode::OK, "{:?}", assigned.body);
    for role in ["admin", "support", "technician", "finance", "viewer"] {
        let (cookie, user) = if role == "technician" {
            (tech.clone(), tech_id)
        } else {
            member(&app, &owner, role).await
        };
        let manager = matches!(role, "admin" | "support");
        let actor = manager || role == "technician";
        let view = app.get(&path, &cookie).await;
        assert_eq!(view.status, StatusCode::OK);
        let mut tx = isp_api::db::begin_scoped(
            &app.app_pool,
            &isp_api::db::Scope {
                tenant_id: Some(tenant),
                user_id: Some(user),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let changed =
            sqlx::query("UPDATE isp.tickets SET priority='high' WHERE tenant_id=$1 AND id=$2")
                .bind(tenant)
                .bind(id)
                .execute(&mut *tx)
                .await;
        assert_eq!(
            changed.map(|r| r.rows_affected() == 1).unwrap_or(false),
            manager,
            "{role}"
        );
        tx.rollback().await.unwrap();
        let note = app
            .post(
                &format!("{path}/messages"),
                Some(&cookie),
                json!({"visibility":"internal","body":"private matrix note"}),
            )
            .await;
        assert_eq!(
            note.status,
            if actor {
                StatusCode::CREATED
            } else {
                StatusCode::FORBIDDEN
            },
            "{role}"
        );
        let view = app.get(&path, &cookie).await;
        assert_eq!(
            view.body.to_string().contains("private matrix note"),
            actor,
            "{role}"
        );
        let mut tx = isp_api::db::begin_scoped(
            &app.app_pool,
            &isp_api::db::Scope {
                tenant_id: Some(tenant),
                user_id: Some(user),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let direct = sqlx::query("INSERT INTO isp.ticket_messages(tenant_id,ticket_id,author_kind,author_user_id,visibility,body) VALUES ($1,$2,'staff',$3,'internal','direct note')")
            .bind(tenant)
            .bind(id)
            .bind(user)
            .execute(&mut *tx)
            .await;
        assert_eq!(direct.is_ok(), actor, "{role}");
        tx.rollback().await.unwrap();
    }
    let (_, other, foreign_payload) = fixture(&app).await;
    assert_eq!(app.get(&path, &other).await.status, StatusCode::NOT_FOUND);
    let mut invalid = payload;
    invalid["customer_id"] = foreign_payload["customer_id"].clone();
    assert_eq!(
        app.post("/api/tickets", Some(&owner), invalid).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn lifecycle_and_validation() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (_, owner, mut payload) = fixture(&app).await;
    let original = payload.clone();
    payload["subject"] = json!("x".repeat(161));
    assert_eq!(
        app.post("/api/tickets", Some(&owner), payload).await.status,
        StatusCode::BAD_REQUEST
    );
    let created = app.post("/api/tickets", Some(&owner), original).await;
    assert_eq!(created.status, StatusCode::CREATED);
    let path = format!("/api/tickets/{}", created.body["id"].as_str().unwrap());
    let mut revision = 1;
    for status in [
        "in_progress",
        "pending_customer",
        "in_progress",
        "resolved",
        "closed",
        "open",
    ] {
        let result = app
            .call(
                Method::PATCH,
                &path,
                Some(&owner),
                Some(json!({"revision":revision,"status":status})),
            )
            .await;
        assert_eq!(result.status, StatusCode::OK, "{status}: {:?}", result.body);
        revision += 1;
        assert_eq!(result.body["revision"], revision);
    }
    let bad = app
        .call(
            Method::PATCH,
            &path,
            Some(&owner),
            Some(json!({"revision":revision,"status":"closed"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let too_long = app
        .post(
            &format!("{path}/messages"),
            Some(&owner),
            json!({"visibility":"public","body":"x".repeat(4001)}),
        )
        .await;
    assert_eq!(too_long.status, StatusCode::BAD_REQUEST);
    let detail = app.get(&path, &owner).await;
    assert_eq!(detail.body["ticket"]["reopened_count"], 1);
    assert!(detail.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "reopened"));
}

#[tokio::test]
async fn ticket_audit_records_exclude_message_bodies_and_phone_numbers() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (tenant, owner, mut payload) = fixture(&app).await;
    let (_, technician) = member(&app, &owner, "technician").await;
    let me = app.get("/api/auth/me", &owner).await;
    let actor: uuid::Uuid = me.body["user_id"].as_str().unwrap().parse().unwrap();
    let initial = "audit-initial-secret 0712345678";
    let public = "audit-public-secret 0723456789";
    let private = "audit-private-secret 0734567890";
    payload["message"] = json!(initial);
    let created = app.post("/api/tickets", Some(&owner), payload).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap();
    let path = format!("/api/tickets/{id}");
    for (visibility, body) in [("public", public), ("internal", private)] {
        let reply = app
            .post(
                &format!("{path}/messages"),
                Some(&owner),
                json!({"visibility":visibility,"body":body}),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    }
    let updated = app
        .call(
            Method::PATCH,
            &path,
            Some(&owner),
            Some(json!({"revision":3,"status":"in_progress"})),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{:?}", updated.body);
    let assigned = app
        .post(
            &format!("{path}/assign"),
            Some(&owner),
            json!({"revision":4,"assignee_user_id":technician}),
        )
        .await;
    assert_eq!(assigned.status, StatusCode::OK, "{:?}", assigned.body);
    let mut tx = isp_api::db::begin_scoped(
        &app.app_pool,
        &isp_api::db::Scope {
            tenant_id: Some(tenant),
            user_id: Some(actor),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let records: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM isp.audit_log a WHERE tenant_id=$1 AND target_type='ticket' AND target_id=$2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(records.len(), 5);
    for action in [
        "ticket.created",
        "ticket.replied",
        "ticket.note_added",
        "ticket.status_changed",
        "ticket.assigned",
    ] {
        let matching: Vec<_> = records.iter().filter(|r| r["action"] == action).collect();
        assert_eq!(matching.len(), 1, "{action}");
        assert_eq!(matching[0]["actor_user_id"], json!(actor));
        assert_eq!(matching[0]["tenant_id"], json!(tenant));
        assert_eq!(matching[0]["outcome"], "success");
    }
    let serialized = json!(records).to_string();
    for secret in [
        "audit-initial-secret",
        "audit-public-secret",
        "audit-private-secret",
        "0712345678",
        "0723456789",
        "0734567890",
        "+254712345678",
        "+254723456789",
        "+254734567890",
    ] {
        assert!(!serialized.contains(secret), "audit leaked {secret}");
    }
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn ticket_message_cap_counts_public_and_internal_messages() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (tenant, owner, payload) = fixture(&app).await;
    let me = app.get("/api/auth/me", &owner).await;
    let actor: uuid::Uuid = me.body["user_id"].as_str().unwrap().parse().unwrap();
    let created = app.post("/api/tickets", Some(&owner), payload).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id: uuid::Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/api/tickets/{id}");
    let mut tx = isp_api::db::begin_scoped(
        &app.app_pool,
        &isp_api::db::Scope {
            tenant_id: Some(tenant),
            user_id: Some(actor),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Initial message plus 498 fixture messages leaves exactly one slot.
    sqlx::query("INSERT INTO isp.ticket_messages(tenant_id,ticket_id,author_kind,author_user_id,visibility,body) SELECT $1,$2,'staff',$3,CASE WHEN n%2=0 THEN 'internal' ELSE 'public' END,'fixture message' FROM generate_series(1,498) n")
        .bind(tenant)
        .bind(id)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let last = app
        .post(
            &format!("{path}/messages"),
            Some(&owner),
            json!({"visibility":"internal","body":"last allowed message"}),
        )
        .await;
    assert_eq!(last.status, StatusCode::CREATED, "{:?}", last.body);
    let before = app.get(&path, &owner).await;
    assert_eq!(before.status, StatusCode::OK);
    assert_eq!(before.body["messages"].as_array().unwrap().len(), 500);
    for visibility in ["public", "internal"] {
        let denied = app
            .post(
                &format!("{path}/messages"),
                Some(&owner),
                json!({"visibility":visibility,"body":"must not persist"}),
            )
            .await;
        assert_eq!(denied.status, StatusCode::CONFLICT, "{:?}", denied.body);
    }
    let after = app.get(&path, &owner).await;
    assert_eq!(after.status, StatusCode::OK);
    assert_eq!(after.body, before.body);
}
