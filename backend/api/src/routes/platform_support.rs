//! Read-only views into an ISP for the platform support team.
//!
//! Each view needs its own platform permission. Transactions and activity
//! logs are also protected by database policies tied to the grants table,
//! not only by these checks. Every view of an ISP's data is itself audited
//! in that ISP's log (`platform.support_view`), so ISPs can see who looked.

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::journal::{load_entries, AccountView, EntryView};
use crate::routes::tenant::{AuditView, MemberView, MEMBER_SELECT};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

const AUDIT_SELECT: &str =
    "SELECT a.id, a.occurred_at, coalesce(u.email, u.username, u.phone) AS actor_email, \
        a.acting_as_platform, a.action, a.outcome, a.target_type, a.target_id, a.details \
 FROM isp.audit_log a LEFT JOIN isp.users u ON u.id = a.actor_user_id";

/// Opens a platform transaction for a support view of `tenant_id`, checking
/// the ISP exists and recording the access.
async fn support_view(
    state: &AppState,
    ctx: &AuthContext,
    meta: &ClientMeta,
    permission: PlatformPermission,
    tenant_id: Uuid,
    resource: &str,
) -> ApiResult<sqlx::Transaction<'static, sqlx::Postgres>> {
    ctx.require_platform(permission)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM isp.tenants WHERE id = $1)")
            .bind(tenant_id)
            .fetch_one(&mut *tx)
            .await?;
    if !exists {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.support_view", Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .platform()
            .target("tenant", tenant_id)
            .ip(meta.ip.as_deref())
            // Staff identities are not visible to ISPs through the users
            // table, so the log entry names who looked.
            .details(json!({ "resource": resource, "staff": ctx.login_label() })),
    )
    .await?;
    Ok(tx)
}

pub async fn tenant_members(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant_id): Path<Uuid>,
) -> ApiResult<Json<Vec<MemberView>>> {
    let mut tx = support_view(
        &state,
        &ctx,
        &meta,
        PlatformPermission::MembersRead,
        tenant_id,
        "members",
    )
    .await?;
    let rows = sqlx::query_as::<_, MemberView>(&format!(
        "{MEMBER_SELECT} WHERE m.tenant_id = $1 ORDER BY u.display_name"
    ))
    .bind(tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn tenant_audit(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant_id): Path<Uuid>,
    Query(query): Query<LimitQuery>,
) -> ApiResult<Json<Vec<AuditView>>> {
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let mut tx = support_view(
        &state,
        &ctx,
        &meta,
        PlatformPermission::AuditRead,
        tenant_id,
        "audit",
    )
    .await?;
    let rows = sqlx::query_as::<_, AuditView>(&format!(
        "{AUDIT_SELECT} WHERE a.tenant_id = $1 ORDER BY a.occurred_at DESC LIMIT $2"
    ))
    .bind(tenant_id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn tenant_accounts(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant_id): Path<Uuid>,
) -> ApiResult<Json<Vec<AccountView>>> {
    let mut tx = support_view(
        &state,
        &ctx,
        &meta,
        PlatformPermission::TransactionsRead,
        tenant_id,
        "accounts",
    )
    .await?;
    let rows = sqlx::query_as::<_, AccountView>(
        "SELECT id, code, name, kind FROM isp.accounts WHERE tenant_id = $1 ORDER BY code",
    )
    .bind(tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn tenant_entries(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant_id): Path<Uuid>,
    Query(query): Query<LimitQuery>,
) -> ApiResult<Json<Vec<EntryView>>> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let mut tx = support_view(
        &state,
        &ctx,
        &meta,
        PlatformPermission::TransactionsRead,
        tenant_id,
        "transactions",
    )
    .await?;
    let views = load_entries(&mut tx, tenant_id, None, limit).await?;
    tx.commit().await?;
    Ok(Json(views))
}

/// Platform-level activity: staff administration, ISP creation, support views.
pub async fn platform_audit(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<LimitQuery>,
) -> ApiResult<Json<Vec<AuditView>>> {
    ctx.require_platform(PlatformPermission::AuditRead)?;
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let rows = sqlx::query_as::<_, AuditView>(&format!(
        "{AUDIT_SELECT} WHERE a.acting_as_platform OR a.tenant_id IS NULL \
         ORDER BY a.occurred_at DESC LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct MemberChange {
    pub role: Option<String>,
    pub status: Option<String>,
}

/// Support deactivates an ISP staff member or changes their role. Owners cannot be touched here.
pub async fn update_tenant_member(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path((tenant_id, user_id)): Path<(Uuid, Uuid)>,
    Json(change): Json<MemberChange>,
) -> ApiResult<Json<MemberView>> {
    ctx.require_platform(PlatformPermission::MembersManage)?;
    if change.role.is_none() && change.status.is_none() {
        return Err(ApiError::BadRequest("nothing to change".into()));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let before: Option<(String, String)> = sqlx::query_as(
        "SELECT role_key, status FROM isp.memberships WHERE tenant_id = $1 AND user_id = $2",
    )
    .bind(tenant_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (old_role, old_status) = before.ok_or(ApiError::NotFound)?;
    let result: String = sqlx::query_scalar("SELECT isp.platform_set_member($1, $2, $3, $4)")
        .bind(tenant_id)
        .bind(user_id)
        .bind(change.role.as_deref())
        .bind(change.status.as_deref())
        .fetch_one(&mut *tx)
        .await?;
    match result.as_str() {
        "ok" => {}
        "owner" => {
            return Err(ApiError::Conflict(
                "owners are managed by the ISP itself".into(),
            ))
        }
        "not_found" => return Err(ApiError::NotFound),
        "invalid" => return Err(ApiError::BadRequest("invalid role or status".into())),
        _ => return Err(ApiError::Forbidden),
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.member_update", Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .platform()
            .target("user", user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "role": { "from": old_role, "to": change.role.as_deref().unwrap_or(&old_role) },
                "status": { "from": old_status, "to": change.status.as_deref().unwrap_or(&old_status) },
                "staff": ctx.login_label(),
            })),
    )
    .await?;
    let member = sqlx::query_as::<_, MemberView>(&format!(
        "{MEMBER_SELECT} WHERE m.tenant_id = $1 AND m.user_id = $2"
    ))
    .bind(tenant_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(member))
}
