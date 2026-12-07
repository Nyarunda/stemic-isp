//! Inside the active ISP: organisation, staff accounts, roles and audit log.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::{may_assign_role, Permission};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::password::validate_new_password;
use crate::auth::{AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::validate::{normalise_email, validate_display_name};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct OrgView {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub members: i64,
}

pub async fn org(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<OrgView>> {
    let tenant = ctx.require_tenant(Permission::TenantRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let view = sqlx::query_as::<_, OrgView>(
        "SELECT t.id, t.slug, t.display_name, t.status, t.created_at, \
                (SELECT count(*) FROM isp.memberships m WHERE m.tenant_id = t.id AND m.status = 'active') AS members \
         FROM isp.tenants t WHERE t.id = $1",
    )
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(view))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct MemberView {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub account_status: String,
    pub mfa_enabled: bool,
    pub role: String,
    pub membership_status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub joined_at: OffsetDateTime,
}

const MEMBER_SELECT: &str =
    "SELECT u.id AS user_id, u.email, u.display_name, u.status AS account_status, u.mfa_enabled, \
        m.role_key AS role, m.status AS membership_status, m.created_at AS joined_at \
 FROM isp.memberships m JOIN isp.users u ON u.id = m.user_id";

pub async fn list_users(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<MemberView>>> {
    let tenant = ctx.require_tenant(Permission::UsersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, MemberView>(&format!(
        "{MEMBER_SELECT} WHERE m.tenant_id = $1 ORDER BY u.display_name"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct CreateUserRequest {
    pub email: String,
    pub display_name: String,
    pub password: String,
    pub role: String,
}

async fn role_rank(conn: &mut sqlx::PgConnection, role: &str) -> ApiResult<i32> {
    sqlx::query_scalar::<_, i32>("SELECT rank FROM isp.roles WHERE key = $1")
        .bind(role)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("unknown role '{role}'")))
}

pub async fn create_user(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<CreateUserRequest>,
) -> ApiResult<(StatusCode, Json<MemberView>)> {
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    let email = normalise_email(&request.email)?;
    let display_name = validate_display_name(&request.display_name)?;
    validate_new_password(&request.password)?;

    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let new_rank = role_rank(&mut tx, &request.role).await?;
    if !may_assign_role(tenant.role_rank, None, new_rank, false) {
        audit::record(
            &mut tx,
            &AuditEvent::new("users.create", Outcome::Denied)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .ip(meta.ip.as_deref())
                .details(json!({ "role": request.role, "reason": "role_above_actor" })),
        )
        .await?;
        tx.commit().await?;
        return Err(ApiError::Forbidden);
    }
    tx.commit().await?;

    // Hash outside any transaction so no connection is held during the slow step.
    let hash = state.hasher.hash(request.password).await?;

    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let actor_rank = crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::UsersManage,
        true,
    )
    .await?;
    if !may_assign_role(actor_rank, None, new_rank, false) {
        return Err(ApiError::Forbidden);
    }
    let user_id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO isp.users (id, email, display_name, password_hash) VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    .bind(&email)
    .bind(&display_name)
    .bind(&hash)
    .execute(&mut *tx)
    .await;
    if let Err(sqlx::Error::Database(db_error)) = &inserted {
        if db_error.code().as_deref() == Some("23505") {
            // Accounts in other ISPs are not visible here (privacy); our support
            // team links existing accounts.
            return Err(ApiError::Conflict(
                "an account with this email already exists; ask Stemic support to add it to your ISP".into(),
            ));
        }
    }
    inserted?;

    sqlx::query("INSERT INTO isp.memberships (tenant_id, user_id, role_key, created_by) VALUES ($1, $2, $3, $4)")
        .bind(tenant.tenant_id)
        .bind(user_id)
        .bind(&request.role)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("users.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("user", user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "email": email, "role": request.role })),
    )
    .await?;
    let member = sqlx::query_as::<_, MemberView>(&format!(
        "{MEMBER_SELECT} WHERE m.tenant_id = $1 AND m.user_id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(member)))
}

#[derive(Deserialize)]
pub struct UpdateMemberRequest {
    pub role: Option<String>,
    pub status: Option<String>,
}

/// Changes a member's role or suspends them, with escalation guards: nobody
/// changes their own access, nobody grants or edits a role above their own,
/// and the last active owner cannot be removed.
pub async fn update_user(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(user_id): Path<Uuid>,
    Json(request): Json<UpdateMemberRequest>,
) -> ApiResult<Json<MemberView>> {
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    if let Some(status) = &request.status {
        if status != "active" && status != "suspended" {
            return Err(ApiError::BadRequest(
                "status must be 'active' or 'suspended'".into(),
            ));
        }
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let actor_rank = crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::UsersManage,
        true,
    )
    .await?;
    let current: Option<(String, i32, String)> = sqlx::query_as(
        "SELECT m.role_key, r.rank, m.status FROM isp.memberships m JOIN isp.roles r ON r.key = m.role_key \
         WHERE m.tenant_id = $1 AND m.user_id = $2 FOR UPDATE OF m",
    )
    .bind(tenant.tenant_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (current_role, current_rank, current_status) = current.ok_or(ApiError::NotFound)?;

    let new_role = request.role.clone().unwrap_or_else(|| current_role.clone());
    let new_status = request
        .status
        .clone()
        .unwrap_or_else(|| current_status.clone());
    let new_rank = role_rank(&mut tx, &new_role).await?;
    let is_self = user_id == ctx.user_id;

    if !may_assign_role(actor_rank, Some(current_rank), new_rank, is_self) {
        audit::record(
            &mut tx,
            &AuditEvent::new("users.update", Outcome::Denied)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("user", user_id)
                .ip(meta.ip.as_deref())
                .details(json!({ "role": new_role, "status": new_status, "self": is_self })),
        )
        .await?;
        tx.commit().await?;
        return Err(ApiError::Forbidden);
    }

    let removes_owner = current_role == "owner"
        && current_status == "active"
        && (new_role != "owner" || new_status != "active");
    if removes_owner {
        let other_owners: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.memberships WHERE tenant_id = $1 AND role_key = 'owner' AND status = 'active' AND user_id <> $2",
        )
        .bind(tenant.tenant_id)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        if other_owners == 0 {
            return Err(ApiError::Conflict(
                "an ISP must keep at least one active owner".into(),
            ));
        }
    }

    sqlx::query("UPDATE isp.memberships SET role_key = $3, status = $4 WHERE tenant_id = $1 AND user_id = $2")
        .bind(tenant.tenant_id)
        .bind(user_id)
        .bind(&new_role)
        .bind(&new_status)
        .execute(&mut *tx)
        .await?;
    if new_status == "suspended" {
        // End any session that has this ISP selected.
        sqlx::query("UPDATE isp.sessions SET revoked_at = now() WHERE user_id = $1 AND tenant_id = $2 AND revoked_at IS NULL")
            .bind(user_id)
            .bind(tenant.tenant_id)
            .execute(&mut *tx)
            .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("users.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("user", user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "role": { "from": current_role, "to": new_role },
                "status": { "from": current_status, "to": new_status },
            })),
    )
    .await?;
    let member = sqlx::query_as::<_, MemberView>(&format!(
        "{MEMBER_SELECT} WHERE m.tenant_id = $1 AND m.user_id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(member))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct RoleView {
    pub key: String,
    pub name: String,
    pub description: String,
    pub rank: i32,
    pub requires_mfa: bool,
    pub permissions: Vec<String>,
}

pub async fn list_roles(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<RoleView>>> {
    let tenant = ctx.require_tenant(Permission::RolesRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, RoleView>(
        "SELECT r.key, r.name, r.description, r.rank, r.requires_mfa, \
                coalesce(array_agg(rp.permission_key ORDER BY rp.permission_key) FILTER (WHERE rp.permission_key IS NOT NULL), '{}') AS permissions \
         FROM isp.roles r LEFT JOIN isp.role_permissions rp ON rp.role_key = r.key \
         GROUP BY r.key ORDER BY r.rank DESC",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct AuditQuery {
    pub limit: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct AuditView {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
    pub actor_email: Option<String>,
    pub acting_as_platform: bool,
    pub action: String,
    pub outcome: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub details: serde_json::Value,
}

pub async fn list_audit(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditView>>> {
    let tenant = ctx.require_tenant(Permission::AuditRead)?;
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, AuditView>(
        "SELECT a.id, a.occurred_at, u.email AS actor_email, a.acting_as_platform, a.action, a.outcome, \
                a.target_type, a.target_id, a.details \
         FROM isp.audit_log a LEFT JOIN isp.users u ON u.id = a.actor_user_id \
         WHERE a.tenant_id = $1 ORDER BY a.occurred_at DESC LIMIT $2",
    )
    .bind(tenant.tenant_id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}
