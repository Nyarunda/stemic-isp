//! Network incidents for staff: see them, acknowledge them, open a ticket.
//! Read-only on routers; incidents are made by the internal worker from health
//! data (see `network_incidents`) and resolve from evidence, never by hand.

use axum::extract::{Path, Query, State};
use axum::Json;
use isp_domain::Permission;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::network_incidents::open_ticket;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct ListQuery {
    state: Option<String>,
    limit: Option<i64>,
}

const ITEM_SQL: &str = "SELECT jsonb_build_object('id', i.id, 'router_id', i.router_id, \
        'router_name', r.name, 'kind', i.kind, 'state', i.state, 'opened_at', i.opened_at, \
        'last_seen_at', i.last_seen_at, 'resolved_at', i.resolved_at, \
        'acknowledged_at', i.acknowledged_at, 'ticket_id', i.ticket_id, 'ticket_number', t.number) \
    FROM isp.network_incidents i \
    JOIN isp.routers r ON (r.tenant_id, r.id) = (i.tenant_id, i.router_id) \
    LEFT JOIN isp.tickets t ON (t.tenant_id, t.id) = (i.tenant_id, i.ticket_id)";

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let filter = match q.state.as_deref() {
        None | Some("") => None,
        Some(s @ ("open" | "resolved")) => Some(s.to_string()),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "state must be open or resolved".into(),
            ))
        }
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let items: Vec<Value> = sqlx::query_scalar(&format!(
        "{ITEM_SQL} WHERE i.tenant_id = $1 AND ($2::text IS NULL OR i.state = $2) \
         ORDER BY (i.state = 'open') DESC, i.opened_at DESC, i.id LIMIT $3"
    ))
    .bind(tenant.tenant_id)
    .bind(&filter)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    // Honest about whether anything is feeding incidents: checks in the last 15 minutes.
    let (routers, checked): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM isp.routers WHERE tenant_id = $1 AND retired_at IS NULL), \
                (SELECT count(*) FROM isp.router_observations WHERE tenant_id = $1 \
                    AND captured_at > now() - interval '15 minutes')",
    )
    .bind(tenant.tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "items": items, "routers": routers, "routers_checked": checked, "checks_active": checked > 0,
    })))
}

async fn one(conn: &mut sqlx::PgConnection, tenant: Uuid, id: Uuid) -> ApiResult<Value> {
    sqlx::query_scalar(&format!("{ITEM_SQL} WHERE i.tenant_id = $1 AND i.id = $2"))
        .bind(tenant)
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or(ApiError::NotFound)
}

pub async fn acknowledge(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    one(&mut tx, tenant.tenant_id, id).await?;
    let done = sqlx::query(
        "UPDATE isp.network_incidents SET acknowledged_by = $3, acknowledged_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND state = 'open' AND acknowledged_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if done == 0 {
        return Err(ApiError::Conflict(
            "only an open incident that nobody has acknowledged can be acknowledged".into(),
        ));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("network.incident.acknowledged", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("network_incident", id),
    )
    .await?;
    let item = one(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(item))
}

pub async fn ticket(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    ctx.require_tenant(Permission::TicketsManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TicketsManage,
        true,
    )
    .await?;
    if open_ticket(&mut tx, tenant.tenant_id, id, Some(ctx.user_id))
        .await?
        .is_none()
    {
        return Err(ApiError::Conflict(
            "this incident already has a ticket, or tickets are not set up".into(),
        ));
    }
    let item = one(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(item))
}
