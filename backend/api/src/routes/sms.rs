//! Staff settings for SMS notices (Phase 8, slice 1). The provider login is
//! write-only: it is stored encrypted, replaced rather than read, and never
//! returned, logged or audited.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::portal::kenyan_mobile;
use crate::secrets_store;
use crate::sms::ProviderCredentials;
use crate::sms_notices::{self, Kind, SECRET_NAME};
use crate::state::AppState;

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct SmsSettings {
    pub enabled: bool,
    pub brand: String,
    pub sender_id: Option<String>,
    pub receipts_enabled: bool,
    pub passes_enabled: bool,
    pub daily_cap: i32,
}

#[derive(Serialize)]
pub struct SmsOverview {
    /// The platform switch: when off, nothing is ever sent.
    pub platform_enabled: bool,
    pub settings: Option<SmsSettings>,
    pub provider_configured: bool,
    pub sent_today: i64,
    pub sent_this_month: i64,
    pub queued: i64,
    pub failed_30_days: i64,
}

pub async fn get_settings(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<SmsOverview>> {
    let tenant = ctx.require_tenant(Permission::TenantRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let settings = sqlx::query_as::<_, SmsSettings>(
        "SELECT enabled, brand, sender_id, receipts_enabled, passes_enabled, daily_cap \
           FROM isp.sms_settings WHERE tenant_id = $1",
    )
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT \
           count(*) FILTER (WHERE state = 'sent' AND sent_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'), \
           count(*) FILTER (WHERE state = 'sent' AND sent_at >= date_trunc('month', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'), \
           count(*) FILTER (WHERE state = 'queued'), \
           count(*) FILTER (WHERE state = 'failed' AND created_at > now() - interval '30 days') \
           FROM isp.sms_notices WHERE tenant_id = $1",
    )
    .bind(tenant.tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    let configured = secrets_store::list(&mut tx, tenant.tenant_id)
        .await?
        .iter()
        .any(|secret| secret.name == SECRET_NAME);
    tx.commit().await?;
    Ok(Json(SmsOverview {
        platform_enabled: state.sms.enabled(),
        settings,
        provider_configured: configured,
        sent_today: counts.0,
        sent_this_month: counts.1,
        queued: counts.2,
        failed_30_days: counts.3,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutSettings {
    pub enabled: bool,
    pub brand: String,
    #[serde(default)]
    pub sender_id: Option<String>,
    pub receipts_enabled: bool,
    pub passes_enabled: bool,
    pub daily_cap: i32,
}

pub async fn put_settings(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<PutSettings>,
) -> ApiResult<Json<SmsSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let brand = request.brand.trim().to_string();
    let brand_ok = (1..=20).contains(&brand.len())
        && brand
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'&' | b'-'));
    if !brand_ok {
        return Err(bad(
            "name must be 1 to 20 letters, digits, spaces, . & or -",
        ));
    }
    let sender = request
        .sender_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(id) = sender {
        if id.len() > 11 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(bad("sender name must be 1 to 11 letters or digits"));
        }
    }
    if !(1..=5000).contains(&request.daily_cap) {
        return Err(bad("daily limit must be 1 to 5000"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    let saved = sqlx::query_as::<_, SmsSettings>(
        "INSERT INTO isp.sms_settings (tenant_id, enabled, brand, sender_id, receipts_enabled, \
             passes_enabled, daily_cap, updated_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (tenant_id) DO UPDATE SET enabled = EXCLUDED.enabled, brand = EXCLUDED.brand, \
             sender_id = EXCLUDED.sender_id, receipts_enabled = EXCLUDED.receipts_enabled, \
             passes_enabled = EXCLUDED.passes_enabled, daily_cap = EXCLUDED.daily_cap, \
             updated_by = EXCLUDED.updated_by, updated_at = now() \
         RETURNING enabled, brand, sender_id, receipts_enabled, passes_enabled, daily_cap",
    )
    .bind(tenant.tenant_id)
    .bind(request.enabled)
    .bind(&brand)
    .bind(sender)
    .bind(request.receipts_enabled)
    .bind(request.passes_enabled)
    .bind(request.daily_cap)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.settings.put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "enabled": saved.enabled, "receipts": saved.receipts_enabled,
                "passes": saved.passes_enabled, "daily_cap": saved.daily_cap
            })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(saved))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutProvider {
    pub username: String,
    pub api_key: String,
}

/// Stores or replaces the ISP's provider login. Write-only.
pub async fn put_provider(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<PutProvider>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let credentials = ProviderCredentials {
        username: request.username.trim().to_string(),
        api_key: request.api_key.trim().to_string(),
    };
    if !credentials.valid() {
        return Err(bad(
            "username and API key must be 1 to 100 characters without spaces",
        ));
    }
    let value = serde_json::to_vec(&json!({
        "username": credentials.username, "api_key": credentials.api_key
    }))
    .map_err(|_| ApiError::Internal("provider secret".into()))?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        SECRET_NAME,
        &value,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.provider.put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestMessage {
    pub phone: String,
}

/// Queues one test message to the given number (sent by the worker like any other).
pub async fn send_test(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<TestMessage>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let phone = kenyan_mobile(&request.phone).ok_or_else(|| bad("enter a Kenyan mobile number"))?;
    if !state.sms.enabled() {
        return Err(ApiError::Conflict(
            "SMS is switched off on this platform".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        false,
    )
    .await?;
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.sms_notices WHERE tenant_id = $1 AND kind = 'test' \
            AND created_at > now() - interval '10 minutes'",
    )
    .bind(tenant.tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    if recent >= 3 {
        return Err(ApiError::RateLimited);
    }
    let reference = uuid::Uuid::new_v4().to_string();
    sms_notices::enqueue(
        &mut tx,
        &state,
        tenant.tenant_id,
        Kind::Test,
        &reference,
        &phone,
        |brand| format!("{brand}: this is a test message from your SMS settings."),
    )
    .await;
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.test", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptOut {
    pub phone: String,
    pub opted_out: bool,
}

pub async fn put_opt_out(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<OptOut>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let phone = kenyan_mobile(&request.phone).ok_or_else(|| bad("enter a Kenyan mobile number"))?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    if request.opted_out {
        sqlx::query(
            "INSERT INTO isp.sms_opt_outs (tenant_id, phone, created_by) VALUES ($1, $2, $3) \
             ON CONFLICT DO NOTHING",
        )
        .bind(tenant.tenant_id)
        .bind(&phone)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM isp.sms_opt_outs WHERE tenant_id = $1 AND phone = $2")
            .bind(tenant.tenant_id)
            .bind(&phone)
            .execute(&mut *tx)
            .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.opt_out", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "opted_out": request.opted_out })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, sqlx::FromRow)]
pub struct FailedNotice {
    pub id: uuid::Uuid,
    pub kind: String,
    pub phone: String,
    pub last_error: Option<String>,
    pub attempts: i32,
    pub created_at: String,
    /// False once the message text has been cleared (after 90 days): it cannot be sent again.
    pub can_resend: bool,
}

/// Failed notices from the last 30 days, newest first. No message text is returned.
pub async fn list_failed(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<FailedNotice>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, FailedNotice>(
        "SELECT id, kind, phone, last_error, attempts, \
                to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_at, \
                body <> '' AS can_resend \
           FROM isp.sms_notices \
          WHERE tenant_id = $1 AND state = 'failed' AND created_at > now() - interval '30 days' \
          ORDER BY created_at DESC LIMIT 100",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

/// Puts one failed notice back in the queue for a fresh three tries. The worker
/// still applies the opt-out list, the daily limit and the ISP switches.
pub async fn resend_failed(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<uuid::Uuid>,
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
    let changed = sqlx::query(
        "UPDATE isp.sms_notices SET state = 'queued', attempts = 0, last_error = NULL, \
                next_attempt_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND state = 'failed' AND body <> '' \
            AND created_at > now() - interval '30 days'",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(ApiError::Conflict(
            "this message cannot be sent again".into(),
        ));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.resend", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "notice_id": id })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}
