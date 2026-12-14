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
            AND ($2::text IS NULL OR t.slug ILIKE $2 OR t.display_name ILIKE $2)",
    )
    .bind(&status)
    .bind(&pattern)
    .fetch_one(&mut *tx)
    .await?;
    let mut rows = sqlx::query_as::<_, TenantSummary>(
        "WITH page AS ( \
            SELECT t.id, t.slug, t.display_name, t.status, t.created_at FROM isp.tenants t \
             WHERE ($1::text IS NULL OR t.status = $1) \
               AND ($2::text IS NULL OR t.slug ILIKE $2 OR t.display_name ILIKE $2) \
               AND ($3::timestamptz IS NULL OR (t.created_at, t.id) < ($3, $4)) \
             ORDER BY t.created_at DESC, t.id DESC LIMIT $5) \
         SELECT p.id, p.slug, p.display_name, p.status, p.created_at, \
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
