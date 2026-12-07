//! Sign-in, sign-out, ISP selection and two-step (TOTP) verification.

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::password::MAX_PASSWORD_LEN;
use crate::auth::{self, token, totp, AuthContext, ClientMeta};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MFA_ISSUER: &str = "Stemic ISP";

#[derive(Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Serialize)]
pub struct MembershipView {
    pub tenant_id: Uuid,
    pub slug: String,
    pub name: String,
    pub role: String,
}

#[derive(Serialize)]
pub struct ActiveTenantView {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub role: String,
    pub permissions: Vec<&'static str>,
}

#[derive(Serialize)]
pub struct MeResponse {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub platform_staff: bool,
    pub mfa_enabled: bool,
    /// The user has MFA and has not completed the second step in this session.
    pub mfa_required: bool,
    /// The active role (or platform staff status) requires MFA that is not set up.
    pub mfa_setup_required: bool,
    pub memberships: Vec<MembershipView>,
    pub active_tenant: Option<ActiveTenantView>,
}

async fn memberships(
    conn: &mut PgConnection,
    user_id: Uuid,
) -> Result<Vec<MembershipView>, sqlx::Error> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT m.tenant_id, t.slug, t.display_name, m.role_key \
         FROM isp.memberships m JOIN isp.tenants t ON t.id = m.tenant_id \
         WHERE m.user_id = $1 AND m.status = 'active' AND t.status = 'active' \
         ORDER BY t.display_name",
    )
    .bind(user_id)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(tenant_id, slug, name, role)| MembershipView {
            tenant_id,
            slug,
            name,
            role,
        })
        .collect())
}

async fn me_response(
    conn: &mut PgConnection,
    ctx: &AuthContext,
) -> Result<MeResponse, sqlx::Error> {
    db::apply_scope(conn, &ctx.user_scope()).await?;
    let memberships = memberships(conn, ctx.user_id).await?;
    let role_needs_mfa = ctx.tenant.as_ref().is_some_and(|t| t.role_requires_mfa);
    Ok(MeResponse {
        user_id: ctx.user_id,
        email: ctx.email.clone(),
        display_name: ctx.display_name.clone(),
        platform_staff: ctx.platform_staff,
        mfa_enabled: ctx.mfa_enabled,
        mfa_required: ctx.mfa_enabled && !ctx.mfa_verified,
        mfa_setup_required: !ctx.mfa_enabled && (role_needs_mfa || ctx.platform_staff),
        memberships,
        active_tenant: ctx.tenant.as_ref().map(|t| ActiveTenantView {
            id: t.tenant_id,
            slug: t.slug.clone(),
            name: t.name.clone(),
            role: t.role_key.clone(),
            permissions: t.permissions.iter().map(|p| p.key()).collect(),
        }),
    })
}

/// Reloads the context for a session (after login, ISP switch or MFA) and
/// returns the `/me` view.
async fn reload_me(state: &AppState, token_hash: &[u8]) -> ApiResult<MeResponse> {
    let mut tx = state.pool.begin().await?;
    let ctx = auth::load_context(
        &mut tx,
        token_hash,
        state.config.session_idle.whole_minutes(),
    )
    .await?
    .ok_or(ApiError::Unauthenticated)?;
    let me = me_response(&mut tx, &ctx).await?;
    tx.commit().await?;
    Ok(me)
}

#[derive(sqlx::FromRow)]
struct Credentials {
    user_id: Uuid,
    password_hash: String,
    status: String,
    locked_until: Option<OffsetDateTime>,
}

async fn record_login_result(
    conn: &mut PgConnection,
    state: &AppState,
    user_id: Uuid,
    success: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT isp.auth_record_login($1, $2, $3, make_interval(mins => $4))")
        .bind(user_id)
        .bind(success)
        .bind(state.config.max_failed_logins)
        .bind(state.config.lockout_minutes)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn login(
    State(state): State<AppState>,
    meta: ClientMeta,
    Json(request): Json<LoginRequest>,
) -> ApiResult<Response> {
    state.auth_limit.check(meta.ip.as_deref())?;
    let email = request.email.trim().to_lowercase();
    if email.is_empty() || email.len() > 254 || request.password.len() > MAX_PASSWORD_LEN {
        return Err(ApiError::InvalidCredentials);
    }

    // Read credentials, then release the connection before the slow hash.
    let credentials: Option<Credentials> = sqlx::query_as(
        "SELECT user_id, password_hash, status, locked_until FROM isp.auth_credentials($1)",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?;

    let password_ok = state
        .hasher
        .verify(
            credentials.as_ref().map(|c| c.password_hash.clone()),
            request.password,
        )
        .await?;

    let ip = meta.ip.as_deref();
    let mut tx = state.pool.begin().await?;
    let Some(credentials) = credentials else {
        audit::record(
            &mut tx,
            &AuditEvent::new("auth.login", Outcome::Failure)
                .ip(ip)
                .details(json!({ "email": email, "reason": "unknown_account" })),
        )
        .await?;
        tx.commit().await?;
        return Err(ApiError::InvalidCredentials);
    };

    let user_id = credentials.user_id;
    let locked = credentials
        .locked_until
        .is_some_and(|until| until > OffsetDateTime::now_utc());
    let reason = if locked {
        Some("locked")
    } else if !password_ok {
        Some("bad_password")
    } else if credentials.status != "active" {
        Some("disabled")
    } else {
        None
    };

    if let Some(reason) = reason {
        if reason == "bad_password" {
            record_login_result(&mut tx, &state, user_id, false).await?;
        }
        audit::record(
            &mut tx,
            &AuditEvent::new("auth.login", Outcome::Denied)
                .actor(user_id)
                .ip(ip)
                .details(json!({ "reason": reason })),
        )
        .await?;
        tx.commit().await?;
        // Same response for every failure: no account or lock-state enumeration.
        return Err(ApiError::InvalidCredentials);
    }

    record_login_result(&mut tx, &state, user_id, true).await?;
    db::apply_scope(&mut tx, &Scope::user(user_id)).await?;
    let member_of = memberships(&mut tx, user_id).await?;
    let initial_tenant = match member_of.as_slice() {
        [only] => Some(only.tenant_id),
        _ => None,
    };

    let new_token = token::generate();
    let now = OffsetDateTime::now_utc();
    let absolute = now + state.config.session_absolute;
    let idle = (now + state.config.session_idle).min(absolute);
    sqlx::query(
        "INSERT INTO isp.sessions \
             (token_hash, user_id, tenant_id, idle_expires_at, absolute_expires_at, ip, user_agent) \
         VALUES ($1, $2, $3, $4, $5, $6::inet, $7)",
    )
    .bind(&new_token.hash)
    .bind(user_id)
    .bind(initial_tenant)
    .bind(idle)
    .bind(absolute)
    .bind(ip)
    .bind(meta.user_agent.as_deref())
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.login", Outcome::Success)
            .actor(user_id)
            .ip(ip),
    )
    .await?;
    tx.commit().await?;

    let me = reload_me(&state, &new_token.hash).await?;
    let cookie = auth::set_cookie_header(
        &new_token.cookie_value,
        state.config.session_absolute.whole_seconds(),
        state.config.cookie_secure,
    );
    Ok((StatusCode::OK, [(header::SET_COOKIE, cookie)], Json(me)).into_response())
}

pub async fn me(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<MeResponse>> {
    let mut conn = state.pool.begin().await?;
    let me = me_response(&mut conn, &ctx).await?;
    conn.commit().await?;
    Ok(Json(me))
}

pub async fn logout(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
) -> ApiResult<Response> {
    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    sqlx::query("UPDATE isp.sessions SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL")
        .bind(ctx.session_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.logout", Outcome::Success)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    let cookie = auth::clear_cookie_header(state.config.cookie_secure);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

#[derive(Deserialize)]
pub struct SelectTenantRequest {
    pub tenant_id: Uuid,
}

/// Switches the session's active ISP after verifying membership on the server.
pub async fn select_tenant(
    State(state): State<AppState>,
    meta: ClientMeta,
    headers: axum::http::HeaderMap,
    ctx: AuthContext,
    Json(request): Json<SelectTenantRequest>,
) -> ApiResult<Json<MeResponse>> {
    ctx.require_signed_in()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    let is_member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.memberships m JOIN isp.tenants t ON t.id = m.tenant_id \
                        WHERE m.tenant_id = $1 AND m.user_id = $2 AND m.status = 'active' AND t.status = 'active')",
    )
    .bind(request.tenant_id)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;

    if !is_member {
        audit::record(
            &mut tx,
            &AuditEvent::new("auth.select_tenant", Outcome::Denied)
                .actor(ctx.user_id)
                .ip(meta.ip.as_deref())
                .details(json!({ "tenant_id": request.tenant_id })),
        )
        .await?;
        tx.commit().await?;
        return Err(ApiError::Forbidden);
    }

    sqlx::query("UPDATE isp.sessions SET tenant_id = $1 WHERE id = $2")
        .bind(request.tenant_id)
        .bind(ctx.session_id)
        .execute(&mut *tx)
        .await?;
    db::apply_scope(
        &mut tx,
        &Scope {
            tenant_id: Some(request.tenant_id),
            ..ctx.user_scope()
        },
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.select_tenant", Outcome::Success)
            .tenant(request.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;

    let hash = auth::session_cookie_value(&headers)
        .and_then(token::hash_cookie_value)
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(reload_me(&state, &hash).await?))
}

// ----- Two-step sign-in (TOTP) ---------------------------------------------

fn mfa_aad(user_id: Uuid) -> Vec<u8> {
    format!("mfa:{user_id}").into_bytes()
}

/// Stored form: 4-byte big-endian master key version, then the sealed secret.
fn encrypt_mfa_secret(state: &AppState, user_id: Uuid, secret: &[u8]) -> ApiResult<Vec<u8>> {
    let (version, sealed) = state.config.keyring.seal(secret, &mfa_aad(user_id))?;
    let mut stored = version.to_be_bytes().to_vec();
    stored.extend_from_slice(&sealed);
    Ok(stored)
}

fn decrypt_mfa_secret(state: &AppState, user_id: Uuid, stored: &[u8]) -> ApiResult<Vec<u8>> {
    if stored.len() < 5 {
        return Err(ApiError::Internal("stored MFA secret is malformed".into()));
    }
    let (version, sealed) = stored.split_at(4);
    let version = u32::from_be_bytes([version[0], version[1], version[2], version[3]]);
    Ok(state
        .config
        .keyring
        .open(version, sealed, &mfa_aad(user_id))?)
}

async fn stored_mfa_secret(
    state: &AppState,
    conn: &mut PgConnection,
    user_id: Uuid,
) -> ApiResult<Vec<u8>> {
    let stored: Option<Vec<u8>> = sqlx::query_scalar("SELECT isp.auth_mfa_secret($1)")
        .bind(user_id)
        .fetch_one(conn)
        .await?;
    let stored = stored
        .ok_or_else(|| ApiError::BadRequest("two-step sign-in has not been set up".into()))?;
    decrypt_mfa_secret(state, user_id, &stored)
}

async fn consume_mfa_code(
    state: &AppState,
    conn: &mut PgConnection,
    user_id: Uuid,
    code: &str,
    enabling: bool,
) -> ApiResult<String> {
    let locked_row: bool = sqlx::query_scalar("SELECT isp.auth_lock_mfa_user($1)")
        .bind(user_id)
        .fetch_one(&mut *conn)
        .await?;
    if !locked_row {
        return Err(ApiError::Unauthenticated);
    }
    let secret = stored_mfa_secret(state, conn, user_id).await?;
    let step = totp::matching_step(&secret, code, auth::unix_now());
    Ok(
        sqlx::query_scalar(
            "SELECT isp.auth_mfa_attempt($1, $2, $3, $4, make_interval(mins => $5))",
        )
        .bind(user_id)
        .bind(step)
        .bind(enabling)
        .bind(state.config.max_failed_logins)
        .bind(state.config.lockout_minutes)
        .fetch_one(conn)
        .await?,
    )
}

#[derive(Serialize)]
pub struct MfaSetupResponse {
    /// Shown once so the user can type it into an authenticator app.
    pub secret: String,
    pub otpauth_uri: String,
}

pub async fn mfa_setup(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
) -> ApiResult<Json<MfaSetupResponse>> {
    state.auth_limit.check(meta.ip.as_deref())?;
    if ctx.mfa_enabled {
        return Err(ApiError::Conflict(
            "two-step sign-in is already enabled".into(),
        ));
    }
    let secret = totp::generate_secret();
    let stored = encrypt_mfa_secret(&state, ctx.user_id, &secret)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    let updated = sqlx::query("UPDATE isp.users SET mfa_secret = $1, updated_at = now() WHERE id = $2 AND NOT mfa_enabled")
        .bind(&stored)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::Conflict(
            "two-step sign-in is already enabled".into(),
        ));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.mfa_setup", Outcome::Success)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(MfaSetupResponse {
        secret: totp::base32(&secret),
        otpauth_uri: totp::otpauth_uri(MFA_ISSUER, &ctx.email, &secret),
    }))
}

#[derive(Deserialize)]
pub struct MfaCodeRequest {
    pub code: String,
}

/// Confirms setup with a first code; enables MFA and marks this session verified.
pub async fn mfa_enable(
    State(state): State<AppState>,
    meta: ClientMeta,
    headers: axum::http::HeaderMap,
    ctx: AuthContext,
    Json(request): Json<MfaCodeRequest>,
) -> ApiResult<Json<MeResponse>> {
    state.auth_limit.check(meta.ip.as_deref())?;
    if ctx.mfa_enabled {
        return Err(ApiError::Conflict(
            "two-step sign-in is already enabled".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    let result = consume_mfa_code(&state, &mut tx, ctx.user_id, &request.code, true).await?;
    if result != "accepted" {
        audit::record(
            &mut tx,
            &AuditEvent::new("auth.mfa_enable", Outcome::Failure)
                .actor(ctx.user_id)
                .ip(meta.ip.as_deref()),
        )
        .await?;
        tx.commit().await?;
        return Err(ApiError::InvalidMfaCode);
    }
    sqlx::query("UPDATE isp.sessions SET mfa_verified = true WHERE id = $1")
        .bind(ctx.session_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.mfa_enable", Outcome::Success)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    let hash = auth::session_cookie_value(&headers)
        .and_then(token::hash_cookie_value)
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(reload_me(&state, &hash).await?))
}

/// Second sign-in step. Failed codes count toward the account lockout, and a
/// locked account's session is revoked.
pub async fn mfa_verify(
    State(state): State<AppState>,
    meta: ClientMeta,
    headers: axum::http::HeaderMap,
    ctx: AuthContext,
    Json(request): Json<MfaCodeRequest>,
) -> ApiResult<Json<MeResponse>> {
    state.auth_limit.check(meta.ip.as_deref())?;
    if !ctx.mfa_enabled {
        return Err(ApiError::BadRequest(
            "two-step sign-in is not enabled".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    let result = consume_mfa_code(&state, &mut tx, ctx.user_id, &request.code, false).await?;
    if result != "accepted" {
        let locked = result == "locked";
        if locked {
            sqlx::query("UPDATE isp.sessions SET revoked_at = now() WHERE id = $1")
                .bind(ctx.session_id)
                .execute(&mut *tx)
                .await?;
        }
        audit::record(
            &mut tx,
            &AuditEvent::new("auth.mfa_verify", Outcome::Failure)
                .actor(ctx.user_id)
                .ip(meta.ip.as_deref())
                .details(json!({ "locked": locked })),
        )
        .await?;
        tx.commit().await?;
        return Err(if locked {
            ApiError::Unauthenticated
        } else {
            ApiError::InvalidMfaCode
        });
    }
    sqlx::query("UPDATE isp.sessions SET mfa_verified = true WHERE id = $1")
        .bind(ctx.session_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.mfa_verify", Outcome::Success)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    let hash = auth::session_cookie_value(&headers)
        .and_then(token::hash_cookie_value)
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(reload_me(&state, &hash).await?))
}
