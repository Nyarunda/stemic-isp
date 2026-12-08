//! Read-only Router Manager. The executable has no target; only a test
//! harness may inject a tenant/router-bound numeric loopback mock.

use std::net::SocketAddr;

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::Permission;
use isp_routeros::readonly::{read_mock, ReadFailure, ReadObservation};
use isp_routeros::{Password, TlsTrust};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::secrets_store;
use crate::state::AppState;

#[derive(Clone)]
pub struct MockTarget {
    tenant: Uuid,
    router: Uuid,
    address: SocketAddr,
}

impl MockTarget {
    /// Explicit test harness injection, not configuration or an HTTP input.
    pub fn new(tenant: Uuid, router: Uuid, address: SocketAddr) -> Option<Self> {
        if !address.ip().is_loopback() || address.port() == 0 {
            return None;
        }
        Some(Self {
            tenant,
            router,
            address,
        })
    }
}

#[derive(Deserialize)]
struct Credential {
    username: String,
    password: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Observation {
    mock_only: bool,
    observation_id: Uuid,
    router_revision: i64,
    trust_revision: i64,
    #[serde(with = "time::serde::rfc3339")]
    captured_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    complete: bool,
    fresh: bool,
    healthy: bool,
    result: String,
    cpu_percent: Option<i16>,
    memory_percent: Option<i16>,
    version_major: Option<i32>,
    version_minor: Option<i32>,
    version_patch: Option<i32>,
    interface_count: Option<i32>,
    package_count: Option<i32>,
}

async fn latest(
    conn: &mut PgConnection,
    tenant: Uuid,
    router: Uuid,
) -> ApiResult<Option<Observation>> {
    let result = sqlx::query_as::<_, Observation>(
        "SELECT true AS mock_only, observation_id, router_revision, trust_revision, captured_at, expires_at, \
         complete, (expires_at > clock_timestamp() AND router_revision = r.revision \
         AND r.retired_at IS NULL) AS fresh, \
         (complete AND expires_at > clock_timestamp() AND router_revision = r.revision \
         AND r.retired_at IS NULL) AS healthy, result, cpu_percent, memory_percent, \
         version_major, version_minor, version_patch, interface_count, package_count \
         FROM isp.router_observations o JOIN isp.routers r \
         ON (o.tenant_id,o.router_id)=(r.tenant_id,r.id) \
         WHERE o.tenant_id=$1 AND o.router_id=$2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(result)
}

async fn exists(conn: &mut PgConnection, tenant: Uuid, router: Uuid) -> ApiResult<()> {
    let found: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM isp.routers WHERE tenant_id=$1 AND id=$2)")
            .bind(tenant)
            .bind(router)
            .fetch_one(conn)
            .await?;
    if !found {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub async fn observation(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
) -> ApiResult<Json<Option<Observation>>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    exists(&mut tx, tenant.tenant_id, router).await?;
    let result = latest(&mut tx, tenant.tenant_id, router).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Serialize)]
pub struct Health {
    mock_only: bool,
    healthy: bool,
    fresh: bool,
    complete: bool,
}

pub async fn health(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
) -> ApiResult<Json<Health>> {
    let Json(row) = observation(State(state), ctx, Path(router)).await?;
    Ok(Json(Health {
        mock_only: true,
        healthy: row.as_ref().is_some_and(|o| o.healthy),
        fresh: row.as_ref().is_some_and(|o| o.fresh),
        complete: row.as_ref().is_some_and(|o| o.complete),
    }))
}

async fn read(
    state: &AppState,
    conn: &mut PgConnection,
    tenant: Uuid,
    router: Uuid,
    pin: &str,
) -> Result<ReadObservation, ReadFailure> {
    let target = state
        .router_mock
        .as_ref()
        .filter(|target| target.tenant == tenant && target.router == router)
        .ok_or(ReadFailure::Blocked)?;
    let trust = TlsTrust::pinned_sha256(pin).map_err(|_| ReadFailure::Tls)?;
    let mut bytes = secrets_store::get(
        conn,
        &state.config.keyring,
        tenant,
        &format!("router.{router}"),
    )
    .await
    .map_err(|_| ReadFailure::Unavailable)?
    .ok_or(ReadFailure::Authentication)?;
    let credential = serde_json::from_slice::<Credential>(&bytes);
    bytes.fill(0);
    let credential = credential.map_err(|_| ReadFailure::Authentication)?;
    read_mock(
        target.address,
        trust,
        None,
        credential.username,
        Password::new(credential.password),
    )
    .await
}

fn retry_delay(id: Uuid, complete: bool) -> Duration {
    // Stable jitter per attempt, bounded even across process restart.
    let base = if complete { 60 } else { 120 };
    Duration::seconds(base + i64::from(id.as_bytes()[0] % 30))
}

async fn claim(conn: &mut PgConnection, tenant: Uuid, router: Uuid) -> ApiResult<()> {
    let device: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 1937011379))")
            .bind(format!("{tenant}:{router}"))
            .fetch_one(&mut *conn)
            .await?;
    if !device {
        return Err(ApiError::RateLimited);
    }
    // Eight installation-wide slots, across API replicas. No wait queue.
    for slot in 0..8_i32 {
        let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1,$2)")
            .bind(0x5354_524d_i32)
            .bind(slot)
            .fetch_one(&mut *conn)
            .await?;
        if acquired {
            return Ok(());
        }
    }
    Err(ApiError::Unavailable)
}

pub async fn test_connection(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
) -> ApiResult<Json<Observation>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    if !ctx.mfa_enabled {
        return Err(ApiError::MfaSetupRequired);
    }
    if !ctx.mfa_verified {
        return Err(ApiError::MfaRequired);
    }
    let _slot = state
        .router_read_slots
        .try_acquire()
        .map_err(|_| ApiError::Unavailable)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    exists(&mut tx, tenant.tenant_id, router).await?;
    claim(&mut tx, tenant.tenant_id, router).await?;
    // Pin, credentials and revision cannot rotate while this bounded mock
    // operation owns the row. No live network I/O is permitted here.
    let current: Option<(i64, String)> = sqlx::query_as(
        "SELECT revision,tls_fingerprint FROM isp.routers \
         WHERE tenant_id=$1 AND id=$2 AND retired_at IS NULL FOR UPDATE NOWAIT",
    )
    .bind(tenant.tenant_id)
    .bind(router)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| ApiError::Unavailable)?;
    let (revision, pin) = current.ok_or(ApiError::NotFound)?;
    let now: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    if let Some(previous) = latest(&mut tx, tenant.tenant_id, router).await? {
        if now < previous.captured_at + retry_delay(previous.observation_id, previous.complete) {
            return Err(ApiError::RateLimited);
        }
    }
    let result = read(&state, &mut tx, tenant.tenant_id, router, &pin).await;
    let code = result.as_ref().err().map_or("ok", |failure| failure.code());
    let value = result.ok();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.router_observations (tenant_id,router_id,observation_id, \
         router_revision,trust_revision,captured_at,expires_at,complete,result, \
         cpu_percent,memory_percent,version_major,version_minor,version_patch, \
         interface_count,package_count) \
         VALUES ($1,$2,$3,$4,$4,$5::timestamptz,$5::timestamptz+interval '2 minutes',$6,$7,$8,$9,$10,$11,$12,$13,$14) \
         ON CONFLICT (tenant_id,router_id) DO UPDATE SET \
         observation_id=EXCLUDED.observation_id,router_revision=EXCLUDED.router_revision, \
         trust_revision=EXCLUDED.trust_revision,captured_at=EXCLUDED.captured_at, \
         expires_at=EXCLUDED.expires_at,complete=EXCLUDED.complete,result=EXCLUDED.result, \
         cpu_percent=EXCLUDED.cpu_percent,memory_percent=EXCLUDED.memory_percent, \
         version_major=EXCLUDED.version_major,version_minor=EXCLUDED.version_minor, \
         version_patch=EXCLUDED.version_patch,interface_count=EXCLUDED.interface_count, \
         package_count=EXCLUDED.package_count",
    )
    .bind(tenant.tenant_id)
    .bind(router)
    .bind(id)
    .bind(revision)
    .bind(now)
    .bind(value.is_some())
    .bind(code)
    .bind(value.map(|v| v.cpu_percent))
    .bind(value.map(|v| v.memory_percent))
    .bind(value.map(|v| v.version_major))
    .bind(value.map(|v| v.version_minor))
    .bind(value.map(|v| v.version_patch))
    .bind(value.map(|v| v.interface_count))
    .bind(value.map(|v| v.package_count))
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new(
            "routers.test_connection",
            if value.is_some() {
                Outcome::Success
            } else {
                Outcome::Failure
            },
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("router", router)
        .details(serde_json::json!({"result": code, "revision": revision})),
    )
    .await?;
    let row = latest(&mut tx, tenant.tenant_id, router)
        .await?
        .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(row))
}
