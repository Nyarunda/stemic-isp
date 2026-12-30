//! How each router is reached, in one list: its private management address and port, and its WireGuard tunnel
//! address. Read-only. There are no public ports and no proxy rules here: reaching a router for support goes over
//! the private tunnel. No credential, fingerprint or key is returned.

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
    pub router_id: Uuid,
    pub name: String,
    pub site: String,
    pub management_ip: String,
    pub api_port: i32,
    /// None until a WireGuard peer is registered for the router.
    pub tunnel_ip: Option<String>,
}

pub async fn list(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Vec<Row>>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, Row>(
        "SELECT r.id AS router_id, r.name, r.site, host(r.management_ip) AS management_ip, r.api_port, \
                (SELECT host(w.tunnel_ip) FROM isp.wireguard_peers w WHERE w.tenant_id = r.tenant_id \
                  AND w.router_id = r.id AND w.revoked_at IS NULL ORDER BY w.created_at DESC LIMIT 1) AS tunnel_ip \
           FROM isp.routers r WHERE r.tenant_id = $1 AND r.retired_at IS NULL \
          ORDER BY lower(r.name) LIMIT 1000",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}
