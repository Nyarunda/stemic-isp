//! Service setup and service plans. Database writes only: a plan describes
//! what an ISP sells; it never contacts a router or charges anyone. Prices
//! are integer minor units (KES cents).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

// ----- service setup -----

#[derive(Serialize, sqlx::FromRow)]
pub struct ServicesView {
    pub pppoe_enabled: bool,
    pub hotspot_enabled: bool,
}

async fn load_services(conn: &mut PgConnection, tenant_id: Uuid) -> ApiResult<ServicesView> {
    let row = sqlx::query_as::<_, ServicesView>(
        "SELECT pppoe_enabled, hotspot_enabled FROM isp.service_settings WHERE tenant_id=$1",
    )
    .bind(tenant_id)
    .fetch_optional(conn)
    .await?;
    // No row means the ISP has not run setup: nothing is enabled.
    Ok(row.unwrap_or(ServicesView {
        pppoe_enabled: false,
        hotspot_enabled: false,
    }))
}

pub async fn get_services(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<ServicesView>> {
    let tenant = ctx.require_tenant(Permission::TenantRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let view = load_services(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicesRequest {
    pub pppoe_enabled: bool,
    pub hotspot_enabled: bool,
}

pub async fn put_services(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<ServicesRequest>,
) -> ApiResult<Json<ServicesView>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    // Switching a service off hides its plans from sale; it deletes nothing.
    let view = sqlx::query_as::<_, ServicesView>(
        "INSERT INTO isp.service_settings (tenant_id, pppoe_enabled, hotspot_enabled, updated_by) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id) DO UPDATE SET pppoe_enabled = EXCLUDED.pppoe_enabled, \
             hotspot_enabled = EXCLUDED.hotspot_enabled, updated_by = EXCLUDED.updated_by, \
             updated_at = now() \
         RETURNING pppoe_enabled, hotspot_enabled",
    )
    .bind(tenant.tenant_id)
    .bind(request.pppoe_enabled)
    .bind(request.hotspot_enabled)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("services.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "pppoe_enabled": view.pppoe_enabled,
                "hotspot_enabled": view.hotspot_enabled
            })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(view))
}

// ----- plans -----

#[derive(Serialize, sqlx::FromRow)]
pub struct PlanView {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub price_minor: i64,
    pub period_months: Option<i16>,
    pub duration_minutes: Option<i32>,
    pub down_kbps: i32,
    pub up_kbps: i32,
    pub data_cap_mb: Option<i32>,
    pub fup_down_kbps: Option<i32>,
    pub fup_up_kbps: Option<i32>,
    pub grace_days: i16,
    pub grace_down_kbps: Option<i32>,
    pub grace_up_kbps: Option<i32>,
    pub revision: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub retired_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

const FIELDS: &str = "id, name, kind, price_minor, period_months, duration_minutes, down_kbps, \
    up_kbps, data_cap_mb, fup_down_kbps, fup_up_kbps, grace_days, grace_down_kbps, grace_up_kbps, \
    revision, retired_at, updated_at";

/// The editable terms of a plan. The kind is chosen at creation and fixed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub name: String,
    pub price_minor: i64,
    #[serde(default)]
    pub period_months: Option<i16>,
    #[serde(default)]
    pub duration_minutes: Option<i32>,
    pub down_kbps: i32,
    pub up_kbps: i32,
    #[serde(default)]
    pub data_cap_mb: Option<i32>,
    #[serde(default)]
    pub fup_down_kbps: Option<i32>,
    #[serde(default)]
    pub fup_up_kbps: Option<i32>,
    #[serde(default)]
    pub grace_days: i16,
    #[serde(default)]
    pub grace_down_kbps: Option<i32>,
    #[serde(default)]
    pub grace_up_kbps: Option<i32>,
}

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

impl Terms {
    /// Mirrors the database constraints so the message is specific.
    pub fn validate(&self, kind: &str) -> ApiResult<()> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(bad("plan name must be 1 to 100 characters"));
        }
        if !(0..=1_000_000_000).contains(&self.price_minor) {
            return Err(bad("price is out of range"));
        }
        let speed = |value: i32| (64..=10_000_000).contains(&value);
        if !speed(self.down_kbps) || !speed(self.up_kbps) {
            return Err(bad("speeds must be between 64 kbps and 10 Gbps"));
        }
        match kind {
            "pppoe" => {
                if !self.period_months.is_some_and(|m| (1..=12).contains(&m)) {
                    return Err(bad("a monthly plan needs a period of 1 to 12 months"));
                }
                if self.duration_minutes.is_some() {
                    return Err(bad("a monthly plan has no hotspot duration"));
                }
            }
            "hotspot" => {
                if !self
                    .duration_minutes
                    .is_some_and(|m| (1..=525_600).contains(&m))
                {
                    return Err(bad(
                        "a hotspot plan needs a duration of 1 minute to 365 days",
                    ));
                }
                if self.period_months.is_some() {
                    return Err(bad("a hotspot plan has no monthly period"));
                }
                if self.grace_days != 0
                    || self.grace_down_kbps.is_some()
                    || self.grace_up_kbps.is_some()
                {
                    return Err(bad("a hotspot plan has no grace period"));
                }
            }
            _ => return Err(bad("kind must be pppoe or hotspot")),
        }
        if !(0..=30).contains(&self.grace_days) {
            return Err(bad("grace period must be 0 to 30 days"));
        }
        if self
            .data_cap_mb
            .is_some_and(|cap| !(1..=100_000_000).contains(&cap))
        {
            return Err(bad("data cap is out of range"));
        }
        let lower =
            |reduced: Option<i32>, normal: i32| reduced.is_some_and(|r| (64..normal).contains(&r));
        match (self.data_cap_mb, self.fup_down_kbps, self.fup_up_kbps) {
            (None, None, None) => {}
            (Some(_), down, up) if lower(down, self.down_kbps) && lower(up, self.up_kbps) => {}
            (Some(_), _, _) => {
                return Err(bad(
                    "after the data cap the speeds must be set, and lower than the plan speeds",
                ))
            }
            _ => return Err(bad("set a data cap to use reduced speeds after it")),
        }
        match (self.grace_down_kbps, self.grace_up_kbps) {
            (None, None) => {}
            (down, up) if lower(down, self.down_kbps) && lower(up, self.up_kbps) => {}
            _ => {
                return Err(bad(
                    "reduced grace speeds must be set for both directions, and lower than the plan speeds",
                ))
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct PlanListItem {
    #[serde(flatten)]
    pub plan: PlanView,
    /// Live (not retired) routers the plan is offered at. 0 means not assigned.
    pub router_count: i64,
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<PlanListItem>>> {
    let tenant = ctx.require_tenant(Permission::PlansRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, PlanView>(&format!(
        "SELECT {FIELDS} FROM isp.service_plans WHERE tenant_id=$1 \
         ORDER BY retired_at IS NOT NULL, lower(name), id LIMIT 500"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    let counts: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT pr.plan_id, count(*)::bigint FROM isp.plan_routers pr \
           JOIN isp.routers r ON (r.tenant_id, r.id) = (pr.tenant_id, pr.router_id) \
          WHERE pr.tenant_id = $1 AND r.retired_at IS NULL GROUP BY pr.plan_id",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let items = rows
        .into_iter()
        .map(|plan| {
            let router_count = counts
                .iter()
                .find(|(id, _)| *id == plan.id)
                .map_or(0, |(_, n)| *n);
            PlanListItem { plan, router_count }
        })
        .collect();
    Ok(Json(items))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub kind: String,
    pub terms: Terms,
}

pub async fn create(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<CreateRequest>,
) -> ApiResult<(StatusCode, Json<PlanView>)> {
    let tenant = ctx.require_tenant(Permission::PlansManage)?;
    request.terms.validate(&request.kind)?;
    let id = Uuid::new_v4();
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PlansManage,
        true,
    )
    .await?;
    let services = load_services(&mut tx, tenant.tenant_id).await?;
    let enabled = if request.kind == "pppoe" {
        services.pppoe_enabled
    } else {
        services.hotspot_enabled
    };
    if !enabled {
        return Err(ApiError::Conflict(
            "turn this service on in service setup before adding plans".into(),
        ));
    }
    let t = &request.terms;
    let row = sqlx::query_as::<_, PlanView>(&format!(
        "INSERT INTO isp.service_plans (tenant_id, id, name, kind, price_minor, period_months, \
             duration_minutes, down_kbps, up_kbps, data_cap_mb, fup_down_kbps, fup_up_kbps, \
             grace_days, grace_down_kbps, grace_up_kbps, created_by) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(t.name.trim())
    .bind(&request.kind)
    .bind(t.price_minor)
    .bind(t.period_months)
    .bind(t.duration_minutes)
    .bind(t.down_kbps)
    .bind(t.up_kbps)
    .bind(t.data_cap_mb)
    .bind(t.fup_down_kbps)
    .bind(t.fup_up_kbps)
    .bind(t.grace_days)
    .bind(t.grace_down_kbps)
    .bind(t.grace_up_kbps)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("plans.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("plan", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "kind": request.kind })),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

/// Locks the plan and returns its kind; refuses a stale revision or a plan
/// that was retired.
async fn require_current(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    id: Uuid,
    revision: i64,
) -> ApiResult<String> {
    let current: Option<(i64, Option<OffsetDateTime>, String)> = sqlx::query_as(
        "SELECT revision, retired_at, kind FROM isp.service_plans \
         WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    let (actual, retired, kind) = current.ok_or(ApiError::NotFound)?;
    if actual != revision || retired.is_some() {
        return Err(ApiError::Conflict(
            "plan changed or retired; refresh the list".into(),
        ));
    }
    Ok(kind)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    pub revision: i64,
    pub terms: Terms,
}

pub async fn update(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<UpdateRequest>,
) -> ApiResult<Json<PlanView>> {
    let tenant = ctx.require_tenant(Permission::PlansManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PlansManage,
        true,
    )
    .await?;
    let kind = require_current(&mut tx, tenant.tenant_id, id, request.revision).await?;
    request.terms.validate(&kind)?;
    let t = &request.terms;
    let row = sqlx::query_as::<_, PlanView>(&format!(
        "UPDATE isp.service_plans SET name=$3, price_minor=$4, period_months=$5, \
             duration_minutes=$6, down_kbps=$7, up_kbps=$8, data_cap_mb=$9, fup_down_kbps=$10, \
             fup_up_kbps=$11, grace_days=$12, grace_down_kbps=$13, grace_up_kbps=$14, \
             revision=revision+1, updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(t.name.trim())
    .bind(t.price_minor)
    .bind(t.period_months)
    .bind(t.duration_minutes)
    .bind(t.down_kbps)
    .bind(t.up_kbps)
    .bind(t.data_cap_mb)
    .bind(t.fup_down_kbps)
    .bind(t.fup_up_kbps)
    .bind(t.grace_days)
    .bind(t.grace_down_kbps)
    .bind(t.grace_up_kbps)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("plans.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("plan", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "revision": row.revision })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetireRequest {
    pub revision: i64,
}

pub async fn retire(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RetireRequest>,
) -> ApiResult<Json<PlanView>> {
    let tenant = ctx.require_tenant(Permission::PlansManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PlansManage,
        true,
    )
    .await?;
    require_current(&mut tx, tenant.tenant_id, id, request.revision).await?;
    let row = sqlx::query_as::<_, PlanView>(&format!(
        "UPDATE isp.service_plans SET retired_at=now(), revision=revision+1, updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("plans.retire", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("plan", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

// ----- hotspot sales counts and batch speed edit -----

#[derive(Deserialize)]
pub struct StatsQuery {
    #[serde(default)]
    pub days: Option<i32>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PlanSales {
    pub plan_id: Uuid,
    pub passes_sold: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_sold_at: Option<OffsetDateTime>,
}

/// Paid hotspot passes per plan over a window of 1 to 365 days (default 30).
/// Counts only: revenue belongs to the billing report, under billing.read.
pub async fn hotspot_sales(
    State(state): State<AppState>,
    ctx: AuthContext,
    axum::extract::Query(query): axum::extract::Query<StatsQuery>,
) -> ApiResult<Json<Vec<PlanSales>>> {
    let tenant = ctx.require_tenant(Permission::PlansRead)?;
    let days = query.days.unwrap_or(30);
    if !(1..=365).contains(&days) {
        return Err(bad("days must be between 1 and 365"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, PlanSales>(
        "SELECT plan_id, count(*)::bigint AS passes_sold, max(paid_at) AS last_sold_at \
           FROM isp.hotspot_orders \
          WHERE tenant_id=$1 AND status='paid' AND paid_at >= now() - make_interval(days => $2) \
          GROUP BY plan_id ORDER BY plan_id LIMIT 500",
    )
    .bind(tenant.tenant_id)
    .bind(days)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PlanCustomers {
    pub plan_id: Uuid,
    pub customers: i64,
}

/// Customers currently subscribed to each plan (active subscriptions only).
/// Counts only, no customer details.
pub async fn customer_counts(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<PlanCustomers>>> {
    let tenant = ctx.require_tenant(Permission::PlansRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, PlanCustomers>(
        "SELECT plan_id, count(*)::bigint AS customers \
           FROM isp.subscriptions \
          WHERE tenant_id = $1 AND status = 'active' \
          GROUP BY plan_id ORDER BY plan_id LIMIT 500",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchItem {
    pub id: Uuid,
    pub revision: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchSpeedRequest {
    pub items: Vec<BatchItem>,
    pub down_kbps: i32,
    pub up_kbps: i32,
}

/// Sets the plan speeds on several plans at once. All or nothing: every plan
/// must be current, active and still valid with the new speeds (a reduced
/// speed after a data cap or grace period must stay lower than the plan
/// speed), otherwise nothing changes.
pub async fn batch_speed(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<BatchSpeedRequest>,
) -> ApiResult<Json<Vec<PlanView>>> {
    let tenant = ctx.require_tenant(Permission::PlansManage)?;
    if request.items.is_empty() || request.items.len() > 50 {
        return Err(bad("choose 1 to 50 plans"));
    }
    let mut ids: Vec<Uuid> = request.items.iter().map(|item| item.id).collect();
    ids.sort();
    ids.dedup();
    if ids.len() != request.items.len() {
        return Err(bad("each plan can appear only once"));
    }
    // Lock in a fixed order so two concurrent batches cannot deadlock.
    let mut items = request.items;
    items.sort_by_key(|item| item.id);
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PlansManage,
        true,
    )
    .await?;
    let mut updated = Vec::with_capacity(items.len());
    for item in &items {
        let kind = require_current(&mut tx, tenant.tenant_id, item.id, item.revision).await?;
        let plan = sqlx::query_as::<_, PlanView>(&format!(
            "SELECT {FIELDS} FROM isp.service_plans WHERE tenant_id=$1 AND id=$2"
        ))
        .bind(tenant.tenant_id)
        .bind(item.id)
        .fetch_one(&mut *tx)
        .await?;
        let terms = Terms {
            name: plan.name.clone(),
            price_minor: plan.price_minor,
            period_months: plan.period_months,
            duration_minutes: plan.duration_minutes,
            down_kbps: request.down_kbps,
            up_kbps: request.up_kbps,
            data_cap_mb: plan.data_cap_mb,
            fup_down_kbps: plan.fup_down_kbps,
            fup_up_kbps: plan.fup_up_kbps,
            grace_days: plan.grace_days,
            grace_down_kbps: plan.grace_down_kbps,
            grace_up_kbps: plan.grace_up_kbps,
        };
        terms.validate(&kind).map_err(|error| match error {
            ApiError::BadRequest(message) => bad(&format!("{}: {message}", plan.name.trim())),
            other => other,
        })?;
        let row = sqlx::query_as::<_, PlanView>(&format!(
            "UPDATE isp.service_plans SET down_kbps=$3, up_kbps=$4, \
                 revision=revision+1, updated_at=now() \
             WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
        ))
        .bind(tenant.tenant_id)
        .bind(item.id)
        .bind(request.down_kbps)
        .bind(request.up_kbps)
        .fetch_one(&mut *tx)
        .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("plans.batch_speed", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("plan", item.id)
                .ip(meta.ip.as_deref())
                .details(json!({
                    "revision": row.revision,
                    "down_kbps": request.down_kbps,
                    "up_kbps": request.up_kbps
                })),
        )
        .await?;
        updated.push(row);
    }
    tx.commit().await?;
    Ok(Json(updated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monthly() -> Terms {
        Terms {
            name: "Home 5 Mbps".into(),
            price_minor: 150_000,
            period_months: Some(1),
            duration_minutes: None,
            down_kbps: 5_000,
            up_kbps: 2_000,
            data_cap_mb: None,
            fup_down_kbps: None,
            fup_up_kbps: None,
            grace_days: 3,
            grace_down_kbps: None,
            grace_up_kbps: None,
        }
    }

    fn hotspot() -> Terms {
        Terms {
            name: "1 hour".into(),
            price_minor: 2_000,
            period_months: None,
            duration_minutes: Some(60),
            grace_days: 0,
            ..monthly()
        }
    }

    #[test]
    fn valid_plans_pass() {
        assert!(monthly().validate("pppoe").is_ok());
        assert!(hotspot().validate("hotspot").is_ok());
    }

    #[test]
    fn kinds_do_not_mix_fields() {
        assert!(hotspot().validate("pppoe").is_err());
        assert!(monthly().validate("hotspot").is_err());
        let mut both = monthly();
        both.duration_minutes = Some(30);
        assert!(both.validate("pppoe").is_err());
        let mut grace = hotspot();
        grace.grace_days = 1;
        assert!(grace.validate("hotspot").is_err());
        assert!(monthly().validate("dialup").is_err());
    }

    #[test]
    fn money_and_speed_limits() {
        let mut plan = monthly();
        plan.price_minor = -1;
        assert!(plan.validate("pppoe").is_err());
        let mut plan = monthly();
        plan.down_kbps = 63;
        assert!(plan.validate("pppoe").is_err());
        let mut plan = monthly();
        plan.name = "  ".into();
        assert!(plan.validate("pppoe").is_err());
        let mut plan = monthly();
        plan.period_months = Some(13);
        assert!(plan.validate("pppoe").is_err());
        let mut plan = monthly();
        plan.grace_days = 31;
        assert!(plan.validate("pppoe").is_err());
    }

    #[test]
    fn fair_use_needs_a_cap_and_lower_speeds() {
        let mut plan = monthly();
        plan.data_cap_mb = Some(100_000);
        assert!(
            plan.validate("pppoe").is_err(),
            "cap without reduced speeds"
        );
        plan.fup_down_kbps = Some(1_000);
        plan.fup_up_kbps = Some(500);
        assert!(plan.validate("pppoe").is_ok());
        plan.fup_down_kbps = Some(5_000);
        assert!(plan.validate("pppoe").is_err(), "not lower than the plan");
        let mut orphan = monthly();
        orphan.fup_down_kbps = Some(1_000);
        orphan.fup_up_kbps = Some(500);
        assert!(orphan.validate("pppoe").is_err(), "speeds without a cap");
    }

    #[test]
    fn grace_speed_is_both_directions_and_lower() {
        let mut plan = monthly();
        plan.grace_down_kbps = Some(1_000);
        assert!(plan.validate("pppoe").is_err());
        plan.grace_up_kbps = Some(500);
        assert!(plan.validate("pppoe").is_ok());
        plan.grace_up_kbps = Some(2_000);
        assert!(plan.validate("pppoe").is_err());
    }
}

// ----- routers a plan is offered at (administrative record only) -----

#[derive(Serialize, sqlx::FromRow)]
pub struct PlanRouter {
    pub id: Uuid,
    pub name: String,
    pub site: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub retired_at: Option<OffsetDateTime>,
}

async fn plan_routers(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    plan_id: Uuid,
) -> ApiResult<Vec<PlanRouter>> {
    Ok(sqlx::query_as::<_, PlanRouter>(
        "SELECT r.id, r.name, r.site, r.retired_at FROM isp.plan_routers pr \
           JOIN isp.routers r ON (r.tenant_id, r.id) = (pr.tenant_id, pr.router_id) \
          WHERE pr.tenant_id = $1 AND pr.plan_id = $2 \
          ORDER BY r.retired_at IS NOT NULL, lower(r.name), r.id LIMIT 500",
    )
    .bind(tenant_id)
    .bind(plan_id)
    .fetch_all(conn)
    .await?)
}

pub async fn get_routers(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<PlanRouter>>> {
    let tenant = ctx.require_tenant(Permission::PlansRead)?;
    ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.service_plans WHERE tenant_id = $1 AND id = $2)",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Err(ApiError::NotFound);
    }
    let rows = plan_routers(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetRoutersRequest {
    pub router_ids: Vec<Uuid>,
}

/// Replaces the set of live routers the plan is offered at. All or nothing:
/// the whole requested set is validated before anything changes. Links to
/// retired routers are history and are left alone. Repeating the same request
/// changes nothing. This only records an association; it never contacts or
/// changes a router.
pub async fn put_routers(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<SetRoutersRequest>,
) -> ApiResult<Json<Vec<PlanRouter>>> {
    let tenant = ctx.require_tenant(Permission::PlansManage)?;
    ctx.require_tenant(Permission::RoutersRead)?;
    let mut wanted = request.router_ids;
    if wanted.len() > 100 {
        return Err(bad("choose at most 100 routers"));
    }
    wanted.sort();
    let before_dedup = wanted.len();
    wanted.dedup();
    if wanted.len() != before_dedup {
        return Err(bad("each router can appear only once"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PlansManage,
        true,
    )
    .await?;
    // A plain read tells "no such plan" from "retired" (retired plans are hidden
    // from locking reads by row-level security).
    let seen: Option<Option<OffsetDateTime>> = sqlx::query_scalar(
        "SELECT retired_at FROM isp.service_plans WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match seen {
        None => return Err(ApiError::NotFound),
        Some(Some(_)) => {
            return Err(ApiError::Conflict(
                "a retired plan cannot be assigned to routers".into(),
            ))
        }
        Some(None) => {}
    }
    // One replacement at a time per plan, and a concurrent retirement waits.
    // If the plan was retired in the meantime the lock finds nothing.
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.service_plans \
          WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Err(ApiError::Conflict(
            "a retired plan cannot be assigned to routers".into(),
        ));
    }
    // Every requested router must exist in this ISP and be live; locked so none
    // can be retired before this commits.
    let live: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.routers WHERE tenant_id = $1 AND id = ANY($2) \
            AND retired_at IS NULL ORDER BY id FOR SHARE",
    )
    .bind(tenant.tenant_id)
    .bind(&wanted)
    .fetch_all(&mut *tx)
    .await?;
    if live.len() != wanted.len() {
        return Err(ApiError::Conflict(
            "choose routers that are registered and not retired".into(),
        ));
    }
    let current: Vec<Uuid> = sqlx::query_scalar(
        "SELECT pr.router_id FROM isp.plan_routers pr \
           JOIN isp.routers r ON (r.tenant_id, r.id) = (pr.tenant_id, pr.router_id) \
          WHERE pr.tenant_id = $1 AND pr.plan_id = $2 AND r.retired_at IS NULL \
          ORDER BY pr.router_id",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let removed: Vec<Uuid> = current
        .iter()
        .filter(|router| !wanted.contains(router))
        .copied()
        .collect();
    let added: Vec<Uuid> = wanted
        .iter()
        .filter(|router| !current.contains(router))
        .copied()
        .collect();
    if !removed.is_empty() {
        sqlx::query(
            "DELETE FROM isp.plan_routers \
              WHERE tenant_id = $1 AND plan_id = $2 AND router_id = ANY($3)",
        )
        .bind(tenant.tenant_id)
        .bind(id)
        .bind(&removed)
        .execute(&mut *tx)
        .await?;
    }
    if !added.is_empty() {
        sqlx::query(
            "INSERT INTO isp.plan_routers (tenant_id, plan_id, router_id, created_by) \
             SELECT $1::uuid, $2::uuid, router, $4::uuid FROM unnest($3::uuid[]) AS router",
        )
        .bind(tenant.tenant_id)
        .bind(id)
        .bind(&added)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    }
    if !removed.is_empty() || !added.is_empty() {
        audit::record(
            &mut tx,
            &AuditEvent::new("plans.routers.set", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("plan", id)
                .ip(meta.ip.as_deref())
                .details(json!({
                    "before": current, "after": wanted, "added": added, "removed": removed
                })),
        )
        .await?;
    }
    let rows = plan_routers(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(rows))
}
