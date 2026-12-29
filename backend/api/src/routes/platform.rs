//! Platform administration (our own staff): ISP organisations.

use axum::extract::{Query, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::auth::{AuthContext, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct TenantSummary {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub account_no: String,
    pub contact_phone: Option<String>,
    /// The first web address of this ISP, if one is set.
    pub host: Option<String>,
    /// The platform staff member who created it (absent for ISPs made before this was recorded).
    pub created_by: Option<String>,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub members: i64,
}

#[derive(Deserialize)]
pub struct TenantListQuery {
    pub q: Option<String>,
    pub status: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

const DEFAULT_PAGE: i64 = 25;
const MAX_PAGE: i64 = 100;

/// `created_at` in microseconds and the id: a stable position in the newest-first order.
fn parse_cursor(raw: &str) -> Option<(OffsetDateTime, Uuid)> {
    let (micros, id) = raw.split_once('.')?;
    let micros: i128 = micros.parse().ok()?;
    let at = OffsetDateTime::from_unix_timestamp_nanos(micros.checked_mul(1000)?).ok()?;
    Some((at, Uuid::parse_str(id).ok()?))
}

fn make_cursor(row: &TenantSummary) -> String {
    format!(
        "{}.{}",
        row.created_at.unix_timestamp_nanos() / 1000,
        row.id
    )
}

/// ISP organisations, newest first, one page at a time. Search matches the
/// name or slug; the count and the page are computed in the database so the
/// list stays quick with tens of thousands of organisations.
pub async fn list_tenants(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<TenantListQuery>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let status = match query.status.as_deref() {
        None | Some("") => None,
        Some(s @ ("active" | "paused" | "closed" | "pending_owner")) => Some(s.to_string()),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "status must be active, paused, closed or pending_owner".into(),
            ))
        }
    };
    let search = query.q.as_deref().map(str::trim).unwrap_or("");
    if search.chars().count() > 60 || search.chars().any(char::is_control) {
        return Err(ApiError::BadRequest("search is too long".into()));
    }
    // Escape LIKE wildcards so a typed % or _ is just a character.
    let pattern = (!search.is_empty()).then(|| {
        let escaped = search
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("%{escaped}%")
    });
    let limit = query.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let cursor = match query.cursor.as_deref() {
        None | Some("") => None,
        Some(raw) => {
            Some(parse_cursor(raw).ok_or_else(|| ApiError::BadRequest("invalid cursor".into()))?)
        }
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.tenants t \
          WHERE ($1::text IS NULL OR t.status = $1) \
            AND ($2::text IS NULL OR t.slug ILIKE $2 OR t.display_name ILIKE $2 OR t.account_no ILIKE $2 OR t.contact_phone ILIKE $2)",
    )
    .bind(&status)
    .bind(&pattern)
    .fetch_one(&mut *tx)
    .await?;
    let mut rows = sqlx::query_as::<_, TenantSummary>(
        "WITH page AS ( \
            SELECT t.id, t.slug, t.display_name, t.account_no, t.contact_phone, t.status, t.created_at FROM isp.tenants t \
             WHERE ($1::text IS NULL OR t.status = $1) \
               AND ($2::text IS NULL OR t.slug ILIKE $2 OR t.display_name ILIKE $2 OR t.account_no ILIKE $2 OR t.contact_phone ILIKE $2) \
               AND ($3::timestamptz IS NULL OR (t.created_at, t.id) < ($3, $4)) \
             ORDER BY t.created_at DESC, t.id DESC LIMIT $5) \
         SELECT p.id, p.slug, p.display_name, p.account_no, p.contact_phone, p.status, p.created_at, \
                (SELECT h.host FROM isp.tenant_hosts h WHERE h.tenant_id = p.id \
                  ORDER BY (h.kind = 'custom') DESC, h.created_at LIMIT 1) AS host, \
                (SELECT u.display_name FROM isp.audit_log a JOIN isp.users u ON u.id = a.actor_user_id \
                  WHERE a.tenant_id = p.id AND a.action = 'platform.tenant_create' \
                  ORDER BY a.occurred_at LIMIT 1) AS created_by, \
                (SELECT count(*) FROM isp.memberships m WHERE m.tenant_id = p.id) AS members \
           FROM page p ORDER BY p.created_at DESC, p.id DESC",
    )
    .bind(&status)
    .bind(&pattern)
    .bind(cursor.map(|c| c.0))
    .bind(cursor.map_or_else(Uuid::nil, |c| c.1))
    .bind(limit + 1)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    rows.truncate(usize::try_from(limit).unwrap_or(0));
    let next = if more {
        rows.last().map(make_cursor)
    } else {
        None
    };
    Ok(Json(
        json!({ "items": rows, "total": total, "next_cursor": next }),
    ))
}

#[derive(Deserialize)]
pub struct ContactRequest {
    /// A mobile number, or empty to clear it.
    pub contact_phone: String,
}

/// Sets or clears the ISP's contact mobile number. The number is never written to
/// the audit log; the entry records only that it was set or cleared.
pub async fn update_contact(
    State(state): State<AppState>,
    meta: crate::auth::ClientMeta,
    ctx: AuthContext,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
    Json(request): Json<ContactRequest>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    let phone = parse_contact_phone(&request.contact_phone)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let changed = sqlx::query("UPDATE isp.tenants SET contact_phone = $2 WHERE id = $1")
        .bind(id)
        .bind(&phone)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(ApiError::NotFound);
    }
    crate::audit::record(
        &mut tx,
        &crate::audit::AuditEvent::new("platform.tenant_contact", crate::audit::Outcome::Success)
            .tenant(id)
            .actor(ctx.user_id)
            .platform()
            .target("tenant", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "set": phone.is_some() })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "contact_phone": phone })))
}

#[derive(Deserialize)]
pub struct TenantUpdate {
    pub display_name: Option<String>,
    /// `paused`, `active` (from paused) or `closed`.
    pub status: Option<String>,
}

/// Renames an ISP or pauses, reactivates or closes it. Pausing or closing ends access
/// for the ISP's staff straight away (a session needs an active ISP). Closing cannot be undone
/// here, and no data is deleted.
pub async fn update_tenant(
    State(state): State<AppState>,
    meta: crate::auth::ClientMeta,
    ctx: AuthContext,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
    Json(request): Json<TenantUpdate>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    let name = request
        .display_name
        .as_deref()
        .map(crate::routes::validate::validate_display_name)
        .transpose()?;
    let status = match request.status.as_deref() {
        None => None,
        Some(s @ ("paused" | "active" | "closed")) => Some(s.to_string()),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "status must be paused, active or closed".into(),
            ))
        }
    };
    if name.is_none() && status.is_none() {
        return Err(ApiError::BadRequest("nothing to change".into()));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM isp.tenants WHERE id = $1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Err(ApiError::NotFound);
    }
    if let Some(name) = &name {
        sqlx::query("UPDATE isp.tenants SET display_name = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(status) = &status {
        let changed = sqlx::query(
            "UPDATE isp.tenants SET status = $2 WHERE id = $1 AND ( \
                ($2 = 'paused' AND status = 'active') \
             OR ($2 = 'active' AND status = 'paused') \
             OR ($2 = 'closed' AND status IN ('active', 'paused', 'pending_owner')))",
        )
        .bind(id)
        .bind(status)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(ApiError::Conflict(
                "that change is not allowed from the ISP's current status".into(),
            ));
        }
    }
    crate::audit::record(
        &mut tx,
        &crate::audit::AuditEvent::new("platform.tenant_update", crate::audit::Outcome::Success)
            .tenant(id)
            .actor(ctx.user_id)
            .platform()
            .target("tenant", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "renamed": name.is_some(), "status": status })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true })))
}

/// Empty clears the number; anything else must be a valid mobile number.
pub fn parse_contact_phone(input: &str) -> ApiResult<Option<String>> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    crate::auth::identifier::normalise_phone(input)
        .map(Some)
        .ok_or_else(|| ApiError::BadRequest("enter a valid mobile number".into()))
}

/// Months of ISP sign-ups shown in the chart, this month included.
const OVERVIEW_MONTHS: i32 = 6;

/// Platform overview for our own staff: how many ISP organisations there are, how
/// they are doing and how fast the list grows. Only counts the platform may already
/// read; no customer, payment or message data from any ISP is touched.
pub async fn overview(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let (total, active, paused, closed, pending_owner, new_30): (i64, i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT count(*), \
                    count(*) FILTER (WHERE status = 'active'), \
                    count(*) FILTER (WHERE status = 'paused'), \
                    count(*) FILTER (WHERE status = 'closed'), \
                    count(*) FILTER (WHERE status = 'pending_owner'), \
                    count(*) FILTER (WHERE created_at > now() - interval '30 days') \
               FROM isp.tenants",
        )
        .fetch_one(&mut *tx)
        .await?;
    // Organisations that are live but have nobody who can sign in.
    let without_staff: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.tenants t WHERE t.status = 'active' \
            AND NOT EXISTS (SELECT 1 FROM isp.memberships m WHERE m.tenant_id = t.id)",
    )
    .fetch_one(&mut *tx)
    .await?;
    let (open_invites, expiring_soon): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE expires_at < now() + interval '24 hours') \
           FROM isp.invitations \
          WHERE issued_as_platform AND accepted_at IS NULL AND revoked_at IS NULL \
            AND expires_at > now()",
    )
    .fetch_one(&mut *tx)
    .await?;
    let platform_staff: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.users WHERE is_platform_staff AND status = 'active'",
    )
    .fetch_one(&mut *tx)
    .await?;
    // One row per calendar month in Nairobi time, zero-filled, oldest first.
    let months: Vec<(String, i64)> = sqlx::query_as(
        "WITH m AS ( \
            SELECT generate_series( \
                     date_trunc('month', now() AT TIME ZONE 'Africa/Nairobi') \
                       - make_interval(months => $1 - 1), \
                     date_trunc('month', now() AT TIME ZONE 'Africa/Nairobi'), \
                     interval '1 month') AS month) \
         SELECT to_char(m.month, 'YYYY-MM'), \
                (SELECT count(*) FROM isp.tenants t \
                  WHERE date_trunc('month', t.created_at AT TIME ZONE 'Africa/Nairobi') = m.month) \
           FROM m ORDER BY m.month",
    )
    .bind(OVERVIEW_MONTHS)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "tenants": { "total": total, "active": active, "paused": paused, "closed": closed,
                     "pending_owner": pending_owner, "new_30_days": new_30,
                     "active_without_staff": without_staff },
        "invitations": { "open": open_invites, "expiring_24h": expiring_soon },
        "platform_staff": platform_staff,
        "signups": months.into_iter()
            .map(|(month, count)| json!({ "month": month, "count": count }))
            .collect::<Vec<_>>(),
    })))
}
