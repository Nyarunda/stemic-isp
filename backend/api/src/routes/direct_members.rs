//! Sign-in details handed over directly. Many ISPs do not use email, so an owner or staff member can be
//! given a username (and optionally a mobile number or email) with a temporary password that must be
//! changed at first sign-in. Each change is re-checked in the database (`isp.tenant_*` and
//! `isp.platform_create_owner_direct`). The temporary password is returned once and never logged.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::identifier::normalise_username;
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::platform::parse_contact_phone;
use crate::routes::platform_staff::{temporary_password, TEMPORARY_PASSWORD_HOURS};
use crate::routes::validate::{normalise_email, validate_display_name, validate_slug};
use crate::state::AppState;

#[derive(Serialize)]
pub struct DirectCredentials {
    pub user_id: Uuid,
    pub username: String,
    /// Present only when the system generated it; shown once.
    pub temporary_password: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub temporary_password_expires_at: OffsetDateTime,
}

struct Identity {
    username: String,
    phone: Option<String>,
    email: Option<String>,
    display_name: String,
}

fn identity(
    username: &str,
    display_name: &str,
    phone: Option<&str>,
    email: Option<&str>,
) -> ApiResult<Identity> {
    let username = normalise_username(username).ok_or_else(|| {
        ApiError::BadRequest(
            "username must be 3-32 characters: letters, digits, '.', '_' or '-', starting with a letter"
                .into(),
        )
    })?;
    let display_name = validate_display_name(display_name)?;
    let phone = parse_contact_phone(phone.unwrap_or(""))?;
    let email = match email.map(str::trim).filter(|e| !e.is_empty()) {
        Some(value) => Some(normalise_email(value)?),
        None => None,
    };
    Ok(Identity {
        username,
        phone,
        email,
        display_name,
    })
}

fn map_result(result: &str) -> ApiResult<()> {
    match result {
        "created" | "ok" => Ok(()),
        "taken" => Err(ApiError::Conflict(
            "that username, mobile number or email is already in use".into(),
        )),
        "self" => Err(ApiError::BadRequest(
            "you cannot reset your own password here; change it from your profile".into(),
        )),
        "not_found" => Err(ApiError::NotFound),
        "has_owner" => Err(ApiError::Conflict("ISP already has an active owner".into())),
        "unmanaged" => Err(ApiError::Conflict(
            "this person signs in with their own account; they reset it themselves".into(),
        )),
        "invalid" => Err(ApiError::BadRequest("invalid request".into())),
        _ => Err(ApiError::Forbidden),
    }
}

#[derive(Deserialize)]
pub struct DirectMemberRequest {
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    /// Optional; generated when absent.
    pub temporary_password: Option<String>,
}

/// An ISP's staff gives a new member a username and temporary password.
pub async fn create_member(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<DirectMemberRequest>,
) -> ApiResult<(StatusCode, Json<DirectCredentials>)> {
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    let who = identity(
        &request.username,
        &request.display_name,
        request.phone.as_deref(),
        request.email.as_deref(),
    )?;
    let (password, generated) = temporary_password(request.temporary_password)?;
    let hash = state.hasher.hash(password.clone()).await?;
    let expires = OffsetDateTime::now_utc() + Duration::hours(TEMPORARY_PASSWORD_HOURS);
    let id = Uuid::new_v4();
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::UsersManage,
        true,
    )
    .await?;
    let result: String = sqlx::query_scalar(
        "SELECT isp.tenant_create_member_direct($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(&who.username)
    .bind(&who.phone)
    .bind(&who.email)
    .bind(&who.display_name)
    .bind(&hash)
    .bind(expires)
    .bind(&request.role)
    .fetch_one(&mut *tx)
    .await?;
    let outcome = if result == "created" {
        Outcome::Success
    } else {
        Outcome::Denied
    };
    audit::record(
        &mut tx,
        &AuditEvent::new("users.create_direct", outcome)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("user", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "role": request.role, "username": who.username })),
    )
    .await?;
    tx.commit().await?;
    map_result(&result)?;
    Ok((
        StatusCode::CREATED,
        Json(DirectCredentials {
            user_id: id,
            username: who.username,
            temporary_password: generated.then_some(password),
            temporary_password_expires_at: expires,
        }),
    ))
}

#[derive(Deserialize)]
pub struct ResetRequest {
    pub temporary_password: Option<String>,
}

/// An ISP's staff issues a new temporary password to a member that ISP created. Their sessions end.
pub async fn reset_member_password(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(user_id): Path<Uuid>,
    Json(request): Json<ResetRequest>,
) -> ApiResult<Json<DirectCredentials>> {
    let tenant = ctx.require_tenant(Permission::UsersManage)?;
    let (password, generated) = temporary_password(request.temporary_password)?;
    let hash = state.hasher.hash(password.clone()).await?;
    let expires = OffsetDateTime::now_utc() + Duration::hours(TEMPORARY_PASSWORD_HOURS);
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::UsersManage,
        true,
    )
    .await?;
    let result: String = sqlx::query_scalar("SELECT isp.tenant_reset_member_password($1, $2, $3)")
        .bind(user_id)
        .bind(&hash)
        .bind(expires)
        .fetch_one(&mut *tx)
        .await?;
    let ok = result == "ok";
    audit::record(
        &mut tx,
        &AuditEvent::new(
            "users.password_reset",
            if ok {
                Outcome::Success
            } else {
                Outcome::Denied
            },
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("user", user_id)
        .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    map_result(&result)?;
    let username: Option<String> = {
        let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
        let name = sqlx::query_scalar(
            "SELECT u.username FROM isp.users u JOIN isp.memberships m ON m.user_id = u.id \
             WHERE u.id = $1 AND m.tenant_id = $2",
        )
        .bind(user_id)
        .bind(tenant.tenant_id)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        tx.commit().await?;
        name
    };
    Ok(Json(DirectCredentials {
        user_id,
        username: username.unwrap_or_default(),
        temporary_password: generated.then_some(password),
        temporary_password_expires_at: expires,
    }))
}

#[derive(Deserialize)]
pub struct DirectOwnerRequest {
    pub slug: String,
    pub display_name: String,
    pub contact_phone: Option<String>,
    pub owner_username: String,
    pub owner_name: String,
    pub owner_phone: Option<String>,
    pub owner_email: Option<String>,
    pub temporary_password: Option<String>,
}

#[derive(Serialize)]
pub struct DirectTenant {
    pub tenant_id: Uuid,
    #[serde(flatten)]
    pub owner: DirectCredentials,
}

/// Platform support creates an ISP and gives its owner a sign-in in one step.
pub async fn create_tenant_with_owner(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<DirectOwnerRequest>,
) -> ApiResult<(StatusCode, Json<DirectTenant>)> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    let slug = validate_slug(&request.slug)?;
    let name = validate_display_name(&request.display_name)?;
    let contact_phone = parse_contact_phone(request.contact_phone.as_deref().unwrap_or(""))?;
    let who = identity(
        &request.owner_username,
        &request.owner_name,
        request.owner_phone.as_deref(),
        request.owner_email.as_deref(),
    )?;
    let (password, generated) = temporary_password(request.temporary_password)?;
    let hash = state.hasher.hash(password.clone()).await?;
    let expires = OffsetDateTime::now_utc() + Duration::hours(TEMPORARY_PASSWORD_HOURS);
    let tenant_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    sqlx::query(
        "INSERT INTO isp.tenants (id, slug, display_name, status, contact_phone) \
         VALUES ($1, $2, $3, 'pending_owner', $4)",
    )
    .bind(tenant_id)
    .bind(&slug)
    .bind(&name)
    .bind(&contact_phone)
    .execute(&mut *tx)
    .await?;
    let result = owner_direct(&mut tx, tenant_id, user_id, &who, &hash, expires).await?;
    map_result(&result)?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.tenant_create", Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .platform()
            .target("tenant", tenant_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "slug": slug, "display_name": name, "owner": "direct" })),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.owner_direct", Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .platform()
            .target("user", user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "username": who.username })),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(DirectTenant {
            tenant_id,
            owner: DirectCredentials {
                user_id,
                username: who.username,
                temporary_password: generated.then_some(password),
                temporary_password_expires_at: expires,
            },
        }),
    ))
}

#[derive(Deserialize)]
pub struct OwnerForTenantRequest {
    pub owner_username: String,
    pub owner_name: String,
    pub owner_phone: Option<String>,
    pub owner_email: Option<String>,
    pub temporary_password: Option<String>,
}

/// Platform support gives an ISP that is awaiting its owner, or has lost its last owner, a sign-in.
pub async fn give_owner_sign_in(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant_id): Path<Uuid>,
    Json(request): Json<OwnerForTenantRequest>,
) -> ApiResult<(StatusCode, Json<DirectCredentials>)> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    let who = identity(
        &request.owner_username,
        &request.owner_name,
        request.owner_phone.as_deref(),
        request.owner_email.as_deref(),
    )?;
    let (password, generated) = temporary_password(request.temporary_password)?;
    let hash = state.hasher.hash(password.clone()).await?;
    let expires = OffsetDateTime::now_utc() + Duration::hours(TEMPORARY_PASSWORD_HOURS);
    let user_id = Uuid::new_v4();
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let result = owner_direct(&mut tx, tenant_id, user_id, &who, &hash, expires).await?;
    let ok = result == "created";
    audit::record(
        &mut tx,
        &AuditEvent::new(
            "platform.owner_direct",
            if ok {
                Outcome::Success
            } else {
                Outcome::Denied
            },
        )
        .tenant(tenant_id)
        .actor(ctx.user_id)
        .platform()
        .target("user", user_id)
        .ip(meta.ip.as_deref())
        .details(json!({ "username": who.username })),
    )
    .await?;
    tx.commit().await?;
    map_result(&result)?;
    Ok((
        StatusCode::CREATED,
        Json(DirectCredentials {
            user_id,
            username: who.username,
            temporary_password: generated.then_some(password),
            temporary_password_expires_at: expires,
        }),
    ))
}

async fn owner_direct(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    user_id: Uuid,
    who: &Identity,
    hash: &str,
    expires: OffsetDateTime,
) -> ApiResult<String> {
    Ok(sqlx::query_scalar(
        "SELECT isp.platform_create_owner_direct($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(&who.username)
    .bind(&who.phone)
    .bind(&who.email)
    .bind(&who.display_name)
    .bind(hash)
    .bind(expires)
    .fetch_one(conn)
    .await?)
}
