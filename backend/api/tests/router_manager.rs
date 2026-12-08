//! HTTP, RLS and write-only credentials against a disposable TLS mock.
#![allow(clippy::unwrap_used)]

mod common;
#[path = "../../routeros/tests/mock/mod.rs"]
mod mock;

use axum::http::{Method, StatusCode};
use common::{setup, unique, PASSWORD as ACCOUNT_PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use isp_api::router_manager::MockTarget;
use mock::{test_tls_config, MockOptions, MockRouter, ReadFault, PASSWORD, USER};
use serde_json::json;
use std::io::{self, Write};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const PIN: &str = include_str!("../../routeros/tests/tls/router.sha256");

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn tenant_scoped_read_manager_and_redaction() {
    let Some(mut app) = setup().await else {
        return;
    };
    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _logs = tracing::subscriber::set_default(subscriber);
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let (other_tenant, other_owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let other = app.owner_session(&other_owner).await;
    let created = app
        .post(
            "/api/routers",
            Some(&cookie),
            json!({
                "metadata":{"name":"Read lab"},
                "connection":{
                    "management_ip":"10.0.0.8","tls_fingerprint":PIN.trim(),
                    "username":USER,"password":PASSWORD
                }
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let router: Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/api/routers/{router}");
    let observation = format!("{path}/observation");
    let health = format!("{path}/health");
    let test = format!("{path}/test-connection");
    assert_eq!(
        app.get(&observation, &cookie).await.body,
        serde_json::Value::Null
    );
    assert_eq!(app.get(&health, &cookie).await.body["healthy"], false);
    assert_eq!(
        app.get(&observation, &other).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(app.get(&health, &other).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.post(&test, Some(&other), json!({})).await.status,
        StatusCode::NOT_FOUND
    );

    let tech = format!("{}@isp.test", unique("read-tech"));
    let admin = format!("{}@isp.test", unique("read-admin"));
    app.invite_member(&cookie, &tech, "technician").await;
    app.invite_member(&cookie, &admin, "admin").await;
    let tech = app.login(&tech, ACCOUNT_PASSWORD).await.cookie().unwrap();
    let admin = app.login(&admin, ACCOUNT_PASSWORD).await.cookie().unwrap();
    assert_eq!(app.get(&observation, &tech).await.status, StatusCode::OK);
    assert_eq!(
        app.post(&test, Some(&tech), json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post(&test, Some(&admin), json!({})).await.error(),
        "mfa_setup_required"
    );

    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        ..MockOptions::default()
    })
    .await;
    app.state.router_mock = MockTarget::new(tenant, router, mock.address);
    app.router = isp_api::app(app.state.clone());
    let result = app.post(&test, Some(&cookie), json!({})).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.body);
    assert_eq!(result.body["result"], "ok");
    assert_eq!(result.body["healthy"], true);
    assert_eq!(app.get(&health, &cookie).await.body["healthy"], true);
    assert_eq!(
        app.post(&test, Some(&cookie), json!({})).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        mock.stats.unexpected_read_commands.load(Ordering::SeqCst),
        0
    );
    assert_eq!(mock.stats.logins.load(Ordering::SeqCst), 1);

    let mut foreign = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(other_tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let visible: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.router_observations WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&mut *foreign)
    .await
    .unwrap();
    assert_eq!(visible, 0);
    foreign.rollback().await.unwrap();

    // Age the record in a disposable database; no actual wait or live I/O.
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE isp.router_observations SET captured_at=captured_at-interval '10 minutes', \
         expires_at=expires_at-interval '10 minutes' WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(app.get(&health, &cookie).await.body["healthy"], false);
    assert_eq!(app.get(&health, &cookie).await.body["fresh"], false);

    let hostile = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        read_fault: ReadFault::SecretEcho,
        ..MockOptions::default()
    })
    .await;
    app.state.router_mock = MockTarget::new(tenant, router, hostile.address);
    app.router = isp_api::app(app.state.clone());
    let failure = app.post(&test, Some(&cookie), json!({})).await;
    assert_eq!(failure.status, StatusCode::OK);
    assert_eq!(failure.body["complete"], false);
    assert_eq!(failure.body["healthy"], false);
    assert_eq!(failure.body["result"], "invalid_reply");
    assert_eq!(app.get(&health, &cookie).await.body["healthy"], false);

    let rotate = app
        .call(
            Method::PUT,
            &format!("{path}/credentials"),
            Some(&cookie),
            Some(json!({
                "revision":1,
                "connection":{
                    "management_ip":"10.0.0.8","tls_fingerprint":PIN.trim(),
                    "username":USER,"password":"rotation-only-canary"
                }
            })),
        )
        .await;
    assert_eq!(rotate.status, StatusCode::OK);
    let get = app.get(&observation, &cookie).await;
    assert_eq!(get.body["fresh"], false);
    let audit = app.get("/api/audit", &cookie).await.body.to_string();
    assert!(audit.contains("routers.test_connection"));
    assert!(audit.contains("routers.credentials_rotate"));
    for response in [result.body, failure.body, get.body] {
        let rendered = response.to_string();
        assert!(!rendered.contains(PASSWORD));
        assert!(!rendered.contains(USER));
        assert!(!rendered.contains("10.0.0.8"));
        assert!(!rendered.contains("127.0.0.1"));
        assert!(!rendered.contains("rotation-only-canary"));
    }
    for response in [created.body, rotate.body] {
        let rendered = response.to_string();
        assert!(!rendered.contains(PASSWORD));
        assert!(!rendered.contains(USER));
        assert!(!rendered.contains("rotation-only-canary"));
    }
    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    for secret in [PASSWORD, USER, "rotation-only-canary"] {
        assert!(!logs.contains(secret));
        assert!(!audit.contains(secret));
    }
}
