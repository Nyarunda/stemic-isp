//! SMS campaigns and saved templates. Staff write one message and pick a group; each number is
//! queued as an ordinary notice, so the ISP's SMS switch, opt-outs, daily cap, quiet hours and the
//! provider login all apply. A number is texted at most once per campaign.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::sms;
use crate::state::AppState;

/// Largest group one campaign may reach.
const MAX_RECIPIENTS: i64 = 2_000;

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn clean(name: &str, label: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(bad(&format!("{label} must be 1 to 60 characters")));
    }
    Ok(name.to_string())
}

fn clean_body(body: &str) -> ApiResult<String> {
    let body = body.trim();
    if body.is_empty() || !sms::valid_text(body) {
        return Err(bad("write a message of up to 160 plain characters"));
    }
    Ok(body.to_string())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Template {
    pub id: Uuid,
    pub name: String,
    pub body: String,
}

pub async fn list_templates(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<Template>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, Template>(
        "SELECT id, name, body FROM isp.sms_templates WHERE tenant_id = $1 ORDER BY name LIMIT 100",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTemplate {
    pub name: String,
    pub body: String,
}

pub async fn create_template(
    State(state): State<AppState>,
    ctx: AuthContext,
    Json(request): Json<NewTemplate>,
) -> ApiResult<(StatusCode, Json<Template>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let name = clean(&request.name, "name")?;
    let body = clean_body(&request.body)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.sms_templates WHERE tenant_id = $1")
            .bind(tenant.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= 100 {
        return Err(ApiError::Conflict(
            "delete a template before adding another".into(),
        ));
    }
    let row = sqlx::query_as::<_, Template>(
        "INSERT INTO isp.sms_templates (tenant_id, name, body, created_by) VALUES ($1, $2, $3, $4) \
         RETURNING id, name, body",
    )
    .bind(tenant.tenant_id)
    .bind(&name)
    .bind(&body)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn delete_template(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    let gone = sqlx::query("DELETE FROM isp.sms_templates WHERE tenant_id = $1 AND id = $2")
        .bind(tenant.tenant_id)
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    if gone == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Campaign {
    pub id: Uuid,
    pub name: String,
    pub body: String,
    pub audience: String,
    pub recipients: i32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub async fn list_campaigns(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<Campaign>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, Campaign>(
        "SELECT id, name, body, audience, recipients, created_at FROM isp.sms_campaigns \
          WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewCampaign {
    pub name: String,
    pub body: String,
    /// `all_customers` or `hotspot_buyers` (paid a hotspot pass in the last 90 days).
    pub audience: String,
}

/// Numbers in the chosen group, minus opt-outs, as `(sql)`; `$1` is the tenant.
fn audience_sql(audience: &str) -> Option<&'static str> {
    match audience {
        "all_customers" => Some(
            "SELECT DISTINCT c.phone FROM isp.customers c WHERE c.tenant_id = $1 \
               AND c.closed_at IS NULL AND c.phone ~ '^\\+254[17][0-9]{8}$'",
        ),
        "hotspot_buyers" => Some(
            "SELECT DISTINCT o.phone FROM isp.hotspot_orders o WHERE o.tenant_id = $1 \
               AND o.status = 'paid' AND o.paid_at > now() - interval '90 days'",
        ),
        _ => None,
    }
}

pub async fn create_campaign(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<NewCampaign>,
) -> ApiResult<(StatusCode, Json<Campaign>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let name = clean(&request.name, "name")?;
    let body = clean_body(&request.body)?;
    let group = audience_sql(&request.audience).ok_or_else(|| bad("choose who to send to"))?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    let on: bool = sqlx::query_scalar(
        "SELECT coalesce((SELECT enabled FROM isp.sms_settings WHERE tenant_id = $1), false)",
    )
    .bind(tenant.tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    if !on {
        return Err(ApiError::Conflict(
            "turn SMS notices on before sending a campaign".into(),
        ));
    }
    let eligible: i64 = sqlx::query_scalar(&format!(
        "SELECT count(*) FROM ({group}) g WHERE NOT EXISTS \
           (SELECT 1 FROM isp.sms_opt_outs x WHERE x.tenant_id = $1 AND x.phone = g.phone)"
    ))
    .bind(tenant.tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    if eligible == 0 {
        return Err(bad("nobody in that group can be texted"));
    }
    if eligible > MAX_RECIPIENTS {
        return Err(bad("that group is too large for one campaign"));
    }
    let id = Uuid::new_v4();
    let queued = sqlx::query(&format!(
        "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body) \
         SELECT $1, 'campaign', 'campaign:' || $2::text || ':' || right(g.phone, 9), g.phone, $3 \
           FROM ({group}) g WHERE NOT EXISTS \
             (SELECT 1 FROM isp.sms_opt_outs x WHERE x.tenant_id = $1 AND x.phone = g.phone) \
         ON CONFLICT (tenant_id, kind, event_ref) DO NOTHING"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&body)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let row = sqlx::query_as::<_, Campaign>(
        "INSERT INTO isp.sms_campaigns (tenant_id, id, name, body, audience, recipients, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         RETURNING id, name, body, audience, recipients, created_at",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&name)
    .bind(&body)
    .bind(&request.audience)
    .bind(queued as i32)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.campaign.created", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("sms_campaign", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "audience": request.audience, "recipients": queued })),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}
