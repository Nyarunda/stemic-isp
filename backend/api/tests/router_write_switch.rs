//! The router write switch: off by default, owner-only with MFA, never on for a retired router, and the server-wide
//! switch (off in tests) overrides everything. Nothing here dials a router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{setup, unique, PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use isp_api::routes::router_writes;
use serde_json::{json, Value};
use uuid::Uuid;

fn registration(name: &str, ip: &str) -> Value {
    json!({
        "metadata": {"name": name, "site": "Lab"},
        "connection": {
            "management_ip": ip, "api_port": 8729,
            "tls_fingerprint": "ab".repeat(32),
            "username": "lab-reader", "password": "test-only router password"
        }
    })
}

#[tokio::test]
async fn the_switch_is_off_owner_only_audited_and_the_server_switch_overrides_it() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let other = app.owner_session(&other_email).await;
    let made = app
        .post(
            "/api/routers",
            Some(&owner),
            registration("Spare", "192.168.88.7"),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap().to_string();
    let path = format!("/api/routers/{id}/writes");

    // Off by default, everywhere.
    let start = app.get(&path, &owner).await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    assert_eq!(
        start.body,
        json!({"router_enabled": false, "server_enabled": false, "allowed": false})
    );

    // Staff without the permission cannot change it, and another ISP cannot see the router.
    let admin_email = format!("{}@isp.test", unique("admin"));
    app.invite_member(&owner, &admin_email, "admin").await;
    let admin = app.login(&admin_email, PASSWORD).await.cookie().unwrap();
    let denied = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&admin),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&path, &other).await.status, StatusCode::NOT_FOUND);
    let foreign = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&other),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    // The owner turns the router's switch on. The server-wide switch is still off, so nothing is allowed.
    let on = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&owner),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.body);
    assert_eq!(
        on.body,
        json!({"router_enabled": true, "server_enabled": false, "allowed": false})
    );
    let router_id: Uuid = id.parse().unwrap();
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    assert!(
        !router_writes::allowed(&app.state, &mut tx, tenant, router_id)
            .await
            .unwrap()
    );
    drop(tx);

    // Unknown fields are refused; turning it off works and is idempotent.
    let junk = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&owner),
            Some(json!({"enabled": true, "extra": 1})),
        )
        .await;
    assert!(junk.status.is_client_error());
    for _ in 0..2 {
        let off = app
            .call(
                axum::http::Method::PUT,
                &path,
                Some(&owner),
                Some(json!({"enabled": false})),
            )
            .await;
        assert_eq!(off.status, StatusCode::OK);
        assert_eq!(off.body["router_enabled"], false);
    }

    // Audit holds the router and the new state, nothing else.
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, coalesce(details, '{}'::jsonb) FROM isp.audit_log \
          WHERE tenant_id = $1 AND action LIKE 'routers.writes.%' ORDER BY occurred_at, id",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        [
            "routers.writes.enable",
            "routers.writes.disable",
            "routers.writes.disable"
        ]
    );
    assert!(rows
        .iter()
        .all(|r| !r.1.to_string().contains("password") && !r.1.to_string().contains("192.168")));
}

#[tokio::test]
async fn a_retired_router_cannot_be_switched_on_and_is_never_allowed() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let made = app
        .post(
            "/api/routers",
            Some(&owner),
            registration("Old", "192.168.88.9"),
        )
        .await;
    let id = made.body["id"].as_str().unwrap().to_string();
    let path = format!("/api/routers/{id}/writes");
    let on = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&owner),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(on.status, StatusCode::OK);
    let retired = app
        .post(
            &format!("/api/routers/{id}/retire"),
            Some(&owner),
            json!({"revision": made.body["revision"]}),
        )
        .await;
    assert_eq!(retired.status, StatusCode::OK, "{:?}", retired.body);
    // Turning it on again is refused; turning it off is still allowed.
    let again = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&owner),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    let off = app
        .call(
            axum::http::Method::PUT,
            &path,
            Some(&owner),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(off.status, StatusCode::OK);
    assert_eq!(
        app.get(
            "/api/routers/00000000-0000-0000-0000-000000000000/writes",
            &owner
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
}
