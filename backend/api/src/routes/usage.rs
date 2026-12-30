//! Data-cap usage: customers on a capped plan, how much of the cap this paid period has used.
//! Read-only. Uses the latest counters the router reported (RADIUS accounting); approximate until
//! accounting is running on a live router. Names and account numbers only.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde::Serialize;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::db;
use crate::error::ApiResult;
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct Row {
    pub customer_id: Uuid,
    pub account_number: String,
    pub name: String,
    pub plan_name: String,
    pub data_cap_mb: i32,
    pub used_mb: i64,
    pub fup_down_kbps: Option<i32>,
    pub fup_up_kbps: Option<i32>,
    pub ends_at: time::OffsetDateTime,
}

pub async fn list(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Vec<Row>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, Row>(
        "SELECT c.id AS customer_id, c.account_number, c.name, p.name AS plan_name, \
                sp.data_cap_mb, \
                (coalesce((SELECT sum(s.input_octets + s.output_octets) FROM isp.radius_sessions s \
                            WHERE s.tenant_id = c.tenant_id AND s.customer_id = c.id \
                              AND s.started_at >= sp.starts_at), 0) / 1048576)::bigint AS used_mb, \
                sp.fup_down_kbps, sp.fup_up_kbps, sp.ends_at \
           FROM isp.customers c \
           JOIN isp.subscriptions sub ON sub.tenant_id = c.tenant_id AND sub.customer_id = c.id AND sub.status = 'active' \
           JOIN LATERAL (SELECT x.* FROM isp.subscription_periods x \
                          WHERE x.tenant_id = sub.tenant_id AND x.subscription_id = sub.id \
                          ORDER BY x.ends_at DESC LIMIT 1) sp ON true \
           JOIN isp.service_plans p ON p.tenant_id = sp.tenant_id AND p.id = sp.plan_id \
          WHERE c.tenant_id = $1 AND c.status = 'active' AND sp.ends_at > now() AND sp.data_cap_mb IS NOT NULL \
          ORDER BY used_mb DESC, c.name LIMIT 500",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}
