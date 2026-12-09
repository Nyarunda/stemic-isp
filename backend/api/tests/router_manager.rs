//! HTTP, RLS and write-only credentials against a disposable TLS mock.
#![allow(clippy::unwrap_used)]

mod common;
#[path = "../../routeros/tests/mock/mod.rs"]
mod mock;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{setup, unique, TestApp, ORIGIN, PASSWORD as ACCOUNT_PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use isp_api::router_manager::MockTarget;
use mock::{test_tls_config, MockOptions, MockRouter, ReadFault, PASSWORD, USER};
use serde_json::json;
use std::io::{self, Write};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;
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
    assert_eq!(app.get(&health, &cookie).await.body["status"], "unknown");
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
    assert_eq!(
        result.body["last_good"]["observation_id"],
        result.body["observation_id"]
    );
    assert_eq!(app.get(&health, &cookie).await.body["healthy"], true);
    assert_eq!(app.get(&health, &cookie).await.body["status"], "healthy");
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
    assert_eq!(
        failure.body["last_good"]["observation_id"],
        result.body["observation_id"]
    );
    assert_eq!(
        failure.body["last_good"]["cpu_percent"],
        result.body["cpu_percent"]
    );
    assert_eq!(failure.body["last_good"]["fresh"], true);
    assert_eq!(failure.body["last_good"]["healthy"], false);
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

async fn registered_router(app: &TestApp, cookie: &str) -> Uuid {
    let created = app
        .post(
            "/api/routers",
            Some(cookie),
            json!({
                "metadata":{"name":"Lease lab"},
                "connection":{
                    "management_ip":"10.0.0.8","tls_fingerprint":PIN.trim(),
                    "username":USER,"password":PASSWORD
                }
            }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    created.body["id"].as_str().unwrap().parse().unwrap()
}

fn start_read(app: &TestApp, cookie: &str, router: Uuid) -> tokio::task::JoinHandle<StatusCode> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/routers/{router}/test-connection"))
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())
        .unwrap();
    let api = app.router.clone();
    tokio::spawn(async move { api.oneshot(request).await.unwrap().status() })
}

async fn wait_for_read(mock: &MockRouter) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while mock.stats.commands.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("mock resource read started");
}

#[tokio::test]
async fn edits_and_rotation_finish_during_io_and_stale_success_is_discarded() {
    let Some(mut app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let path = format!("/api/routers/{router}");
    let gate = Arc::new(tokio::sync::Notify::new());
    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        resource_gate: Some(gate.clone()),
        ..MockOptions::default()
    })
    .await;
    app.state.router_mock = MockTarget::new(tenant, router, mock.address);
    app.router = isp_api::app(app.state.clone());
    let task = start_read(&app, &cookie, router);
    wait_for_read(&mock).await;
    assert!(!task.is_finished());
    let edits = tokio::time::timeout(Duration::from_secs(2), async {
        let patch = app
            .call(
                Method::PATCH,
                &path,
                Some(&cookie),
                Some(json!({"revision":1,"metadata":{"name":"Edited","site":"Lab"}})),
            )
            .await;
        assert_eq!(patch.status, StatusCode::OK);
        let rotate = app
            .call(
                Method::PUT,
                &format!("{path}/credentials"),
                Some(&cookie),
                Some(json!({
                    "revision":2,
                    "connection":{
                        "management_ip":"10.0.0.8","tls_fingerprint":PIN.trim(),
                        "username":USER,"password":"new-write-only"
                    }
                })),
            )
            .await;
        assert_eq!(rotate.status, StatusCode::OK);
        assert_eq!(rotate.body["revision"], 3);
    })
    .await;
    gate.notify_one();
    edits.expect("PATCH and rotate must complete while mock I/O is blocked");
    assert_eq!(task.await.unwrap(), StatusCode::CONFLICT);
    // The mock sent a complete response (login and all three reads).
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 4);
    assert_eq!(
        app.get(&format!("{path}/observation"), &cookie).await.body,
        serde_json::Value::Null
    );
    assert_eq!(
        app.get(&format!("{path}/health"), &cookie).await.body["healthy"],
        false
    );
}

#[tokio::test]
async fn cancelled_claim_expires_and_cannot_consume_successor() {
    let Some(mut app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let path = format!("/api/routers/{router}");
    let gate = Arc::new(tokio::sync::Notify::new());
    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        resource_gate: Some(gate.clone()),
        ..MockOptions::default()
    })
    .await;
    app.state.router_mock = MockTarget::new(tenant, router, mock.address);
    app.router = isp_api::app(app.state.clone());
    let task = start_read(&app, &cookie, router);
    wait_for_read(&mock).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    gate.notify_one();
    assert_eq!(app.state.router_read_slots.available_permits(), 8);
    assert_eq!(
        app.post(&format!("{path}/test-connection"), Some(&cookie), json!({}))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );

    // Simulate passage of database time, preserving the exact 45 s lease
    // invariant. No cleanup call or process-local state is needed.
    let old: Uuid = sqlx::query_scalar(
        "UPDATE isp.router_read_claims SET claimed_at=claimed_at-interval '1 minute', \
         expires_at=expires_at-interval '1 minute' WHERE tenant_id=$1 AND router_id=$2 \
         RETURNING claim_id",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    let successor = Uuid::new_v4();
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let claimed: String = sqlx::query_scalar("SELECT isp.router_read_claim($1,$2)")
        .bind(router)
        .bind(successor)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(claimed, "claimed");
    tx.commit().await.unwrap();

    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    for (id, expected) in [(old, false), (successor, true), (successor, false)] {
        let finished: bool = sqlx::query_scalar("SELECT isp.router_read_finish($1,$2)")
            .bind(router)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(finished, expected);
    }
    tx.commit().await.unwrap();
    // Reclaim through the actual HTTP path, not only the SQL function.
    let next = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        ..MockOptions::default()
    })
    .await;
    app.state.router_mock = MockTarget::new(tenant, router, next.address);
    app.router = isp_api::app(app.state.clone());
    let result = app
        .post(&format!("{path}/test-connection"), Some(&cookie), json!({}))
        .await;
    assert_eq!(result.status, StatusCode::OK);
    assert_eq!(result.body["healthy"], true);
}

#[tokio::test]
async fn scheduled_mock_reads_share_leases_and_preserve_good_data() {
    use isp_api::router_manager::jobs::Scheduler;

    let Some(mut app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let (other_tenant, other_owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let other = app.owner_session(&other_owner).await;
    let router = registered_router(&app, &cookie).await;
    let other_router = registered_router(&app, &other).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        resource_gate: Some(gate.clone()),
        ..MockOptions::default()
    })
    .await;
    let peer = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        ..MockOptions::default()
    })
    .await;
    let target = MockTarget::new(tenant, router, mock.address).unwrap();
    let other_target = MockTarget::new(other_tenant, other_router, peer.address).unwrap();
    app.state.router_mock = Some(target.clone());
    app.router = isp_api::app(app.state.clone());
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![target.clone(), other_target.clone()],
    )
    .unwrap();
    scheduler.enroll().await.unwrap();
    scheduler.enroll().await.unwrap();
    let task = tokio::spawn(async move { scheduler.tick().await });
    wait_for_read(&mock).await;
    let path = format!("/api/routers/{router}");
    let manual = app
        .post(&format!("{path}/test-connection"), Some(&cookie), json!({}))
        .await;
    assert_eq!(manual.status, StatusCode::TOO_MANY_REQUESTS);
    gate.notify_one();
    let report = task.await.unwrap();
    assert_eq!(report.published, 2, "{report:?}");
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 4);
    assert_eq!(peer.stats.commands.load(Ordering::SeqCst), 4);
    let good = app.get(&format!("{path}/observation"), &cookie).await;
    assert_eq!(good.body["healthy"], true);
    assert_eq!(
        app.get(&format!("{path}/observation"), &other).await.status,
        StatusCode::NOT_FOUND
    );
    // A normal user scope cannot enumerate scheduler internals.
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.router_jobs")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(visible, 0);
    tx.rollback().await.unwrap();

    // Move only the scheduled due time and attempt cooldown in test DB.
    sqlx::query("UPDATE isp.router_jobs SET due_at=now()-interval '1 second' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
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
        "UPDATE isp.router_observations SET captured_at=captured_at-interval '3 minutes', \
         expires_at=expires_at-interval '3 minutes' WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let bad = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        read_fault: ReadFault::SecretEcho,
        ..MockOptions::default()
    })
    .await;
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![MockTarget::new(tenant, router, bad.address).unwrap()],
    )
    .unwrap();
    let report = scheduler.tick().await;
    assert_eq!(report.published, 1, "{report:?}");
    let failed = app.get(&format!("{path}/observation"), &cookie).await;
    assert_eq!(failed.body["healthy"], false);
    assert_eq!(
        failed.body["last_good"]["observation_id"],
        good.body["observation_id"]
    );
    assert_eq!(failed.body["result"], "invalid_reply");
    assert!(!failed.body.to_string().contains(PASSWORD));
    assert_eq!(scheduler.tick().await.skipped, 1);
    let retired = app
        .post(
            &format!("{path}/retire"),
            Some(&cookie),
            json!({"revision":1}),
        )
        .await;
    assert_eq!(retired.status, StatusCode::OK);
    assert_eq!(scheduler.tick().await.skipped, 1);
    let state: String =
        sqlx::query_scalar("SELECT state FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2")
            .bind(tenant)
            .bind(router)
            .fetch_one(&app.migrator_pool)
            .await
            .unwrap();
    assert_eq!(state, "cancelled");
}

async fn completion_contention_releases_claim(tenant_contention: bool) {
    use isp_api::router_manager::jobs::Scheduler;

    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        resource_gate: Some(gate.clone()),
        ..MockOptions::default()
    })
    .await;
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![MockTarget::new(tenant, router, mock.address).unwrap()],
    )
    .unwrap();
    scheduler.enroll().await.unwrap();
    let task = tokio::spawn(async move { scheduler.tick().await });
    wait_for_read(&mock).await;
    let mut guard = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    if tenant_contention {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,1937011369))")
            .bind(tenant.to_string())
            .execute(&mut *guard)
            .await
            .unwrap();
    } else {
        sqlx::query("SELECT id FROM isp.routers WHERE tenant_id=$1 AND id=$2 FOR UPDATE")
            .bind(tenant)
            .bind(router)
            .fetch_one(&mut *guard)
            .await
            .unwrap();
    }
    gate.notify_one();
    let report = tokio::time::timeout(Duration::from_secs(4), task)
        .await
        .expect("cleanup must not wait for the 45 s claim")
        .unwrap();
    assert_eq!(report.published, 0);
    assert_eq!(report.discarded + report.failed, 1);
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 4);
    let row: (String, i32, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT state,attempt_count,claim_id,due_at>clock_timestamp() FROM isp.router_jobs \
         WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert_eq!(row, ("retry_wait".into(), 1, None, true));
    let claims: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.router_read_claims WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert_eq!(claims, 0);
    guard.rollback().await.unwrap();
    assert_eq!(
        app.get(&format!("/api/routers/{router}/observation"), &cookie)
            .await
            .body,
        serde_json::Value::Null
    );
}

#[tokio::test]
async fn tenant_lock_contention_releases_scheduled_claim() {
    completion_contention_releases_claim(true).await;
}

#[tokio::test]
async fn router_row_contention_releases_scheduled_claim() {
    completion_contention_releases_claim(false).await;
}

#[tokio::test]
async fn operator_archive_is_scoped_and_prevents_automatic_reenrollment() {
    use isp_api::router_manager::jobs::Scheduler;

    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let (other_tenant, _) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        ..MockOptions::default()
    })
    .await;
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![MockTarget::new(tenant, router, mock.address).unwrap()],
    )
    .unwrap();
    scheduler.enroll().await.unwrap();
    let job: Uuid = sqlx::query_scalar(
        "SELECT job_id FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    let worker_scope = Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    };
    let mut worker = begin_scoped(&app.app_pool, &worker_scope).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, String>("SELECT isp.router_job_archive($1,$2)")
            .bind(router)
            .bind(job)
            .fetch_one(&mut *worker)
            .await
            .is_err()
    );
    worker.rollback().await.unwrap();

    for (id, expected) in [(other_tenant, "missing"), (tenant, "busy")] {
        let mut operator = begin_scoped(
            &app.migrator_pool,
            &Scope {
                tenant_id: Some(id),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let status: String = sqlx::query_scalar("SELECT isp.router_job_archive($1,$2)")
            .bind(router)
            .bind(job)
            .fetch_one(&mut *operator)
            .await
            .unwrap();
        assert_eq!(status, expected);
        operator.commit().await.unwrap();
    }
    sqlx::query(
        "UPDATE isp.router_jobs SET state='terminal',last_result='tls' \
         WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .execute(&app.migrator_pool)
    .await
    .unwrap();
    let operator_scope = Scope {
        tenant_id: Some(tenant),
        ..Scope::default()
    };
    let mut operator = begin_scoped(&app.migrator_pool, &operator_scope)
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT isp.router_job_archive($1,$2)")
        .bind(router)
        .bind(job)
        .fetch_one(&mut *operator)
        .await
        .unwrap();
    assert_eq!(status, "archived");
    let status: String = sqlx::query_scalar("SELECT isp.router_job_restore($1,$2)")
        .bind(router)
        .bind(job)
        .fetch_one(&mut *operator)
        .await
        .unwrap();
    assert_eq!(status, "revision_required");
    operator.commit().await.unwrap();
    scheduler.enroll().await.unwrap();
    assert_eq!(scheduler.tick().await.skipped, 1);
    assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 0);
    let mut worker = begin_scoped(&app.app_pool, &worker_scope).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.router_jobs WHERE tenant_id=$1")
        .bind(tenant)
        .fetch_one(&mut *worker)
        .await
        .unwrap();
    assert_eq!(count, 0);
    worker.rollback().await.unwrap();
    let patch = app
        .call(
            Method::PATCH,
            &format!("/api/routers/{router}"),
            Some(&cookie),
            Some(json!({"revision":1,"metadata":{"name":"Recovery lab","site":"Lab"}})),
        )
        .await;
    assert_eq!(patch.status, StatusCode::OK);
    let mut operator = begin_scoped(&app.migrator_pool, &operator_scope)
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT isp.router_job_restore($1,$2)")
        .bind(router)
        .bind(job)
        .fetch_one(&mut *operator)
        .await
        .unwrap();
    assert_eq!(status, "restored");
    operator.commit().await.unwrap();
    let report = scheduler.tick().await;
    assert_eq!(report.published, 1, "{report:?}");
    let current: Uuid = sqlx::query_scalar(
        "SELECT job_id FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert_ne!(current, job);

    // A concurrently locked row must report 'busy' (0027), not raise 55P03.
    let operator_scope = Scope {
        tenant_id: Some(tenant),
        ..Scope::default()
    };
    let mut holder = begin_scoped(&app.migrator_pool, &operator_scope)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2 FOR UPDATE")
        .bind(tenant)
        .bind(router)
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    let mut contender = begin_scoped(&app.migrator_pool, &operator_scope)
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT isp.router_job_archive($1,$2)")
        .bind(router)
        .bind(current)
        .fetch_one(&mut *contender)
        .await
        .unwrap();
    assert_eq!(status, "busy");
    contender.rollback().await.unwrap();
    holder.rollback().await.unwrap();
}

#[tokio::test]
async fn abandoned_scheduled_read_cannot_consume_successor_claim() {
    use isp_api::router_manager::jobs::Scheduler;

    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mock = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        resource_gate: Some(gate.clone()),
        ..MockOptions::default()
    })
    .await;
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![MockTarget::new(tenant, router, mock.address).unwrap()],
    )
    .unwrap();
    scheduler.enroll().await.unwrap();
    let task = tokio::spawn(async move { scheduler.tick().await });
    wait_for_read(&mock).await;

    // Simulate expiry and successor ownership in the disposable database.
    // No clock changes or live transport. The old mock is still gated.
    let successor = Uuid::new_v4();
    let worker = Uuid::new_v4();
    let mut tx = app.migrator_pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE isp.router_read_claims SET claim_id=$3,claimed_at=now(), \
         expires_at=now()+interval '45 seconds' WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .bind(successor)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE isp.router_jobs SET claim_id=$3,worker_id=$4,lease_until=now()+interval '45 seconds' \
         WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .bind(successor)
    .bind(worker)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    gate.notify_one();
    let report = task.await.unwrap();
    assert_eq!(report.published, 0);
    assert_eq!(report.discarded, 1);
    let row: (String, Uuid, Uuid) = sqlx::query_as(
        "SELECT state,claim_id,worker_id FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert_eq!(row, ("leased".into(), successor, worker));
    let current: Uuid = sqlx::query_scalar(
        "SELECT claim_id FROM isp.router_read_claims WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert_eq!(current, successor);
    assert_eq!(
        app.get(&format!("/api/routers/{router}/observation"), &cookie)
            .await
            .body,
        serde_json::Value::Null
    );
    // Remove the synthetic successor before the other tests need slots.
    sqlx::query("DELETE FROM isp.router_read_claims WHERE tenant_id=$1 AND router_id=$2")
        .bind(tenant)
        .bind(router)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE isp.router_jobs SET state='terminal',claim_id=NULL,worker_id=NULL,lease_until=NULL \
         WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .execute(&app.migrator_pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn adaptive_scheduler_sheds_load_and_rotates_tenants_without_extending_freshness() {
    use isp_api::router_manager::jobs::Scheduler;

    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let mut targets = Vec::new();
    let mut fixtures = Vec::new();
    for _ in 0..3 {
        let (tenant, owner) = app.create_isp(&platform).await;
        let cookie = app.owner_session(&owner).await;
        let router = registered_router(&app, &cookie).await;
        let mock = MockRouter::start(MockOptions {
            tls: Some(test_tls_config()),
            ..MockOptions::default()
        })
        .await;
        targets.push(MockTarget::new(tenant, router, mock.address).unwrap());
        fixtures.push((tenant, router, cookie, mock));
    }
    fixtures.sort_by_key(|fixture| fixture.0);
    let mut scheduler = Scheduler::new(app.state.clone(), targets).unwrap();
    scheduler.enroll().await.unwrap();
    scheduler.set_low_resource(true);

    // Preserve at least two local slots for manual reads. No cursor advance.
    let held = app.state.router_read_slots.try_acquire_many(6).unwrap();
    let report = scheduler.tick().await;
    assert_eq!(report.attempted_tenants, 0);
    assert_eq!(report.rotation, 0);
    assert_eq!(report.next_tenant_offset, 0);
    assert!(report.low_resource);
    drop(held);

    let report = scheduler.tick().await;
    assert_eq!(report.attempted_tenants, 2);
    assert_eq!(report.published, 2, "{report:?}");
    assert_eq!(fixtures[2].3.stats.commands.load(Ordering::SeqCst), 0);
    assert_eq!(report.rotation, 0);
    assert_eq!(report.next_tenant_offset, 2);
    let report = scheduler.tick().await;
    assert_eq!(report.attempted_tenants, 2);
    assert_eq!(report.published, 1, "{report:?}");
    assert_eq!(report.skipped, 1);
    assert_eq!(report.rotation, 1);
    assert_eq!(report.next_tenant_offset, 1);
    assert_eq!(report.configured_tenants, 3);
    assert_eq!(report.configured_targets, 3);
    for (tenant, router, cookie, mock) in &fixtures {
        assert_eq!(mock.stats.commands.load(Ordering::SeqCst), 4);
        assert_eq!(
            mock.stats.unexpected_read_commands.load(Ordering::SeqCst),
            0
        );
        let delay: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM due_at-updated_at)::float8 FROM isp.router_jobs \
             WHERE tenant_id=$1 AND router_id=$2",
        )
        .bind(tenant)
        .bind(router)
        .fetch_one(&app.migrator_pool)
        .await
        .unwrap();
        assert!((240.0..272.0).contains(&delay), "{delay}");
        let path = format!("/api/routers/{router}/health");
        let health = app.get(&path, cookie).await.body;
        assert_eq!(health["status"], "healthy");
        assert_eq!(health["polling_slowed"], true);
        assert_eq!(health["polling_slow_reason"], "local_pressure");
    }

    // Age a sample using DB fixture time only. A longer next polling
    // interval is never an extension of health freshness.
    let (tenant, router, cookie, _) = &fixtures[0];
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(*tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE isp.router_observations SET captured_at=captured_at-interval '3 minutes', \
         expires_at=expires_at-interval '3 minutes' WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let path = format!("/api/routers/{router}/health");
    let stale = app.get(&path, cookie).await;
    assert_eq!(stale.body["status"], "stale");
    assert_eq!(stale.body["healthy"], false);
    assert_eq!(stale.body["polling_slowed"], true);
    sqlx::query("UPDATE isp.router_jobs SET due_at=now()-interval '1 second' WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
    scheduler.set_low_resource(false);
    let report = scheduler.tick().await;
    assert_eq!(report.published, 1, "{report:?}");
    let delay: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM due_at-updated_at)::float8 FROM isp.router_jobs \
         WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert!((100.0..112.0).contains(&delay), "{delay}");
    let health = app.get(&path, cookie).await.body;
    assert_eq!(health["status"], "healthy");
    assert_eq!(health["polling_slowed"], false);
    assert!(health["polling_slow_reason"].is_null());
}

#[tokio::test]
async fn high_cpu_scheduler_cadence_and_failure_bands() {
    use isp_api::router_manager::jobs::Scheduler;

    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let hot = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        cpu_percent: 90,
        ..MockOptions::default()
    })
    .await;
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![MockTarget::new(tenant, router, hot.address).unwrap()],
    )
    .unwrap();
    scheduler.enroll().await.unwrap();
    let report = scheduler.tick().await;
    assert_eq!(report.published, 1, "{report:?}");
    let path = format!("/api/routers/{router}/health");
    let health = app.get(&path, &cookie).await.body;
    assert_eq!(health["status"], "degraded");
    assert_eq!(health["polling_slowed"], true);
    assert_eq!(health["polling_slow_reason"], "router_pressure");
    assert_eq!(hot.stats.commands.load(Ordering::SeqCst), 4);
    let delay: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM due_at-updated_at)::float8 FROM isp.router_jobs \
         WHERE tenant_id=$1 AND router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_one(&app.migrator_pool)
    .await
    .unwrap();
    assert!((149.0..181.0).contains(&delay), "{delay}");

    let bad = MockRouter::start(MockOptions {
        tls: Some(test_tls_config()),
        read_fault: ReadFault::SecretEcho,
        ..MockOptions::default()
    })
    .await;
    let mut scheduler = Scheduler::new(
        app.state.clone(),
        vec![MockTarget::new(tenant, router, bad.address).unwrap()],
    )
    .unwrap();
    for (attempt, minimum, maximum) in [(1, 149.0, 181.0), (2, 240.0, 272.0), (3, 270.0, 302.0)] {
        // Advance only test fixture timestamps, never wall clock or lease.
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
            "UPDATE isp.router_observations SET captured_at=now()-interval '3 minutes', \
             expires_at=now()-interval '1 minute' WHERE tenant_id=$1 AND router_id=$2",
        )
        .bind(tenant)
        .bind(router)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        sqlx::query(
            "UPDATE isp.router_jobs SET due_at=now()-interval '1 second' WHERE tenant_id=$1",
        )
        .bind(tenant)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
        let report = scheduler.tick().await;
        assert_eq!(report.published, 1, "{report:?}");
        let row: (String, i32, f64) = sqlx::query_as(
            "SELECT state,attempt_count,extract(epoch FROM due_at-updated_at)::float8 \
             FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2",
        )
        .bind(tenant)
        .bind(router)
        .fetch_one(&app.migrator_pool)
        .await
        .unwrap();
        assert_eq!(row.0, "retry_wait");
        assert_eq!(row.1, attempt);
        assert!((minimum..maximum).contains(&row.2), "{row:?}");
        let health = app.get(&path, &cookie).await.body;
        assert_eq!(health["status"], "degraded");
        assert_eq!(health["polling_slowed"], false);
    }

    // Expiry maintenance uses the OLD claim's deterministic jitter and
    // never dispatches a fresh read before the resulting backoff.
    let calls = bad.stats.commands.load(Ordering::SeqCst);
    let claim = Uuid::from_bytes([17; 16]);
    for (attempt, seconds) in [(1, 166.0), (2, 257.0), (3, 287.0), (5, 287.0)] {
        sqlx::query(
            "UPDATE isp.router_jobs SET state='leased',attempt_count=$3,claim_id=$4, \
             worker_id=$4,lease_until=now()-interval '1 second' WHERE tenant_id=$1 AND router_id=$2",
        )
        .bind(tenant)
        .bind(router)
        .bind(attempt)
        .bind(claim)
        .execute(&app.migrator_pool)
        .await
        .unwrap();
        assert_eq!(scheduler.tick().await.skipped, 1);
        let row: (String, String, Option<Uuid>, f64) = sqlx::query_as(
            "SELECT state,last_result,claim_id,extract(epoch FROM due_at-updated_at)::float8 \
             FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2",
        )
        .bind(tenant)
        .bind(router)
        .fetch_one(&app.migrator_pool)
        .await
        .unwrap();
        let expected = if attempt == 5 {
            "terminal"
        } else {
            "retry_wait"
        };
        assert_eq!(
            row,
            (expected.into(), "lease_expired".into(), None, seconds)
        );
        assert_eq!(bad.stats.commands.load(Ordering::SeqCst), calls);
    }
}

#[tokio::test]
async fn health_distinguishes_unreachable_and_actionable_trust_failures() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let router = registered_router(&app, &cookie).await;
    let path = format!("/api/routers/{router}/health");
    // Inject only the same bounded redacted fields as a failed observation.
    // No credentials, no TLS or RADIUS connections for these status fixtures.
    for (result, expected, age) in [
        ("timeout", "unreachable", 0),
        ("invalid_reply", "degraded", 0),
        ("authentication", "authentication_failed", 180),
        ("tls", "tls_failed", 180),
        ("unavailable", "stale", 180),
    ] {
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
            "INSERT INTO isp.router_observations(tenant_id,router_id,observation_id,router_revision, \
             trust_revision,captured_at,expires_at,complete,result) \
             VALUES($1,$2,$3,1,1,now()-$5*interval '1 second', \
             now()-$5*interval '1 second'+interval '2 minutes',false,$4) \
             ON CONFLICT(tenant_id,router_id) DO UPDATE SET observation_id=EXCLUDED.observation_id, \
             captured_at=EXCLUDED.captured_at,expires_at=EXCLUDED.expires_at,result=EXCLUDED.result",
        )
        .bind(tenant)
        .bind(router)
        .bind(Uuid::new_v4())
        .bind(result)
        .bind(f64::from(age))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let health = app.get(&path, &cookie).await.body;
        assert_eq!(health["status"], expected);
        assert_eq!(health["healthy"], false);
        assert_eq!(health["polling_slowed"], false);
    }
    let patched = app
        .call(
            Method::PATCH,
            &format!("/api/routers/{router}"),
            Some(&cookie),
            Some(json!({"revision":1,"metadata":{"name":"New revision","site":"Lab"}})),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK);
    assert_eq!(app.get(&path, &cookie).await.body["status"], "unknown");
}

#[tokio::test]
#[ignore = "explicit disposable Linux mock-fleet benchmark only"]
async fn adaptive_mock_fleet_benchmark() {
    use isp_api::router_manager::jobs::Scheduler;
    use std::sync::atomic::AtomicUsize;

    // Never run against the normal integration or a production database.
    assert_eq!(std::env::var("CI").as_deref(), Ok("true"));
    for key in ["TEST_DATABASE_URL", "TEST_MIGRATION_URL"] {
        let url = std::env::var(key).unwrap();
        assert!(url.ends_with("/router_bench_ci"));
        assert!(url.contains("@localhost:5432/"));
    }
    let count: usize = std::env::var("MOCK_FLEET_SIZE").unwrap().parse().unwrap();
    assert!([10, 50, 100, 500, 1000].contains(&count));
    let low = match std::env::var("MOCK_FLEET_MODE").as_deref() {
        Ok("normal") => false,
        Ok("low") => true,
        _ => panic!("set MOCK_FLEET_MODE to normal or low"),
    };
    let app = setup().await.expect("disposable database required");
    let platform = app.platform_session().await;
    let mut targets = Vec::with_capacity(count);
    let mut mocks = Vec::new();
    // More than one tenant at fleet sizes >100. Reuse a mock listener per
    // tenant, but use independent encrypted credentials and job rows.
    for base in (0..count).step_by(100) {
        let (tenant, owner) = app.create_isp(&platform).await;
        let cookie = app.owner_session(&owner).await;
        let mock = MockRouter::start(MockOptions {
            tls: Some(test_tls_config()),
            ..MockOptions::default()
        })
        .await;
        for i in 0..(count - base).min(100) {
            let reply = app
                .post(
                    "/api/routers",
                    Some(&cookie),
                    json!({
                        "metadata":{"name":format!("Fleet mock {i}")},
                        "connection":{
                            "management_ip":format!("10.29.0.{}",i+1),
                            "tls_fingerprint":PIN.trim(),
                            "username":USER,"password":PASSWORD
                        }
                    }),
                )
                .await;
            assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
            let router = reply.body["id"].as_str().unwrap().parse().unwrap();
            targets.push(MockTarget::new(tenant, router, mock.address).unwrap());
        }
        mocks.push(mock);
    }
    let mut scheduler = Scheduler::new(app.state.clone(), targets).unwrap();
    let setup_clock = std::time::Instant::now();
    scheduler.enroll().await.unwrap();
    let enrollment_ms = setup_clock.elapsed().as_millis();
    scheduler.set_low_resource(low);

    // Linux process-wide CPU ticks, not host-wide CPU or a production
    // capacity claim. Ignore setup CPU in the measured interval.
    fn cpu_ticks() -> u64 {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let fields: Vec<_> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    }
    fn rss_kib() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    let baseline_rss = rss_kib();
    let cpu_start = cpu_ticks();
    let clock = std::time::Instant::now();
    let peak_rss = Arc::new(AtomicUsize::new(baseline_rss));
    let peak_busy = Arc::new(AtomicUsize::new(0));
    let pool = app.app_pool.clone();
    let rss = peak_rss.clone();
    let busy = peak_busy.clone();
    let monitor = tokio::spawn(async move {
        loop {
            rss.fetch_max(rss_kib(), Ordering::Relaxed);
            busy.fetch_max(
                (pool.size() as usize).saturating_sub(pool.num_idle()),
                Ordering::Relaxed,
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let mut published = 0;
    let mut skipped = 0;
    let mut durations = Vec::new();
    let mut rotation = 0;
    // Measure an accelerated initial sweep, not recurring five-second
    // production pacing. Stop before any successful job can become due
    // again; otherwise repeat reads would contaminate coverage.
    while published < count && clock.elapsed() < Duration::from_secs(80) {
        let start = std::time::Instant::now();
        let report = scheduler.tick().await;
        durations.push(start.elapsed().as_micros());
        assert_eq!(report.failed + report.discarded, 0, "{report:?}");
        published += report.published;
        skipped += report.skipped;
        rotation = report.rotation;
        if report.published == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let wall = clock.elapsed().as_secs_f64();
    let cpu = cpu_ticks().saturating_sub(cpu_start);
    monitor.abort();
    let _ = monitor.await;
    let distinct: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.router_jobs WHERE last_result='ok'")
            .fetch_one(&app.migrator_pool)
            .await
            .unwrap();
    let commands: usize = mocks
        .iter()
        .map(|m| m.stats.commands.load(Ordering::SeqCst))
        .sum();
    let complete = published == count && distinct as usize == count && commands == 4 * count;
    // Only the measured 1000-router low-resource case may hit the
    // sweep deadline. Keep a conservative regression floor of 800
    // distinct successful reads; all integrity checks still apply.
    let expected_incomplete = count == 1000
        && low
        && !complete
        && wall >= 80.0
        && (800..count).contains(&published)
        && distinct as usize == published
        && commands == 4 * published;
    let outcome = if complete {
        "complete"
    } else if expected_incomplete {
        "expected_incomplete"
    } else {
        "failed"
    };
    durations.sort_unstable();
    let p95 = durations[(durations.len() * 95).div_ceil(100) - 1];
    println!(
        "MOCK_FLEET_RESULT size={count} low={low} complete={complete} distinct={distinct} outcome={outcome} \
         published={published} skipped={skipped} \
         rotations={rotation} enrollment_ms={enrollment_ms} elapsed_s={wall:.3} \
         reads_per_s={:.2} cpu_ticks={cpu} baseline_rss_kib={baseline_rss} \
         sampled_peak_rss_kib={} sampled_peak_busy_db={} tick_p95_us={p95} commands={commands}",
        published as f64 / wall,
        peak_rss.load(Ordering::Relaxed),
        peak_busy.load(Ordering::Relaxed),
    );
    // A known time-budget limit is not a fleet-capacity pass. Never
    // waive setup, transport, duplicate, or command-count failures.
    assert_eq!(distinct as usize, published, "duplicate or missed router");
    assert_eq!(commands, 4 * published);
    assert!(complete || expected_incomplete, "initial sweep incomplete");
}
