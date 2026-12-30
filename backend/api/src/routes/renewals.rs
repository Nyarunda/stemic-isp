//! Who needs to renew: customers whose paid period ends within the next few days, and customers whose last
//! period has ended. Read-only. Names and account numbers only; the phone stays on the customer's own screen.

use axum::extract::{Query, State};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct Params {
    /// `due` (default): period ends within `days`. `expired`: last period already ended.
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub days: Option<i32>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Row {
    pub customer_id: Uuid,
    pub account_number: String,
    pub name: String,
    pub plan_name: String,
    pub price_minor: i64,
    pub ends_at: time::OffsetDateTime,
}

const BASE: &str = "SELECT c.id AS customer_id, c.account_number, c.name, p.name AS plan_name, \
        sp.price_minor, sp.ends_at \
   FROM isp.customers c \
   JOIN isp.subscriptions sub ON sub.tenant_id = c.tenant_id AND sub.customer_id = c.id AND sub.status = 'active' \
   JOIN LATERAL (SELECT x.* FROM isp.subscription_periods x \
                  WHERE x.tenant_id = sub.tenant_id AND x.subscription_id = sub.id \
                  ORDER BY x.ends_at DESC LIMIT 1) sp ON true \
   JOIN isp.service_plans p ON p.tenant_id = sp.tenant_id AND p.id = sp.plan_id \
  WHERE c.tenant_id = $1 AND c.status = 'active' ";

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(q): Query<Params>,
) -> ApiResult<Json<Vec<Row>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let days = q.days.unwrap_or(5);
    if !(1..=60).contains(&days) {
        return Err(ApiError::BadRequest("days must be 1 to 60".into()));
    }
    let tail = match q.view.as_deref().unwrap_or("due") {
        "due" => {
            "AND sp.ends_at > now() AND sp.ends_at <= now() + make_interval(days => $2) \
             ORDER BY sp.ends_at ASC LIMIT 500"
        }
        "expired" => "AND sp.ends_at <= now() AND $2 > 0 ORDER BY sp.ends_at DESC LIMIT 500",
        _ => return Err(ApiError::BadRequest("view must be due or expired".into())),
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, Row>(&format!("{BASE}{tail}"))
        .bind(tenant.tenant_id)
        .bind(days)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(rows))
}
