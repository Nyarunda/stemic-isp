//! SMS credits. Platform staff add credits to an ISP and switch enforcement on; while it is on,
//! each text that goes out uses one credit and an ISP with none left stops sending (the notice is
//! skipped with the reason "no_credits"). Buying credits by M-Pesa is not built.

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Most credits one top-up may add.
const MAX_GRANT: i32 = 100_000;

pub async fn get(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(tenant): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let row: Option<(i32, bool)> = sqlx::query_as(
        "SELECT balance, enforced FROM isp.sms_credit_accounts WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let (balance, enforced) = row.unwrap_or((0, false));
    Ok(Json(json!({ "balance": balance, "enforced": enforced })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// Credits to add (1 to 100000). Omit to leave the balance alone.
    pub add: Option<i32>,
    /// Turn enforcement on or off. Omit to leave it.
    pub enforced: Option<bool>,
}

pub async fn change(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant): Path<Uuid>,
    Json(request): Json<Change>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    if request.add.is_none() && request.enforced.is_none() {
        return Err(ApiError::BadRequest("nothing to change".into()));
    }
    if request.add.is_some_and(|n| !(1..=MAX_GRANT).contains(&n)) {
        return Err(ApiError::BadRequest(
            "add between 1 and 100000 credits".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.tenants WHERE id = $1 AND status = 'active')",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await?;
    if !live {
        return Err(ApiError::NotFound);
    }
    let (balance, enforced): (i32, bool) = sqlx::query_as(
        "INSERT INTO isp.sms_credit_accounts (tenant_id, balance, enforced) \
         VALUES ($1, coalesce($2, 0), coalesce($3, false)) \
         ON CONFLICT (tenant_id) DO UPDATE SET \
             balance = isp.sms_credit_accounts.balance + coalesce($2, 0), \
             enforced = coalesce($3, isp.sms_credit_accounts.enforced), updated_at = now() \
         RETURNING balance, enforced",
    )
    .bind(tenant)
    .bind(request.add)
    .bind(request.enforced)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(add) = request.add {
        sqlx::query(
            "INSERT INTO isp.sms_credit_entries (tenant_id, delta, reason, created_by) \
             VALUES ($1, $2, 'grant', $3)",
        )
        .bind(tenant)
        .bind(add)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.credits.changed", Outcome::Success)
            .tenant(tenant)
            .actor(ctx.user_id)
            .target("tenant", tenant)
            .ip(meta.ip.as_deref())
            .details(json!({ "added": request.add, "enforced": request.enforced })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "balance": balance, "enforced": enforced })))
}
