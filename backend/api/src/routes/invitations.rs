//! Invitation API preview. Tokens are delivered only through an explicitly
//! enabled development-only response, never through logs or list endpoints.
//! Production delivery and replacement of legacy creation routes are separate
//! cutover requirements.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::{may_assign_role, Permission};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, password::validate_new_password, token, AuthContext, ClientMeta};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::routes::validate::{normalise_email, validate_display_name, validate_slug};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct InviteRequest {
    pub email: String,
    pub display_name: String,
    pub role: String,
}

#[derive(Deserialize)]
pub struct OwnerRequest {
    pub slug: String,
    pub display_name: String,
    pub owner_email: String,
    pub owner_name: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct InvitationView {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub role_key: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub accepted_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
}

#[derive(Serialize)]
pub struct Issued {
    pub invitation: InvitationView,
    // Explicitly local-development-only delivery. Never persist or log.
    pub token: String,
}

#[derive(sqlx::FromRow)]
struct LockedInvitation {
    id: Uuid,
    tenant_id: Uuid,
    email: String,
    display_name: String,
    role_key: String,
    issued_by: Uuid,
    issued_as_platform: bool,
}

const VIEW_COLUMNS: &str =
    "id, tenant_id, email, display_name, role_key, expires_at, accepted_at, revoked_at";

fn manual_delivery(state: &AppState) -> ApiResult<()> {
    if !state.config.invitation_manual_delivery || state.config.cookie_secure {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

fn invalid_invitation() -> ApiError {
    ApiError::BadRequest("invitation is invalid, expired or no longer available".into())
}

fn hash_token(value: &str) -> ApiResult<Vec<u8>> {
    if value.len() != 43 {
        return Err(invalid_invitation());
    }
    token::hash_cookie_value(value).ok_or_else(invalid_invitation)
}

async fn tenant_lock(conn: &mut PgConnection, tenant_id: Uuid) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1937011369))")
        .bind(tenant_id.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

async fn session_valid(
    conn: &mut PgConnection,
    ctx: &AuthContext,
    platform: bool,
) -> ApiResult<()> {
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.sessions s JOIN isp.users u ON u.id = s.user_id \
         WHERE s.id = $1 AND u.id = $2 AND u.status = 'active' AND s.revoked_at IS NULL \
         AND s.idle_expires_at > clock_timestamp() AND s.absolute_expires_at > clock_timestamp() \
         AND (NOT u.mfa_enabled OR s.mfa_verified) \
         AND (NOT $3 OR (u.is_platform_staff AND u.mfa_enabled AND s.mfa_verified)))",
    )
    .bind(ctx.session_id)
    .bind(ctx.user_id)
    .bind(platform)
    .fetch_one(conn)
    .await?;
    if !valid {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

async fn role_rank(conn: &mut PgConnection, role: &str) -> ApiResult<i32> {
    sqlx::query_scalar("SELECT rank FROM isp.roles WHERE key = $1")
        .bind(role)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ApiError::BadRequest("unknown invitation role".into()))
}

struct IssueParams<'a> {
    tenant_id: Uuid,
    actor: &'a AuthContext,
    email: &'a str,
    name: &'a str,
    role: &'a str,
    platform: bool,
    ip: Option<&'a str>,
}

async fn issue(
    conn: &mut PgConnection,
    state: &AppState,
    params: IssueParams<'_>,
) -> ApiResult<Issued> {
    let id = Uuid::new_v4();
    let secret = token::generate();
    // Explicit revocation is required before replacing a pending invitation.
    // Expired records are retained as lifecycle history.
    let view = sqlx::query_as::<_, InvitationView>(&format!(
        "INSERT INTO isp.invitations \
         (id, tenant_id, email, display_name, role_key, token_hash, issued_by, issued_as_platform, expires_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,clock_timestamp() + make_interval(hours => $9)) \
         RETURNING {VIEW_COLUMNS}"
    ))
    .bind(id)
    .bind(params.tenant_id)
    .bind(params.email)
    .bind(params.name)
    .bind(params.role)
    .bind(&secret.hash)
    .bind(params.actor.user_id)
    .bind(params.platform)
    .bind(state.config.invitation_ttl_hours)
    .fetch_one(&mut *conn)
    .await?;
    let event = AuditEvent::new("invitations.issue", Outcome::Success)
        .tenant(params.tenant_id)
        .actor(params.actor.user_id)
        .target("invitation", id)
        .ip(params.ip)
        .details(json!({"role": params.role}));
    let event = if params.platform {
        event.platform()
    } else {
        event
    };
    audit::record(conn, &event).await?;
    Ok(Issued {
        invitation: view,
        token: secret.cookie_value,
    })
}

pub async fn invite_staff(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<InviteRequest>,
) -> ApiResult<(StatusCode, Json<Issued>)> {
    manual_delivery(&state)?;
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    let email = normalise_email(&request.email)?;
    let name = validate_display_name(&request.display_name)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rank = auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::UsersManage,
        true,
    )
    .await?;
    let target_rank = role_rank(&mut tx, &request.role).await?;
    if !may_assign_role(rank, None, target_rank, email == ctx.email) {
        return Err(ApiError::Forbidden);
    }
    let issued = issue(
        &mut tx,
        &state,
        IssueParams {
            tenant_id: tenant.tenant_id,
            actor: &ctx,
            email: &email,
            name: &name,
            role: &request.role,
            platform: false,
            ip: meta.ip.as_deref(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(issued)))
}

pub async fn invite_owner(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<OwnerRequest>,
) -> ApiResult<(StatusCode, Json<Issued>)> {
    manual_delivery(&state)?;
    ctx.require_platform()?;
    let slug = validate_slug(&request.slug)?;
    let name = validate_display_name(&request.display_name)?;
    let email = normalise_email(&request.owner_email)?;
    let owner_name = validate_display_name(&request.owner_name)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    session_valid(&mut tx, &ctx, true).await?;
    let tenant_id = Uuid::new_v4();
    sqlx::query("INSERT INTO isp.tenants (id, slug, display_name) VALUES ($1,$2,$3)")
        .bind(tenant_id)
        .bind(slug)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    let issued = issue(
        &mut tx,
        &state,
        IssueParams {
            tenant_id,
            actor: &ctx,
            email: &email,
            name: &owner_name,
            role: "owner",
            platform: true,
            ip: meta.ip.as_deref(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(issued)))
}

pub async fn list_staff(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<InvitationView>>> {
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, InvitationView>(&format!(
        "SELECT {VIEW_COLUMNS} FROM isp.invitations WHERE tenant_id = $1 \
         ORDER BY created_at DESC LIMIT 500"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn revoke_staff(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rank = auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::UsersManage,
        true,
    )
    .await?;
    let target_rank: Option<i32> = sqlx::query_scalar(
        "SELECT r.rank FROM isp.invitations i JOIN isp.roles r ON r.key=i.role_key \
         WHERE i.id=$1 AND i.tenant_id=$2 AND i.accepted_at IS NULL AND i.revoked_at IS NULL",
    )
    .bind(id)
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    if target_rank.ok_or(ApiError::NotFound)? > rank {
        return Err(ApiError::Forbidden);
    }
    let updated = sqlx::query(
        "UPDATE isp.invitations SET revoked_at=clock_timestamp() \
         WHERE id=$1 AND tenant_id=$2 AND accepted_at IS NULL AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(tenant.tenant_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("invitations.revoke", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("invitation", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn lock_for_acceptance(
    state: &AppState,
    hash: &[u8],
    user_id: Uuid,
) -> ApiResult<(Transaction<'static, Postgres>, LockedInvitation)> {
    let mut tx = state.pool.begin().await?;
    let tenant_id: Option<Uuid> = sqlx::query_scalar("SELECT isp.invitation_tenant($1)")
        .bind(hash)
        .fetch_one(&mut *tx)
        .await?;
    let tenant_id = tenant_id.ok_or_else(invalid_invitation)?;
    tenant_lock(&mut tx, tenant_id).await?;
    db::apply_scope(
        &mut tx,
        &Scope {
            tenant_id: Some(tenant_id),
            user_id: Some(user_id),
            ..Scope::default()
        },
    )
    .await?;
    let invitation = sqlx::query_as::<_, LockedInvitation>("SELECT * FROM isp.invitation_lock($1)")
        .bind(hash)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(invalid_invitation)?;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.tenants WHERE id=$1 AND status='active')",
    )
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    if !active {
        return Err(invalid_invitation());
    }
    if invitation.issued_as_platform {
        // Only the pending first owner, not an arbitrary owner promotion.
        let members: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM isp.memberships WHERE tenant_id=$1)")
                .bind(tenant_id)
                .fetch_one(&mut *tx)
                .await?;
        if members || invitation.role_key != "owner" {
            return Err(invalid_invitation());
        }
    } else {
        // Revoking/suspending/demoting the issuer also removes their ability
        // to grant the old role. Membership writes share this tenant lock.
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM isp.memberships m \
             JOIN isp.roles actor ON actor.key=m.role_key \
             JOIN isp.roles target ON target.key=$3 \
             JOIN isp.role_permissions p ON p.role_key=actor.key \
             WHERE m.tenant_id=$1 AND m.user_id=$2 AND m.status='active' \
               AND actor.rank >= target.rank AND p.permission_key='users.manage')",
        )
        .bind(tenant_id)
        .bind(invitation.issued_by)
        .bind(&invitation.role_key)
        .fetch_one(&mut *tx)
        .await?;
        if !allowed {
            return Err(invalid_invitation());
        }
    }
    Ok((tx, invitation))
}

#[derive(Deserialize)]
pub struct RegisterRequest {
    pub token: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct AcceptRequest {
    pub token: String,
}

#[derive(Serialize)]
pub struct Accepted {
    pub tenant_id: Uuid,
    pub role: String,
}

async fn finish_acceptance(
    conn: &mut PgConnection,
    invitation: &LockedInvitation,
    hash: &[u8],
    user_id: Uuid,
    ip: Option<&str>,
) -> ApiResult<Accepted> {
    // Existing active/suspended memberships are never silently changed.
    let inserted = sqlx::query(
        "INSERT INTO isp.memberships (tenant_id,user_id,role_key,created_by) \
         VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
    )
    .bind(invitation.tenant_id)
    .bind(user_id)
    .bind(&invitation.role_key)
    .bind(invitation.issued_by)
    .execute(&mut *conn)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::Conflict("membership already exists".into()));
    }
    let consumed: bool = sqlx::query_scalar("SELECT isp.invitation_consume($1,$2)")
        .bind(hash)
        .bind(user_id)
        .fetch_one(&mut *conn)
        .await?;
    if !consumed {
        return Err(invalid_invitation());
    }
    audit::record(
        conn,
        &AuditEvent::new("invitations.accept", Outcome::Success)
            .tenant(invitation.tenant_id)
            .actor(user_id)
            .target("invitation", invitation.id)
            .ip(ip)
            .details(json!({"role": invitation.role_key})),
    )
    .await?;
    Ok(Accepted {
        tenant_id: invitation.tenant_id,
        role: invitation.role_key.clone(),
    })
}

pub async fn register(
    State(state): State<AppState>,
    meta: ClientMeta,
    Json(request): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<Accepted>)> {
    state.auth_limit.check(meta.ip.as_deref())?;
    let hash = hash_token(&request.token)?;
    validate_new_password(&request.password)?;
    // Cheap proof before Argon2; recheck after hashing. No pooled connection
    // or lock is held during password hashing.
    let available: Option<Uuid> = sqlx::query_scalar("SELECT isp.invitation_tenant($1)")
        .bind(&hash)
        .fetch_one(&state.pool)
        .await?;
    if available.is_none() {
        return Err(invalid_invitation());
    }
    let password_hash = state.hasher.hash(request.password).await?;
    let user_id = Uuid::new_v4();
    let (mut tx, invitation) = lock_for_acceptance(&state, &hash, user_id).await?;
    let inserted = sqlx::query(
        "INSERT INTO isp.users (id,email,display_name,password_hash) \
         VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
    )
    .bind(user_id)
    .bind(&invitation.email)
    .bind(&invitation.display_name)
    .bind(password_hash)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::Conflict(
            "sign in to accept an invitation for an existing account".into(),
        ));
    }
    let accepted =
        finish_acceptance(&mut tx, &invitation, &hash, user_id, meta.ip.as_deref()).await?;
    tx.commit().await?;
    // Deliberately no session. Normal login enforces mandatory owner MFA.
    Ok((StatusCode::CREATED, Json(accepted)))
}

pub async fn accept(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<AcceptRequest>,
) -> ApiResult<Json<Accepted>> {
    state.auth_limit.check(meta.ip.as_deref())?;
    ctx.require_signed_in()?;
    let hash = hash_token(&request.token)?;
    let (mut tx, invitation) = lock_for_acceptance(&state, &hash, ctx.user_id).await?;
    session_valid(&mut tx, &ctx, false).await?;
    if ctx.email != invitation.email {
        return Err(invalid_invitation());
    }
    let accepted =
        finish_acceptance(&mut tx, &invitation, &hash, ctx.user_id, meta.ip.as_deref()).await?;
    tx.commit().await?;
    Ok(Json(accepted))
}
