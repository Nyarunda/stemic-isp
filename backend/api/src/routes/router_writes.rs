//! The router write switch. Nothing in Stemic writes to a router yet. This is the gate every future write path must
//! pass: the server-wide switch (`ROUTER_WRITES_ENABLED`) AND the router's own switch, both off by default, with the
//! router not retired. An owner with MFA turns a router's switch on; stopping it needs the same.
//! The audit holds the router and the new state only.

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Serialize)]
pub struct WriteState {
    /// This router's own switch.
    pub router_enabled: bool,
    /// The server-wide switch, set by whoever runs the server.
    pub server_enabled: bool,
    /// Both on and the router live: the only case in which a write path may act.
    pub allowed: bool,
}

/// The one question every write path asks first. False on any doubt.
pub async fn allowed(
    state: &AppState,
    conn: &mut PgConnection,
    tenant_id: Uuid,
    router_id: Uuid,
) -> Result<bool, sqlx::Error> {
    if !state.config.router_writes_enabled {
        return Ok(false);
    }
    router_switch(conn, tenant_id, router_id)
        .await
        .map(|(enabled, live)| enabled && live)
}

/// (switch on, router live)
async fn router_switch(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    router_id: Uuid,
) -> Result<(bool, bool), sqlx::Error> {
    let row: Option<(Option<bool>, bool)> = sqlx::query_as(
        "SELECT w.enabled, r.retired_at IS NULL FROM isp.routers r \
         LEFT JOIN isp.router_write_switch w ON w.tenant_id = r.tenant_id AND w.router_id = r.id \
         WHERE r.tenant_id = $1 AND r.id = $2",
    )
    .bind(tenant_id)
    .bind(router_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map_or((false, false), |(enabled, live)| {
        (enabled.unwrap_or(false), live)
    }))
}

fn view(state: &AppState, router_enabled: bool, live: bool) -> WriteState {
    let server_enabled = state.config.router_writes_enabled;
    WriteState {
        router_enabled,
        server_enabled,
        allowed: server_enabled && router_enabled && live,
    }
}

pub async fn get(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<WriteState>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let exists: Option<(bool,)> =
        sqlx::query_as("SELECT true FROM isp.routers WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(ApiError::NotFound);
    }
    let (enabled, live) = router_switch(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(view(&state, enabled, live)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetRequest {
    pub enabled: bool,
}

pub async fn set(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<SetRequest>,
) -> ApiResult<Json<WriteState>> {
    let tenant = ctx.require_tenant(Permission::RoutersWrites)?;
    if !ctx.mfa_enabled {
        return Err(ApiError::MfaSetupRequired);
    }
    if !ctx.mfa_verified {
        return Err(ApiError::MfaRequired);
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersWrites,
        true,
    )
    .await?;
    let live: Option<(bool,)> = sqlx::query_as(
        "SELECT retired_at IS NULL FROM isp.routers WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match live {
        None => return Err(ApiError::NotFound),
        Some((false,)) if request.enabled => {
            return Err(ApiError::Conflict("that router is retired".into()))
        }
        Some(_) => {}
    }
    sqlx::query(
        "INSERT INTO isp.router_write_switch (tenant_id, router_id, enabled, changed_by) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id, router_id) DO UPDATE \
         SET enabled = EXCLUDED.enabled, changed_by = EXCLUDED.changed_by, changed_at = now()",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(request.enabled)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new(
            if request.enabled {
                "routers.writes.enable"
            } else {
                "routers.writes.disable"
            },
            Outcome::Success,
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("router", id)
        .ip(meta.ip.as_deref()),
    )
    .await?;
    let (enabled, live) = router_switch(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(view(&state, enabled, live)))
}
