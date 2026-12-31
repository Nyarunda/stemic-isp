//! Leads: people who asked about service and are not customers yet. Staff note them, follow up and mark
//! the outcome. Phone numbers are never written to the audit log. Nothing here touches billing or routers.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::identifier::normalise_phone;
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const SOURCES: [&str; 5] = ["walk_in", "referral", "call", "social", "other"];
const STATUSES: [&str; 5] = ["new", "contacted", "visit_booked", "won", "lost"];

#[derive(Serialize, sqlx::FromRow)]
pub struct LeadView {
    pub id: Uuid,
    pub name: String,
    pub phone: String,
    pub area: String,
    pub interest: String,
    pub source: String,
    pub status: String,
    pub follow_up_on: Option<String>,
    pub note: String,
    pub created_at: time::OffsetDateTime,
}

const SELECT: &str = "SELECT id, name, phone, area, interest, source, status, \
        to_char(follow_up_on, 'YYYY-MM-DD') AS follow_up_on, note, created_at \
   FROM isp.leads";

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<LeadView>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, LeadView>(&format!(
        "{SELECT} WHERE tenant_id = $1 \
          ORDER BY (status IN ('won', 'lost')), follow_up_on NULLS LAST, created_at DESC LIMIT 300"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewLead {
    pub name: String,
    pub phone: String,
    #[serde(default)]
    pub area: String,
    #[serde(default)]
    pub interest: String,
    #[serde(default = "other")]
    pub source: String,
    #[serde(default)]
    pub follow_up_on: Option<String>,
    #[serde(default)]
    pub note: String,
}

fn other() -> String {
    "other".into()
}

fn parse_date(text: &str) -> ApiResult<time::Date> {
    time::Date::parse(
        text.trim(),
        &time::macros::format_description!("[year]-[month]-[day]"),
    )
    .map_err(|_| ApiError::BadRequest("pick a valid follow-up date".into()))
}

fn short(label: &str, value: &str, max: usize) -> ApiResult<String> {
    let value = value.trim();
    if value.chars().count() > max {
        return Err(ApiError::BadRequest(format!(
            "{label} is at most {max} characters"
        )));
    }
    Ok(value.to_string())
}

pub async fn create(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<NewLead>,
) -> ApiResult<(StatusCode, Json<LeadView>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let name = short("the name", &request.name, 100)?;
    if name.is_empty() {
        return Err(ApiError::BadRequest("enter a name".into()));
    }
    let phone = normalise_phone(&request.phone)
        .ok_or_else(|| ApiError::BadRequest("enter a valid phone number".into()))?;
    let area = short("the area", &request.area, 100)?;
    let interest = short("the interest", &request.interest, 100)?;
    let note = short("the note", &request.note, 300)?;
    if !SOURCES.contains(&request.source.as_str()) {
        return Err(ApiError::BadRequest(
            "choose where the lead came from".into(),
        ));
    }
    let follow_up = request
        .follow_up_on
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .map(parse_date)
        .transpose()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.leads (tenant_id, id, name, phone, area, interest, source, follow_up_on, note, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&name)
    .bind(&phone)
    .bind(&area)
    .bind(&interest)
    .bind(&request.source)
    .bind(follow_up)
    .bind(&note)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("leads.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("lead", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "source": request.source })),
    )
    .await?;
    let row = sqlx::query_as::<_, LeadView>(&format!("{SELECT} WHERE tenant_id = $1 AND id = $2"))
        .bind(tenant.tenant_id)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub status: String,
    #[serde(default)]
    pub follow_up_on: Option<String>,
    #[serde(default)]
    pub note: String,
}

pub async fn update(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<Update>,
) -> ApiResult<Json<LeadView>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    if !STATUSES.contains(&request.status.as_str()) {
        return Err(ApiError::BadRequest("choose a status".into()));
    }
    let note = short("the note", &request.note, 300)?;
    let follow_up = request
        .follow_up_on
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .map(parse_date)
        .transpose()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let done = sqlx::query(
        "UPDATE isp.leads SET status = $3, follow_up_on = $4, note = $5, updated_at = now() \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&request.status)
    .bind(follow_up)
    .bind(&note)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("leads.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("lead", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "status": request.status })),
    )
    .await?;
    let row = sqlx::query_as::<_, LeadView>(&format!("{SELECT} WHERE tenant_id = $1 AND id = $2"))
        .bind(tenant.tenant_id)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(row))
}
