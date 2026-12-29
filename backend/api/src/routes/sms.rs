//! Staff settings for SMS notices (Phase 8, slice 1). The provider login is
//! write-only: it is stored encrypted, replaced rather than read, and never
//! returned, logged or audited.

use axum::extract::{Path, Query, State};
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
    pub invoice_due_enabled: bool,
    pub invoice_overdue_enabled: bool,
    pub expiry_enabled: bool,
    pub due_days_before: i32,
    pub overdue_days_after: i32,
    pub expiry_days_before: i32,
}

const SETTINGS_COLS: &str = "enabled, brand, sender_id, receipts_enabled, passes_enabled, \
    daily_cap, invoice_due_enabled, invoice_overdue_enabled, expiry_enabled, \
    due_days_before, overdue_days_after, expiry_days_before";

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
    /// Credits left, when the platform counts this ISP's texts.
    pub credits: Option<i32>,
    /// `own` (the ISP's provider login) or `platform` (texts are sent through the platform).
    pub source: String,
}

pub async fn get_settings(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<SmsOverview>> {
    let tenant = ctx.require_tenant(Permission::TenantRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let settings = sqlx::query_as::<_, SmsSettings>(&format!(
        "SELECT {SETTINGS_COLS} FROM isp.sms_settings WHERE tenant_id = $1"
    ))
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
    let account: Option<(i32, bool, String)> = sqlx::query_as(
        "SELECT balance, enforced, source FROM isp.sms_credit_accounts WHERE tenant_id = $1",
    )
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let credits = account.as_ref().filter(|a| a.1).map(|a| a.0);
    let source = account.map_or_else(|| "own".to_string(), |a| a.2);
    tx.commit().await?;
    Ok(Json(SmsOverview {
        platform_enabled: state.sms.enabled(),
        settings,
        provider_configured: if source == "platform" {
            state.config.sms_platform.is_some()
        } else {
            configured
        },
        sent_today: counts.0,
        sent_this_month: counts.1,
        queued: counts.2,
        failed_30_days: counts.3,
        credits,
        source,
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
    /// The reminder switches and lead times are optional: left out, they keep
    /// their current value (off, and 3 days, for a new ISP).
    #[serde(default)]
    pub invoice_due_enabled: Option<bool>,
    #[serde(default)]
    pub invoice_overdue_enabled: Option<bool>,
    #[serde(default)]
    pub expiry_enabled: Option<bool>,
    #[serde(default)]
    pub due_days_before: Option<i32>,
    #[serde(default)]
    pub overdue_days_after: Option<i32>,
    #[serde(default)]
    pub expiry_days_before: Option<i32>,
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
    let in_range = |value: Option<i32>, max: i32| value.is_none_or(|v| (1..=max).contains(&v));
    if !in_range(request.due_days_before, 14)
        || !in_range(request.overdue_days_after, 30)
        || !in_range(request.expiry_days_before, 14)
    {
        return Err(bad("reminder days must be 1 to 14 (30 for overdue)"));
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
    let saved = sqlx::query_as::<_, SmsSettings>(&format!(
        "INSERT INTO isp.sms_settings (tenant_id, enabled, brand, sender_id, receipts_enabled, \
             passes_enabled, daily_cap, updated_by, invoice_due_enabled, invoice_overdue_enabled, \
             expiry_enabled, due_days_before, overdue_days_after, expiry_days_before) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, coalesce($9, false), coalesce($10, false), \
             coalesce($11, false), coalesce($12, 3), coalesce($13, 3), coalesce($14, 3)) \
         ON CONFLICT (tenant_id) DO UPDATE SET enabled = EXCLUDED.enabled, brand = EXCLUDED.brand, \
             sender_id = EXCLUDED.sender_id, receipts_enabled = EXCLUDED.receipts_enabled, \
             passes_enabled = EXCLUDED.passes_enabled, daily_cap = EXCLUDED.daily_cap, \
             invoice_due_enabled = coalesce($9, isp.sms_settings.invoice_due_enabled), \
             invoice_overdue_enabled = coalesce($10, isp.sms_settings.invoice_overdue_enabled), \
             expiry_enabled = coalesce($11, isp.sms_settings.expiry_enabled), \
             due_days_before = coalesce($12, isp.sms_settings.due_days_before), \
             overdue_days_after = coalesce($13, isp.sms_settings.overdue_days_after), \
             expiry_days_before = coalesce($14, isp.sms_settings.expiry_days_before), \
             updated_by = EXCLUDED.updated_by, updated_at = now() \
         RETURNING {SETTINGS_COLS}"
    ))
    .bind(tenant.tenant_id)
    .bind(request.enabled)
    .bind(&brand)
    .bind(sender)
    .bind(request.receipts_enabled)
    .bind(request.passes_enabled)
    .bind(request.daily_cap)
    .bind(ctx.user_id)
    .bind(request.invoice_due_enabled)
    .bind(request.invoice_overdue_enabled)
    .bind(request.expiry_enabled)
    .bind(request.due_days_before)
    .bind(request.overdue_days_after)
    .bind(request.expiry_days_before)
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
                "passes": saved.passes_enabled, "daily_cap": saved.daily_cap,
                "invoice_due": saved.invoice_due_enabled,
                "invoice_overdue": saved.invoice_overdue_enabled,
                "expiry": saved.expiry_enabled,
                "due_days": saved.due_days_before, "overdue_days": saved.overdue_days_after,
                "expiry_days": saved.expiry_days_before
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
pub struct MessageRow {
    pub id: uuid::Uuid,
    pub kind: String,
    pub phone: String,
    pub state: String,
    pub attempts: i32,
    /// A short code such as `provider` or `no_credentials`; never provider text.
    pub last_error: Option<String>,
    pub created_at: String,
    pub sent_at: Option<String>,
    pub resends: i64,
    /// Failed, text still held, inside 30 days and under the resend limit.
    pub can_resend: bool,
}

#[derive(Deserialize)]
pub struct MessageFilter {
    pub state: Option<String>,
    pub kind: Option<String>,
    /// Inclusive dates, `YYYY-MM-DD` (UTC).
    pub from: Option<String>,
    pub to: Option<String>,
}

const RESEND_LIMIT: i64 = 2;

fn valid_date(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(|v| {
        v.len() == 10
            && v.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
    })
}

/// Messages of the last 90 days, newest first, optionally filtered. No message
/// text is returned. `resends` counts staff resends from the audit trail.
pub async fn list_messages(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(filter): Query<MessageFilter>,
) -> ApiResult<Json<Vec<MessageRow>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    if filter
        .state
        .as_deref()
        .is_some_and(|v| !matches!(v, "queued" | "sent" | "failed" | "skipped"))
        || filter.kind.as_deref().is_some_and(|v| {
            !matches!(
                v,
                "payment_receipt"
                    | "hotspot_pass"
                    | "test"
                    | "invoice_due"
                    | "invoice_overdue"
                    | "subscription_expiry"
                    | "campaign"
            )
        })
        || !valid_date(&filter.from)
        || !valid_date(&filter.to)
    {
        return Err(bad("unknown filter"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, MessageRow>(
        "SELECT n.id, n.kind, n.phone, n.state, n.attempts, n.last_error, \
                to_char(n.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_at, \
                to_char(n.sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS sent_at, \
                r.resends, \
                (n.state = 'failed' AND n.body <> '' AND n.created_at > now() - interval '30 days' \
                 AND r.resends < $6) AS can_resend \
           FROM isp.sms_notices n \
           CROSS JOIN LATERAL (SELECT count(*) AS resends FROM isp.audit_log a \
                WHERE a.tenant_id = n.tenant_id AND a.action = 'sms.resend' \
                  AND a.details->>'notice_id' = n.id::text) r \
          WHERE n.tenant_id = $1 \
            AND ($2::text IS NULL OR n.state = $2) AND ($3::text IS NULL OR n.kind = $3) \
            AND ($4::date IS NULL OR n.created_at >= ($4::date)::timestamp AT TIME ZONE 'UTC') \
            AND ($5::date IS NULL OR n.created_at < (($5::date) + 1)::timestamp AT TIME ZONE 'UTC') \
          ORDER BY n.created_at DESC LIMIT 200",
    )
    .bind(tenant.tenant_id)
    .bind(filter.state.as_deref())
    .bind(filter.kind.as_deref())
    .bind(filter.from.as_deref())
    .bind(filter.to.as_deref())
    .bind(RESEND_LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResendRequest {
    /// Required when the provider gave no clear answer: the message may already
    /// have been delivered, so sending again can reach the customer twice.
    #[serde(default)]
    pub confirm_possible_duplicate: bool,
}

/// Puts one failed notice back in the queue for a fresh three tries, after
/// re-checking the platform and ISP switches, the provider login and the
/// recipient's opt-out. Audited; at most two resends per message.
pub async fn resend_failed(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<uuid::Uuid>,
    Json(request): Json<ResendRequest>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let conflict = |m: &str| ApiError::Conflict(m.into());
    if !state.sms.enabled() {
        return Err(conflict("SMS is switched off on this platform"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    // Lock the row so two staff clicking together queue it once.
    let notice: Option<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT kind, phone, state, last_error FROM isp.sms_notices \
          WHERE tenant_id = $1 AND id = $2 AND body <> '' \
            AND created_at > now() - interval '30 days' FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((kind, phone, notice_state, last_error)) = notice else {
        return Err(conflict("this message cannot be sent again"));
    };
    if notice_state != "failed" {
        return Err(conflict("only a failed message can be sent again"));
    }
    let settings: Option<(bool, bool, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT enabled, receipts_enabled, passes_enabled, invoice_due_enabled, \
                invoice_overdue_enabled, expiry_enabled \
           FROM isp.sms_settings WHERE tenant_id = $1",
    )
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((enabled, receipts, passes, due, overdue, expiry)) = settings else {
        return Err(conflict("SMS notices are not set up for this ISP"));
    };
    let wanted = match kind.as_str() {
        "payment_receipt" => receipts,
        "hotspot_pass" => passes,
        "invoice_due" => due,
        "invoice_overdue" => overdue,
        "subscription_expiry" => expiry,
        _ => true,
    };
    if !enabled || !wanted {
        return Err(conflict("this kind of notice is switched off"));
    }
    let configured = secrets_store::list(&mut tx, tenant.tenant_id)
        .await?
        .iter()
        .any(|secret| secret.name == SECRET_NAME);
    if !configured {
        return Err(conflict("add the SMS provider login first"));
    }
    let opted_out: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM isp.sms_opt_outs WHERE tenant_id = $1 AND phone = $2)",
    )
    .bind(tenant.tenant_id)
    .bind(&phone)
    .fetch_one(&mut *tx)
    .await?;
    if opted_out && kind != "test" {
        return Err(conflict("this number has opted out of notices"));
    }
    let resends: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.audit_log WHERE tenant_id = $1 AND action = 'sms.resend' \
            AND details->>'notice_id' = $2",
    )
    .bind(tenant.tenant_id)
    .bind(id.to_string())
    .fetch_one(&mut *tx)
    .await?;
    if resends >= RESEND_LIMIT {
        return Err(conflict("this message has already been sent again twice"));
    }
    if last_error.as_deref() == Some("provider") && !request.confirm_possible_duplicate {
        return Err(conflict(
            "the provider gave no clear answer, so this may already have been delivered; confirm to send again",
        ));
    }
    let changed = sqlx::query(
        "UPDATE isp.sms_notices SET state = 'queued', attempts = 0, last_error = NULL, \
                next_attempt_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND state = 'failed'",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(conflict("this message cannot be sent again"));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.resend", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "notice_id": id, "previous_error": last_error,
                "confirmed_duplicate_risk": request.confirm_possible_duplicate
            })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}
