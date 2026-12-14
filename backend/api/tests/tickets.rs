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

#[tokio::test]
async fn list_filters_sort_summary_and_internal_search() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (_, owner, mut payload) = fixture(&app).await;
    let (viewer, _) = member(&app, &owner, "viewer").await;
    let me = app.get("/api/auth/me", &owner).await;
    let actor = me.body["user_id"].as_str().unwrap();
    let router = app
        .post(
            "/api/routers",
            Some(&owner),
            json!({"metadata":{"name":"Synthetic router","site":"Test"},"connection":{"management_ip":"10.99.0.1","tls_fingerprint":"a".repeat(64),"username":"fixture","password":"fixture-only"}}),
        )
        .await;
    assert_eq!(router.status, StatusCode::CREATED, "{:?}", router.body);
    payload["router_id"] = router.body["id"].clone();
    payload["priority"] = json!("urgent");
    let first = app
        .post("/api/tickets", Some(&owner), payload.clone())
        .await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    let first_id = first.body["id"].as_str().unwrap();
    let path = format!("/api/tickets/{first_id}");
    let categories = app.get("/api/tickets/categories", &owner).await;
    let category = categories.body[1]["id"].clone();
    let customer = app
        .post(
            "/api/customers",
            Some(&owner),
            json!({"name":"Second customer","phone":"0798765432"}),
        )
        .await;
    assert_eq!(customer.status, StatusCode::CREATED);
    let second = app
        .post(
            "/api/tickets",
            Some(&owner),
            json!({"subject":"Second issue","category_id":category,"customer_id":customer.body["id"],"priority":"low","message":"Second message"}),
        )
        .await;
    assert_eq!(second.status, StatusCode::CREATED, "{:?}", second.body);
    let second_id = second.body["id"].as_str().unwrap();
    let assign = app
        .post(
            &format!("{path}/assign"),
            Some(&owner),
            json!({"revision":1,"assignee_user_id":actor}),
        )
        .await;
    assert_eq!(assign.status, StatusCode::OK, "{:?}", assign.body);
    let change = app
        .call(
            Method::PATCH,
            &path,
            Some(&owner),
            Some(json!({"revision":2,"status":"in_progress"})),
        )
        .await;
    assert_eq!(change.status, StatusCode::OK, "{:?}", change.body);
    let note = app
        .post(
            &format!("{path}/messages"),
            Some(&owner),
            json!({"visibility":"internal","body":"unsearchable-private-marker"}),
        )
        .await;
    assert_eq!(note.status, StatusCode::CREATED);
    for (query, expected) in [
        ("status=in_progress".to_owned(), first_id),
        ("status=open".to_owned(), second_id),
        ("priority=urgent".to_owned(), first_id),
        ("priority=low".to_owned(), second_id),
        (
            format!("category={}", category.as_str().unwrap()),
            second_id,
        ),
        ("assignee=me".to_owned(), first_id),
        ("assignee=unassigned".to_owned(), second_id),
        (format!("assignee={actor}"), first_id),
        (
            format!("customer_id={}", payload["customer_id"].as_str().unwrap()),
            first_id,
        ),
        (
            format!("router_id={}", router.body["id"].as_str().unwrap()),
            first_id,
        ),
    ] {
        let reply = app.get(&format!("/api/tickets?{query}"), &owner).await;
        assert_eq!(reply.status, StatusCode::OK, "{query}");
        assert_eq!(reply.body["total"], 1, "{query}");
        assert_eq!(reply.body["items"][0]["id"], expected, "{query}");
    }
    for (query, expected) in [
        ("source=staff", 2),
        ("source=portal", 0),
        ("source=system", 0),
        ("status=closed", 0),
        ("overdue=false", 2),
    ] {
        let reply = app.get(&format!("/api/tickets?{query}"), &owner).await;
        assert_eq!(reply.status, StatusCode::OK, "{query}");
        assert_eq!(reply.body["total"], expected, "{query}");
    }
    for (sort, expected) in [
        ("created", second_id),
        ("updated", first_id),
        ("priority", first_id),
    ] {
        let reply = app.get(&format!("/api/tickets?sort={sort}"), &owner).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body["items"][0]["id"], expected, "{sort}");
    }
    // SLA filters work now: nothing here is late yet, and due order is accepted.
    let late = app.get("/api/tickets?overdue=true", &owner).await;
    assert_eq!(late.status, StatusCode::OK);
    assert_eq!(late.body["total"], 0);
    assert_eq!(
        app.get("/api/tickets?sort=due", &owner).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/tickets?sort=invalid", &owner).await.status,
        StatusCode::BAD_REQUEST
    );
    let summary = app.get("/api/tickets/summary", &owner).await;
    assert_eq!(summary.status, StatusCode::OK);
    assert_eq!(summary.body["by_status"]["open"], 1);
    assert_eq!(summary.body["by_status"]["in_progress"], 1);
    assert_eq!(summary.body["by_priority"]["urgent"], 1);
    assert_eq!(summary.body["by_priority"]["low"], 1);
    assert_eq!(summary.body["by_assignee"][actor], 1);
    assert_eq!(summary.body["by_assignee"]["unassigned"], 1);
    assert_eq!(summary.body["overdue"], 0);
    assert_eq!(summary.body["sla_available"], true);
    for cookie in [&owner, &viewer] {
        let result = app
            .get("/api/tickets?search=unsearchable-private-marker", cookie)
            .await;
        assert_eq!(result.status, StatusCode::OK);
        assert_eq!(result.body["total"], 0);
    }
    let detail = app.get(&path, &viewer).await;
    assert_eq!(detail.status, StatusCode::OK);
    assert!(!detail
        .body
        .to_string()
        .contains("unsearchable-private-marker"));
    assert!(!detail.body.to_string().contains("note_added"));
}

#[tokio::test]
async fn reopening_real_closed_timestamps_inside_and_outside_window() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (tenant, owner, payload) = fixture(&app).await;
    let me = app.get("/api/auth/me", &owner).await;
    let actor: uuid::Uuid = me.body["user_id"].as_str().unwrap().parse().unwrap();
    for (age, expected) in [(29_i32, StatusCode::OK), (31_i32, StatusCode::BAD_REQUEST)] {
        let created = app
            .post("/api/tickets", Some(&owner), payload.clone())
            .await;
        assert_eq!(created.status, StatusCode::CREATED);
        let id: uuid::Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
        let path = format!("/api/tickets/{id}");
        for (revision, status) in [(1, "resolved"), (2, "closed")] {
            let reply = app
                .call(
                    Method::PATCH,
                    &path,
                    Some(&owner),
                    Some(json!({"revision":revision,"status":status})),
                )
                .await;
            assert_eq!(reply.status, StatusCode::OK);
        }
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
        sqlx::query("UPDATE isp.tickets SET resolved_at=now()-make_interval(days=>$3),closed_at=now()-make_interval(days=>$3) WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .bind(age)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let before = app.get(&path, &owner).await;
        let result = app
            .call(
                Method::PATCH,
                &path,
                Some(&owner),
                Some(json!({"revision":3,"status":"open"})),
            )
            .await;
        assert_eq!(result.status, expected, "{age}: {:?}", result.body);
        if age == 29 {
            assert_eq!(result.body["reopened_count"], 1);
            assert!(result.body["closed_at"].is_null());
            assert!(result.body["resolved_at"].is_null());
        } else {
            assert_eq!(app.get(&path, &owner).await.body, before.body);
        }
    }
}

#[tokio::test]
async fn authorization_matrix_every_role_and_operation() {
    let Some(app) = common::setup().await else {
        return;
    };
    let (tenant, owner, payload) = fixture(&app).await;
    let categories = app.get("/api/tickets/categories", &owner).await;
    let alternate: uuid::Uuid = categories.body[1]["id"].as_str().unwrap().parse().unwrap();
    let category: uuid::Uuid = payload["category_id"].as_str().unwrap().parse().unwrap();
    for role in [
        "owner",
        "admin",
        "support",
        "technician",
        "finance",
        "viewer",
    ] {
        let (cookie, user) = if role == "owner" {
            let me = app.get("/api/auth/me", &owner).await;
            (
                owner.clone(),
                me.body["user_id"]
                    .as_str()
                    .unwrap()
                    .parse::<uuid::Uuid>()
                    .unwrap(),
            )
        } else {
            member(&app, &owner, role).await
        };
        let manage = matches!(role, "owner" | "admin" | "support");
        let write = manage || role == "technician";
        let settings = matches!(role, "owner" | "admin");
        // Separate customer per role avoids interference from the open-ticket cap.
        let customer = app
            .post(
                "/api/customers",
                Some(&owner),
                json!({"name":format!("Matrix {role}"),"phone":format!("07{:08}", 10000000 + user.as_u128()%80000000)}),
            )
            .await;
        assert_eq!(customer.status, StatusCode::CREATED);
        let mut input = payload.clone();
        input["customer_id"] = customer.body["id"].clone();
        let attempted = app.post("/api/tickets", Some(&cookie), input.clone()).await;
        assert_eq!(
            attempted.status,
            if manage {
                StatusCode::CREATED
            } else {
                StatusCode::FORBIDDEN
            },
            "{role} create"
        );
        let created = app.post("/api/tickets", Some(&owner), input).await;
        assert_eq!(created.status, StatusCode::CREATED);
        let id: uuid::Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
        let path = format!("/api/tickets/{id}");
        let assigned = app
            .post(
                &format!("{path}/assign"),
                Some(&owner),
                json!({"revision":1,"assignee_user_id":user}),
            )
            .await;
        assert_eq!(assigned.status, StatusCode::OK);
        let scope = isp_api::db::Scope {
            tenant_id: Some(tenant),
            user_id: Some(user),
            ..Default::default()
        };
        for (statement, allowed) in [
            ("INSERT INTO isp.tickets(tenant_id,number,subject,category_id,created_by_user_id) VALUES ($1,999999,'direct matrix',$2,$3)", manage),
            ("INSERT INTO isp.ticket_messages(tenant_id,ticket_id,author_kind,author_user_id,visibility,body) VALUES ($1,$2,'staff',$3,'public','direct public')", write),
            ("INSERT INTO isp.ticket_messages(tenant_id,ticket_id,author_kind,author_user_id,visibility,body) VALUES ($1,$2,'staff',$3,'internal','direct internal')", write),
            ("UPDATE isp.tickets SET status='in_progress' WHERE tenant_id=$1 AND id=$2 AND $3::uuid IS NOT NULL", write),
            ("UPDATE isp.tickets SET priority='high' WHERE tenant_id=$1 AND id=$2 AND $3::uuid IS NOT NULL", manage),
            ("UPDATE isp.tickets SET category_id=$3 WHERE tenant_id=$1 AND id=$2", manage),
            ("UPDATE isp.tickets SET assignee_user_id=NULL WHERE tenant_id=$1 AND id=$2 AND $3::uuid IS NOT NULL", manage),
            ("UPDATE isp.ticket_categories SET sort_order=99 WHERE tenant_id=$1 AND id=$2 AND $3::uuid IS NOT NULL", settings),
        ] {
            let mut tx = isp_api::db::begin_scoped(&app.app_pool, &scope).await.unwrap();
            let target = if statement.contains("INSERT INTO isp.tickets") || statement.contains("UPDATE isp.ticket_categories") { category } else { id };
            let argument = if statement.contains("SET category_id") { alternate } else { user };
            let outcome = sqlx::query(statement).bind(tenant).bind(target).bind(argument).execute(&mut *tx).await;
            assert_eq!(outcome.map(|r| r.rows_affected()==1).unwrap_or(false), allowed, "{role}: {statement}");
            tx.rollback().await.unwrap();
        }
        assert_eq!(app.get(&path, &cookie).await.status, StatusCode::OK);
        let mut revision = 2;
        for visibility in ["public", "internal"] {
            let result = app
                .post(
                    &format!("{path}/messages"),
                    Some(&cookie),
                    json!({"visibility":visibility,"body":"matrix reply"}),
                )
                .await;
            assert_eq!(
                result.status,
                if write {
                    StatusCode::CREATED
                } else {
                    StatusCode::FORBIDDEN
                },
                "{role} {visibility}"
            );
            if write {
                revision += 1;
            }
        }
        for (field, value, allowed) in [
            ("status", json!("in_progress"), write),
            ("priority", json!("high"), manage),
            ("category_id", json!(alternate), manage),
        ] {
            let mut body = json!({"revision":revision});
            body[field] = value;
            let result = app
                .call(Method::PATCH, &path, Some(&cookie), Some(body))
                .await;
            assert_eq!(
                result.status,
                if allowed {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "{role} {field}"
            );
            if allowed {
                revision += 1;
            }
        }
        let assign = app
            .post(
                &format!("{path}/assign"),
                Some(&cookie),
                json!({"revision":revision,"assignee_user_id":null}),
            )
            .await;
        assert_eq!(
            assign.status,
            if manage {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            "{role} assign"
        );
        let setting = app.call(Method::PUT, "/api/tickets/categories", Some(&cookie), Some(json!({"name":format!("Matrix {role}"),"active":true,"default_priority":"normal","sort_order":10}))).await;
        assert_eq!(
            setting.status,
            if settings {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            },
            "{role} settings"
        );
    }
}
