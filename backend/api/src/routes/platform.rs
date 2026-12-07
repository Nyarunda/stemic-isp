//! Platform administration (our own staff): ISP organisations.

use axum::extract::State;
use axum::Json;
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::auth::{AuthContext, PlatformPermission};
use crate::db;
use crate::error::ApiResult;
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct TenantSummary {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub members: i64,
}

pub async fn list_tenants(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<TenantSummary>>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let rows = sqlx::query_as::<_, TenantSummary>(
        "SELECT t.id, t.slug, t.display_name, t.status, t.created_at, \
                (SELECT count(*) FROM isp.memberships m WHERE m.tenant_id = t.id) AS members \
         FROM isp.tenants t ORDER BY t.created_at DESC LIMIT 500",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}
