//! SMS credits. Platform staff add credits to an ISP and switch enforcement on; while it is on,
//! each text that goes out uses one credit and an ISP with none left stops sending (the notice is
//! skipped with the reason "no_credits"). Buying credits by M-Pesa is not built.

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Most credits one top-up may add.
const MAX_GRANT: i32 = 100_000;

pub async fn get(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(tenant): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let row: Option<(i32, bool, String, Option<i32>, String)> = sqlx::query_as(
        "SELECT balance, enforced, source, agreed_price_minor, note \
           FROM isp.sms_credit_accounts WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let (balance, enforced, source, price, note) =
        row.unwrap_or((0, false, "own".into(), None, String::new()));
    Ok(Json(json!({
        "balance": balance, "enforced": enforced, "source": source,
        "agreed_price_minor": price, "note": note,
        "platform_provider_configured": state.config.sms_platform.is_some()
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// Credits to add (1 to 100000). Omit to leave the balance alone.
    pub add: Option<i32>,
    /// Turn enforcement on or off. Omit to leave it.
    pub enforced: Option<bool>,
    /// Who sends this ISP's texts: `own` (its own provider login) or `platform`.
    pub source: Option<String>,
    /// The price agreed per text, in cents of a shilling (0 to 100000). A record only.
    pub agreed_price_minor: Option<i32>,
    /// A short note on the agreement (at most 200 characters).
    pub note: Option<String>,
}

pub async fn change(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant): Path<Uuid>,
    Json(request): Json<Change>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    if request.add.is_none()
        && request.enforced.is_none()
        && request.source.is_none()
        && request.agreed_price_minor.is_none()
        && request.note.is_none()
    {
        return Err(ApiError::BadRequest("nothing to change".into()));
    }
    if request.add.is_some_and(|n| !(1..=MAX_GRANT).contains(&n)) {
        return Err(ApiError::BadRequest(
            "add between 1 and 100000 credits".into(),
        ));
    }
    if request
        .source
        .as_deref()
        .is_some_and(|v| !matches!(v, "own" | "platform"))
    {
        return Err(ApiError::BadRequest("source is own or platform".into()));
    }
    if request
        .agreed_price_minor
        .is_some_and(|p| !(0..=100_000).contains(&p))
    {
        return Err(ApiError::BadRequest("price must be 0 to 100000".into()));
    }
    if request
        .note
        .as_ref()
        .is_some_and(|n| n.chars().count() > 200)
    {
        return Err(ApiError::BadRequest(
            "note is at most 200 characters".into(),
        ));
    }
    if request.source.as_deref() == Some("platform") && state.config.sms_platform.is_none() {
        return Err(ApiError::Conflict(
            "the platform's SMS provider login is not set on this server".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.tenants WHERE id = $1 AND status = 'active')",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await?;
    if !live {
        return Err(ApiError::NotFound);
    }
    // An ISP moved onto the platform's provider is counted unless staff say otherwise.
    let (balance, enforced, source, price, note): (i32, bool, String, Option<i32>, String) =
        sqlx::query_as(
            "INSERT INTO isp.sms_credit_accounts (tenant_id, balance, enforced, source, agreed_price_minor, note) \
             VALUES ($1, coalesce($2, 0), coalesce($3, coalesce($4, 'own') = 'platform'), coalesce($4, 'own'), $5, coalesce($6, '')) \
             ON CONFLICT (tenant_id) DO UPDATE SET \
                 balance = isp.sms_credit_accounts.balance + coalesce($2, 0), \
                 enforced = coalesce($3, CASE WHEN $4 = 'platform' THEN true \
                                              ELSE isp.sms_credit_accounts.enforced END), \
                 source = coalesce($4, isp.sms_credit_accounts.source), \
                 agreed_price_minor = coalesce($5, isp.sms_credit_accounts.agreed_price_minor), \
                 note = coalesce($6, isp.sms_credit_accounts.note), updated_at = now() \
             RETURNING balance, enforced, source, agreed_price_minor, note",
        )
        .bind(tenant)
        .bind(request.add)
        .bind(request.enforced)
        .bind(request.source.as_deref())
        .bind(request.agreed_price_minor)
        .bind(request.note.as_deref().map(str::trim))
        .fetch_one(&mut *tx)
        .await?;
    if let Some(add) = request.add {
        sqlx::query(
            "INSERT INTO isp.sms_credit_entries (tenant_id, delta, reason, created_by) \
             VALUES ($1, $2, 'grant', $3)",
        )
        .bind(tenant)
        .bind(add)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("sms.credits.changed", Outcome::Success)
            .tenant(tenant)
            .actor(ctx.user_id)
            .target("tenant", tenant)
            .ip(meta.ip.as_deref())
            .details(json!({
                "added": request.add, "enforced": request.enforced,
                "source": request.source, "price": request.agreed_price_minor
            })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "balance": balance, "enforced": enforced, "source": source,
        "agreed_price_minor": price, "note": note
    })))
}
