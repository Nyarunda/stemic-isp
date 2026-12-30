//! Copy which plans are offered at one router to another router (a second site). An administrative record only:
//! it never contacts or changes a router. Speeds reach the router through RADIUS, so nothing needs copying there.
//! It only adds links: plans already offered at the target stay, and retired plans or routers are never linked.

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyRequest {
    pub from_router_id: Uuid,
    /// True shows what would be added and changes nothing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PlanName {
    pub id: Uuid,
    pub name: String,
}

#[derive(Serialize)]
pub struct CopyResult {
    pub dry_run: bool,
    /// Plans linked to the target by this call (or that would be, on a dry run).
    pub added: Vec<PlanName>,
    /// Plans from the source that the target already offers.
    pub already: i64,
}

pub async fn copy_plans(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(target): Path<Uuid>,
    Json(request): Json<CopyRequest>,
) -> ApiResult<Json<CopyResult>> {
    let tenant = ctx.require_tenant(Permission::PlansManage)?;
    ctx.require_tenant(Permission::RoutersRead)?;
    if request.from_router_id == target {
        return Err(ApiError::BadRequest(
            "choose a different router to copy from".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    if !request.dry_run {
        auth::revalidate_tenant_mutation(
            &mut tx,
            &ctx,
            tenant.tenant_id,
            Permission::PlansManage,
            true,
        )
        .await?;
    }
    // Both routers must exist here and be live. Locked in a fixed order so a retirement cannot slip in.
    let mut ids = [request.from_router_id, target];
    ids.sort();
    let live: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.routers WHERE tenant_id = $1 AND id = ANY($2) AND retired_at IS NULL \
         ORDER BY id FOR SHARE",
    )
    .bind(tenant.tenant_id)
    .bind(&ids[..])
    .fetch_all(&mut *tx)
    .await?;
    if live.len() != 2 {
        let known: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.routers WHERE tenant_id = $1 AND id = ANY($2)",
        )
        .bind(tenant.tenant_id)
        .bind(&ids[..])
        .fetch_one(&mut *tx)
        .await?;
        return Err(if known == 2 {
            ApiError::Conflict("a retired router cannot be used".into())
        } else {
            ApiError::NotFound
        });
    }
    let to_add: Vec<PlanName> = sqlx::query_as(
        "SELECT p.id, p.name FROM isp.plan_routers pr \
           JOIN isp.service_plans p ON (p.tenant_id, p.id) = (pr.tenant_id, pr.plan_id) \
          WHERE pr.tenant_id = $1 AND pr.router_id = $2 AND p.retired_at IS NULL \
            AND NOT EXISTS (SELECT 1 FROM isp.plan_routers t \
                             WHERE t.tenant_id = pr.tenant_id AND t.plan_id = pr.plan_id AND t.router_id = $3) \
          ORDER BY p.name, p.id",
    )
    .bind(tenant.tenant_id)
    .bind(request.from_router_id)
    .bind(target)
    .fetch_all(&mut *tx)
    .await?;
    let already: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.plan_routers pr \
           JOIN isp.service_plans p ON (p.tenant_id, p.id) = (pr.tenant_id, pr.plan_id) \
          WHERE pr.tenant_id = $1 AND pr.router_id = $2 AND p.retired_at IS NULL \
            AND EXISTS (SELECT 1 FROM isp.plan_routers t \
                         WHERE t.tenant_id = pr.tenant_id AND t.plan_id = pr.plan_id AND t.router_id = $3)",
    )
    .bind(tenant.tenant_id)
    .bind(request.from_router_id)
    .bind(target)
    .fetch_one(&mut *tx)
    .await?;
    if !request.dry_run && !to_add.is_empty() {
        let plan_ids: Vec<Uuid> = to_add.iter().map(|p| p.id).collect();
        // Plans are locked in a fixed order, as in the per-plan assignment, so a retirement waits for this insert.
        sqlx::query(
            "SELECT id FROM isp.service_plans WHERE tenant_id = $1 AND id = ANY($2) AND retired_at IS NULL \
             ORDER BY id FOR SHARE",
        )
        .bind(tenant.tenant_id)
        .bind(&plan_ids)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO isp.plan_routers (tenant_id, plan_id, router_id, created_by) \
             SELECT $1::uuid, plan, $3::uuid, $4::uuid FROM unnest($2::uuid[]) AS plan \
             ON CONFLICT DO NOTHING",
        )
        .bind(tenant.tenant_id)
        .bind(&plan_ids)
        .bind(target)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("routers.plans.copy", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("router", target)
                .ip(meta.ip.as_deref())
                .details(json!({"from": request.from_router_id, "added": plan_ids})),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(CopyResult {
        dry_run: request.dry_run,
        added: to_add,
        already,
    }))
}
