//! Desired-state peer lifecycle, no real networking.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use uuid::Uuid;

use common::{setup, unique, PASSWORD};

fn key() -> String {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    STANDARD.encode(bytes)
}

async fn register(app: &common::TestApp, cookie: &str) -> String {
    let reply = app
        .post(
            "/api/routers",
            Some(cookie),
            json!({
                "metadata": {"name": unique("router")},
                "connection": {"management_ip":"10.10.0.2","api_port":8729,
                    "tls_fingerprint":"ab".repeat(32),"username":"reader","password":"test-only"}
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    format!(
        "/api/routers/{}/wireguard",
        reply.body["id"].as_str().unwrap()
    )
}

#[tokio::test]
async fn peer_lifecycle_is_atomic_and_isolated() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (_, owner) = app.create_isp(&platform).await;
    let (_, other_owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let other = app.owner_session(&other_owner).await;
    let a = register(&app, &cookie).await;
    let b = register(&app, &other).await;
    let initial = app.get(&a, &cookie).await;
    assert_eq!(initial.body["desired_peer"], Value::Null);
    assert_eq!(initial.body["applied"], false);
    assert_eq!(app.get(&a, &other).await.status, StatusCode::NOT_FOUND);
    let first_key = key();
    let created = app
        .post(
            &a,
            Some(&cookie),
            json!({"public_key":first_key,"expected_peer_id":null}),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let first = &created.body["desired_peer"];
    let first_id = first["id"].as_str().unwrap();
    let first_ip = first["tunnel_ip"].as_str().unwrap();
    assert!(first_ip.starts_with("100.96."));
    assert_eq!(created.body["applied"], false);

    let duplicate = app
        .post(
            &b,
            Some(&other),
            json!({"public_key":first_key,"expected_peer_id":null}),
        )
        .await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);
    assert_eq!(duplicate.body["message"], "this key cannot be used");
    // CI uses a dedicated database. This is its only test allocating peers,
    // so the rejected duplicate must not consume the next address.
    let other_key = key();
    let second = app
        .post(
            &b,
            Some(&other),
            json!({"public_key":other_key,"expected_peer_id":null}),
        )
        .await;
    assert_eq!(second.status, StatusCode::CREATED, "{:?}", second.body);
    let first_address: std::net::Ipv4Addr = first_ip.parse().unwrap();
    let second_address: std::net::Ipv4Addr = second.body["desired_peer"]["tunnel_ip"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(u32::from(second_address), u32::from(first_address) + 1);

    let invalid_rotation = app
        .post(
            &a,
            Some(&cookie),
            json!({"public_key":other_key,"expected_peer_id":first_id}),
        )
        .await;
    assert_eq!(invalid_rotation.status, StatusCode::CONFLICT);
    assert_eq!(invalid_rotation.body["message"], "this key cannot be used");
    assert_eq!(
        app.get(&a, &cookie).await.body["desired_peer"]["id"],
        first_id
    );
    let stale = app
        .post(
            &a,
            Some(&cookie),
            json!({"public_key":key(),"expected_peer_id":null}),
        )
        .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let (one, two) = tokio::join!(
        app.post(
            &a,
            Some(&cookie),
            json!({"public_key":key(),"expected_peer_id":first_id})
        ),
        app.post(
            &a,
            Some(&cookie),
            json!({"public_key":key(),"expected_peer_id":first_id})
        )
    );
    assert_eq!(
        [one.status, two.status]
            .iter()
            .filter(|s| **s == StatusCode::CREATED)
            .count(),
        1
    );
    assert_eq!(
        [one.status, two.status]
            .iter()
            .filter(|s| **s == StatusCode::CONFLICT)
            .count(),
        1
    );
    let current = app.get(&a, &cookie).await;
    let current_id = current.body["desired_peer"]["id"].as_str().unwrap();
    assert_ne!(current_id, first_id);
    assert_ne!(current.body["desired_peer"]["tunnel_ip"], first_ip);
    let revoke = format!("{a}/revoke");
    assert_eq!(
        app.post(
            &revoke,
            Some(&other),
            json!({"expected_peer_id":current_id})
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.post(&revoke, Some(&cookie), json!({"expected_peer_id":first_id}))
            .await
            .status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.post(
            &revoke,
            Some(&cookie),
            json!({"expected_peer_id":current_id})
        )
        .await
        .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(app.get(&a, &cookie).await.body["desired_peer"], Value::Null);

    let second_id = second.body["desired_peer"]["id"].as_str().unwrap();
    assert_eq!(
        app.post(
            &format!("{b}/revoke"),
            Some(&other),
            json!({"expected_peer_id":second_id}),
        )
        .await
        .status,
        StatusCode::NO_CONTENT
    );
    // Distinct tenants can provision concurrently; neither allocation is lost.
    let (last, parallel) = tokio::join!(
        app.post(
            &a,
            Some(&cookie),
            json!({"public_key":key(),"expected_peer_id":null}),
        ),
        app.post(
            &b,
            Some(&other),
            json!({"public_key":key(),"expected_peer_id":null}),
        )
    );
    assert_eq!(last.status, StatusCode::CREATED, "{:?}", last.body);
    assert_eq!(parallel.status, StatusCode::CREATED, "{:?}", parallel.body);
    assert_ne!(
        last.body["desired_peer"]["tunnel_ip"],
        parallel.body["desired_peer"]["tunnel_ip"]
    );

    // Only this test allocates peer addresses in the dedicated CI database.
    // Restore the counter before asserting so a failed assertion cannot
    // leave the test database exhausted.
    let saved: i32 =
        sqlx::query_scalar("SELECT next_offset FROM isp.wireguard_allocator WHERE singleton")
            .fetch_one(&app.migrator_pool)
            .await
            .unwrap();
    sqlx::query("UPDATE isp.wireguard_allocator SET next_offset=65535 WHERE singleton")
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    let parallel_id = parallel.body["desired_peer"]["id"].as_str().unwrap();
    let exhausted = app
        .post(
            &b,
            Some(&other),
            json!({"public_key":key(),"expected_peer_id":parallel_id}),
        )
        .await;
    sqlx::query("UPDATE isp.wireguard_allocator SET next_offset=$1 WHERE singleton")
        .bind(saved)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    assert_eq!(exhausted.status, StatusCode::CONFLICT);
    assert_eq!(
        exhausted.body["message"],
        "tunnel address pool exhausted; contact platform administrator"
    );
    assert_eq!(
        app.get(&b, &other).await.body["desired_peer"]["id"],
        parallel_id
    );
    let retire = format!("{}/retire", a.trim_end_matches("/wireguard"));
    assert_eq!(
        app.post(&retire, Some(&cookie), json!({"revision":1}))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(app.get(&a, &cookie).await.body["desired_peer"], Value::Null);
    assert_eq!(
        app.post(
            &a,
            Some(&cookie),
            json!({"public_key":key(),"expected_peer_id":null})
        )
        .await
        .status,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn peer_changes_require_mfa_and_network_permissions() {
    let Some(app) = setup().await else { return };
    let platform = app.platform_session().await;
    let (_, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let path = register(&app, &cookie).await;
    let tech = format!("{}@isp.test", unique("tech"));
    let admin = format!("{}@isp.test", unique("admin"));
    app.invite_member(&cookie, &tech, "technician").await;
    app.invite_member(&cookie, &admin, "admin").await;
    let tech = app.login(&tech, PASSWORD).await.cookie().unwrap();
    let admin = app.login(&admin, PASSWORD).await.cookie().unwrap();
    assert_eq!(app.get(&path, &tech).await.status, StatusCode::OK);
    let body = json!({"public_key":key(),"expected_peer_id":null});
    assert_eq!(
        app.post(&path, Some(&tech), body.clone()).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post(&path, Some(&admin), body).await.error(),
        "mfa_setup_required"
    );
    assert_eq!(
        app.post(
            &path,
            Some(&cookie),
            json!({"public_key":"invalid","expected_peer_id":null})
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
}
