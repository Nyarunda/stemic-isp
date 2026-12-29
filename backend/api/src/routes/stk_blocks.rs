//! Numbers an ISP has blocked from receiving M-Pesa payment prompts from the hotspot portal. Staff with the
//! verify-payments permission manage the list. The audit trail records that a number was blocked or
//! unblocked, never the number.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::identifier::normalise_phone;
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct BlockedView {
    pub phone: String,
    pub reason: String,
    pub created_at: time::OffsetDateTime,
    pub created_by: Option<String>,
}

const LIMIT: i64 = 500;

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<BlockedView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, BlockedView>(
        "SELECT b.phone, b.reason, b.created_at, coalesce(u.display_name, u.username, u.email) AS created_by \
           FROM isp.stk_blocked_phones b LEFT JOIN isp.users u ON u.id = b.created_by \
          WHERE b.tenant_id = $1 ORDER BY b.created_at DESC, b.phone LIMIT $2",
    )
    .bind(tenant.tenant_id)
    .bind(LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBlock {
    pub phone: String,
    #[serde(default)]
    pub reason: String,
}

pub async fn add(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<NewBlock>,
) -> ApiResult<(StatusCode, Json<BlockedView>)> {
    let tenant = ctx.require_tenant(Permission::PaymentsVerify)?;
    let phone = normalise_phone(&request.phone)
        .ok_or_else(|| ApiError::BadRequest("enter a valid mobile number".into()))?;
    let reason = request.reason.trim();
    if reason.chars().count() > 200 {
        return Err(ApiError::BadRequest(
            "the reason is at most 200 characters".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsVerify,
        true,
    )
    .await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.stk_blocked_phones WHERE tenant_id = $1")
            .bind(tenant.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= LIMIT {
        return Err(ApiError::Conflict(
            "the blocked list is full; unblock a number first".into(),
        ));
    }
    let inserted = sqlx::query(
        "INSERT INTO isp.stk_blocked_phones (tenant_id, phone, reason, created_by) \
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(tenant.tenant_id)
    .bind(&phone)
    .bind(reason)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError::Conflict("that number is already blocked".into()));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.stk_block.add", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "has_reason": !reason.is_empty() })),
    )
    .await?;
    let row = sqlx::query_as::<_, BlockedView>(
        "SELECT b.phone, b.reason, b.created_at, coalesce(u.display_name, u.username, u.email) AS created_by \
           FROM isp.stk_blocked_phones b LEFT JOIN isp.users u ON u.id = b.created_by \
          WHERE b.tenant_id = $1 AND b.phone = $2",
    )
    .bind(tenant.tenant_id)
    .bind(&phone)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn remove(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(phone): Path<String>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::PaymentsVerify)?;
    let phone = normalise_phone(&phone)
        .ok_or_else(|| ApiError::BadRequest("enter a valid mobile number".into()))?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsVerify,
        true,
    )
    .await?;
    let deleted =
        sqlx::query("DELETE FROM isp.stk_blocked_phones WHERE tenant_id = $1 AND phone = $2")
            .bind(tenant.tenant_id)
            .bind(&phone)
            .execute(&mut *tx)
            .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.stk_block.remove", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
