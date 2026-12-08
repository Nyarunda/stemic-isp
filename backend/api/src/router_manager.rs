//! Read-only Router Manager. The executable has no target; only a test
//! harness may inject a tenant/router-bound numeric loopback mock.

mod adaptive;
pub mod jobs;

use std::net::SocketAddr;
use std::time::Duration as StdDuration;

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::Permission;
use isp_routeros::readonly::{read_mock, ReadFailure, ReadObservation};
use isp_routeros::{Password, TlsTrust};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use tokio::time::Instant;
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
    #[serde(skip)]
    is_good: bool,
    #[serde(skip)]
    current_sample: bool,
    #[serde(skip)]
    timely_sample: bool,
    #[serde(skip)]
    polling_slow_reason: Option<String>,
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

/// Preserve the existing latest-attempt fields and add the last good read.
#[derive(Serialize)]
pub struct ObservationView {
    #[serde(flatten)]
    attempt: Observation,
    last_good: Option<Observation>,
}

async fn latest(
    conn: &mut PgConnection,
    tenant: Uuid,
    router: Uuid,
) -> ApiResult<Option<ObservationView>> {
    // One statement: attempt, last good and router revision share a snapshot.
    let rows = sqlx::query_as::<_, Observation>(
        "SELECT is_good, true AS mock_only, observation_id, router_revision, trust_revision, \
         captured_at, expires_at, complete, \
         (router_revision = r.revision AND r.retired_at IS NULL) AS current_sample, \
         (captured_at <= statement_timestamp() AND expires_at > statement_timestamp()) AS timely_sample, \
         (complete AND captured_at <= statement_timestamp() AND expires_at > statement_timestamp() \
         AND router_revision = r.revision AND r.retired_at IS NULL) AS fresh, \
         false AS healthy, result, cpu_percent, memory_percent, polling_slow_reason, \
         version_major, version_minor, version_patch, interface_count, package_count \
         FROM (SELECT false AS is_good, a.* FROM isp.router_observations a \
               WHERE tenant_id=$1 AND router_id=$2 \
               UNION ALL \
               SELECT true AS is_good, g.* FROM isp.router_last_good_observations g \
               WHERE tenant_id=$1 AND router_id=$2) o \
         JOIN isp.routers r ON (o.tenant_id,o.router_id)=(r.tenant_id,r.id)",
    )
    .bind(tenant)
    .bind(router)
    .fetch_all(&mut *conn)
    .await?;
    let (mut attempt, mut last_good) = (None, None);
    for row in rows {
        if row.is_good {
            last_good = Some(row);
        } else {
            attempt = Some(row);
        }
    }
    Ok(attempt.map(|mut attempt| {
        // A failed latest attempt must not appear healthy, even if the
        // historical good read is still fresh. Retain its numeric data.
        attempt.healthy = attempt.complete
            && attempt.fresh
            && last_good.as_ref().is_some_and(|good| {
                good.complete && good.fresh && good.observation_id == attempt.observation_id
            });
        if let Some(good) = &mut last_good {
            good.healthy = attempt.healthy;
        }
        ObservationView { attempt, last_good }
    }))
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
) -> ApiResult<Json<Option<ObservationView>>> {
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
    status: adaptive::HealthStatus,
    polling_slowed: bool,
    polling_slow_reason: Option<String>,
}

pub async fn health(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
) -> ApiResult<Json<Health>> {
    let Json(row) = observation(State(state), ctx, Path(router)).await?;
    let polling_slow_reason = row
        .as_ref()
        .filter(|o| o.attempt.current_sample && o.attempt.complete)
        .and_then(|o| o.attempt.polling_slow_reason.clone());
    Ok(Json(Health {
        mock_only: true,
        polling_slowed: polling_slow_reason.is_some(),
        polling_slow_reason,
        healthy: row.as_ref().is_some_and(|o| o.attempt.healthy),
        fresh: row.as_ref().is_some_and(|o| o.attempt.fresh),
        complete: row.as_ref().is_some_and(|o| o.attempt.complete),
        status: row.as_ref().map_or(adaptive::HealthStatus::Unknown, |o| {
            let a = &o.attempt;
            adaptive::classify(
                a.current_sample,
                a.timely_sample,
                a.complete,
                a.healthy,
                &a.result,
                a.cpu_percent,
                a.memory_percent,
            )
        }),
    }))
}

struct PreparedRead {
    address: SocketAddr,
    trust: TlsTrust,
    credential: Credential,
}

async fn prepare_read(
    state: &AppState,
    conn: &mut PgConnection,
    tenant: Uuid,
    router: Uuid,
    pin: &str,
) -> Result<PreparedRead, ReadFailure> {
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
    Ok(PreparedRead {
        address: target.address,
        trust,
        credential: credential.map_err(|_| ReadFailure::Authentication)?,
    })
}

async fn read(
    prepared: Result<PreparedRead, ReadFailure>,
    deadline: Instant,
) -> Result<ReadObservation, ReadFailure> {
    let prepared = prepared?;
    if Instant::now() >= deadline {
        return Err(ReadFailure::Timeout);
    }
    let result = tokio::time::timeout_at(
        deadline,
        read_mock(
            prepared.address,
            prepared.trust,
            None,
            prepared.credential.username,
            Password::new(prepared.credential.password),
        ),
    )
    .await
    .map_err(|_| ReadFailure::Timeout)?;
    if Instant::now() >= deadline {
        return Err(ReadFailure::Timeout);
    }
    result
}

fn retry_delay(id: Uuid, complete: bool) -> Duration {
    // Stable jitter per attempt, bounded even across process restart.
    let base = if complete { 60 } else { 120 };
    Duration::seconds(base + i64::from(id.as_bytes()[0] % 30))
}

async fn claim(conn: &mut PgConnection, router: Uuid, id: Uuid) -> ApiResult<()> {
    let status: String = sqlx::query_scalar("SELECT isp.router_read_claim($1,$2)")
        .bind(router)
        .bind(id)
        .fetch_one(conn)
        .await?;
    match status.as_str() {
        "claimed" => Ok(()),
        "device_busy" => Err(ApiError::RateLimited),
        _ => Err(ApiError::Unavailable),
    }
}

async fn short_transaction(conn: &mut PgConnection) -> ApiResult<()> {
    sqlx::query("SET LOCAL lock_timeout = '2s'")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '3s'")
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn test_connection(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
) -> ApiResult<Json<ObservationView>> {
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
    // Phase A: all authorization, revision and credential reads are short.
    let scope = ctx.tenant_scope(tenant);
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    short_transaction(&mut tx).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    exists(&mut tx, tenant.tenant_id, router).await?;
    // Pin, credentials and revision are consistent in this short snapshot.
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
        let previous = previous.attempt;
        if now < previous.captured_at + retry_delay(previous.observation_id, previous.complete) {
            return Err(ApiError::RateLimited);
        }
    }
    let claim_id = Uuid::new_v4();
    // Start the monotonic 30 s budget BEFORE allocating the 45 s lease.
    let deadline = Instant::now() + StdDuration::from_secs(30);
    claim(&mut tx, router, claim_id).await?;
    let prepared = prepare_read(&state, &mut tx, tenant.tenant_id, router, &pin).await;
    tx.commit().await?;

    // Phase B: no SQL connection, transaction, row or advisory lock.
    // Cancellation drops the local semaphore permit; the persisted claim
    // expires without any cleanup task. No result can outlive its claim.
    let result = read(prepared, deadline).await;

    // Phase C: re-authorize, lock the current revision briefly and consume
    // only our exact still-live claim in the publication transaction.
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    short_transaction(&mut tx).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    let current: Option<(i64, String)> = sqlx::query_as(
        "SELECT revision,tls_fingerprint FROM isp.routers \
         WHERE tenant_id=$1 AND id=$2 AND retired_at IS NULL FOR UPDATE NOWAIT",
    )
    .bind(tenant.tenant_id)
    .bind(router)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| ApiError::Unavailable)?;
    let owned: bool = sqlx::query_scalar("SELECT isp.router_read_finish($1,$2)")
        .bind(router)
        .bind(claim_id)
        .fetch_one(&mut *tx)
        .await?;
    if !owned || current.as_ref() != Some(&(revision, pin)) {
        tx.commit().await?;
        return Err(ApiError::Conflict(
            "router changed or read lease expired; retry".into(),
        ));
    }
    let code = result.as_ref().err().map_or("ok", |failure| failure.code());
    let complete = result.is_ok();
    publish(
        &mut tx,
        tenant.tenant_id,
        router,
        revision,
        now,
        result,
        None,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new(
            "routers.test_connection",
            if complete {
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

/// Publish attempt and last-good together. Caller must own the exact live
/// shared read claim and have locked/revalidated the router revision.
async fn publish(
    conn: &mut PgConnection,
    tenant: Uuid,
    router: Uuid,
    revision: i64,
    now: OffsetDateTime,
    result: Result<ReadObservation, ReadFailure>,
    polling_slow_reason: Option<&str>,
) -> ApiResult<()> {
    let code = result.as_ref().err().map_or("ok", |failure| failure.code());
    let value = result.ok();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.router_observations (tenant_id,router_id,observation_id, \
         router_revision,trust_revision,captured_at,expires_at,complete,result, \
         cpu_percent,memory_percent,version_major,version_minor,version_patch, \
         interface_count,package_count,polling_slow_reason) \
         VALUES ($1,$2,$3,$4,$4,$5::timestamptz,$5::timestamptz+interval '2 minutes',$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) \
         ON CONFLICT (tenant_id,router_id) DO UPDATE SET \
         observation_id=EXCLUDED.observation_id,router_revision=EXCLUDED.router_revision, \
         trust_revision=EXCLUDED.trust_revision,captured_at=EXCLUDED.captured_at, \
         expires_at=EXCLUDED.expires_at,complete=EXCLUDED.complete,result=EXCLUDED.result, \
         cpu_percent=EXCLUDED.cpu_percent,memory_percent=EXCLUDED.memory_percent, \
         version_major=EXCLUDED.version_major,version_minor=EXCLUDED.version_minor, \
         version_patch=EXCLUDED.version_patch,interface_count=EXCLUDED.interface_count, \
         package_count=EXCLUDED.package_count,polling_slow_reason=EXCLUDED.polling_slow_reason",
    )
    .bind(tenant)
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
    .bind(polling_slow_reason)
    .execute(&mut *conn)
    .await?;
    if value.is_some() {
        // Copy only the complete attempt, atomically with its publication.
        sqlx::query(
            "INSERT INTO isp.router_last_good_observations \
             SELECT * FROM isp.router_observations WHERE tenant_id=$1 AND router_id=$2 \
             ON CONFLICT (tenant_id,router_id) DO UPDATE SET \
             observation_id=EXCLUDED.observation_id,router_revision=EXCLUDED.router_revision, \
             trust_revision=EXCLUDED.trust_revision,captured_at=EXCLUDED.captured_at, \
             expires_at=EXCLUDED.expires_at,complete=EXCLUDED.complete,result=EXCLUDED.result, \
             cpu_percent=EXCLUDED.cpu_percent,memory_percent=EXCLUDED.memory_percent, \
             version_major=EXCLUDED.version_major,version_minor=EXCLUDED.version_minor, \
             version_patch=EXCLUDED.version_patch,interface_count=EXCLUDED.interface_count, \
             package_count=EXCLUDED.package_count,polling_slow_reason=EXCLUDED.polling_slow_reason",
        )
        .bind(tenant)
        .bind(router)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
