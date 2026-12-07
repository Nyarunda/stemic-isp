//! Authentication: sessions, the per-request [`AuthContext`], and the checks
//! every handler uses (`require_tenant`, `require_platform`).
//!
//! A tenant id is never taken from the browser. The active ISP is stored on
//! the server-side session, set only after membership is verified, and
//! re-checked against the database on every request.

pub mod password;
pub mod rate_limit;
pub mod token;
pub mod totp;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap};
use isp_domain::{Permission, PermissionSet};
use sqlx::PgConnection;
use std::net::SocketAddr;
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::client_ip::TrustedProxies;
use crate::db::Scope;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub const SESSION_COOKIE: &str = "isp_session";
/// Sessions are only written back (sliding expiry) when last seen more than
/// this many seconds ago, so ordinary requests cost no write.
const TOUCH_AFTER_SECONDS: i32 = 60;

#[derive(Clone, Debug)]
pub struct TenantMembership {
    pub tenant_id: Uuid,
    pub slug: String,
    pub name: String,
    pub role_key: String,
    pub role_rank: i32,
    pub role_requires_mfa: bool,
    pub permissions: PermissionSet,
}

#[derive(Clone, Debug)]
pub struct AuthContext {
    pub session_id: Uuid,
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub platform_staff: bool,
    pub mfa_enabled: bool,
    pub mfa_verified: bool,
    pub tenant: Option<TenantMembership>,
}

impl AuthContext {
    /// Signed in, including the second step when the user has MFA enabled.
    pub fn require_signed_in(&self) -> ApiResult<()> {
        if self.mfa_enabled && !self.mfa_verified {
            return Err(ApiError::MfaRequired);
        }
        Ok(())
    }

    /// Signed in, with an active ISP, a role that has `permission`, and MFA set
    /// up if that role requires it.
    pub fn require_tenant(&self, permission: Permission) -> ApiResult<&TenantMembership> {
        self.require_signed_in()?;
        let tenant = self.tenant.as_ref().ok_or(ApiError::NoTenantSelected)?;
        if tenant.role_requires_mfa && !self.mfa_enabled {
            return Err(ApiError::MfaSetupRequired);
        }
        if !tenant.permissions.contains(permission) {
            return Err(ApiError::Forbidden);
        }
        Ok(tenant)
    }

    /// Platform staff (our own team), always with MFA.
    pub fn require_platform(&self) -> ApiResult<()> {
        self.require_signed_in()?;
        if !self.platform_staff {
            return Err(ApiError::Forbidden);
        }
        if !self.mfa_enabled {
            return Err(ApiError::MfaSetupRequired);
        }
        Ok(())
    }

    /// Scope for work inside the active ISP. Platform rights are deliberately
    /// not included (least privilege).
    pub fn tenant_scope(&self, tenant: &TenantMembership) -> Scope {
        Scope {
            user_id: Some(self.user_id),
            tenant_id: Some(tenant.tenant_id),
            ..Scope::default()
        }
    }

    pub fn platform_scope(&self) -> Scope {
        Scope {
            user_id: Some(self.user_id),
            platform_staff: true,
            ..Scope::default()
        }
    }

    pub fn user_scope(&self) -> Scope {
        Scope::user(self.user_id)
    }
}

/// Serialize tenant membership changes and recheck the actor at the
/// transaction's authorization boundary. Other sensitive writes use a shared lock.
pub async fn revalidate_tenant_mutation(
    conn: &mut PgConnection,
    ctx: &AuthContext,
    tenant_id: Uuid,
    permission: Permission,
    exclusive: bool,
) -> ApiResult<i32> {
    let lock_sql = if exclusive {
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 1937011369))"
    } else {
        "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 1937011369))"
    };
    sqlx::query(lock_sql)
        .bind(tenant_id.to_string())
        .execute(&mut *conn)
        .await?;
    let rank: Option<i32> = sqlx::query_scalar(
        "SELECT r.rank FROM isp.sessions s \
         JOIN isp.users u ON u.id = s.user_id \
         JOIN isp.memberships m ON m.tenant_id = s.tenant_id AND m.user_id = u.id \
         JOIN isp.tenants t ON t.id = m.tenant_id \
         JOIN isp.roles r ON r.key = m.role_key \
         JOIN isp.role_permissions rp ON rp.role_key = r.key \
         WHERE s.id = $1 AND s.user_id = $2 AND s.tenant_id = $3 \
           AND s.revoked_at IS NULL AND s.idle_expires_at > now() AND s.absolute_expires_at > now() \
           AND u.status = 'active' AND m.status = 'active' AND t.status = 'active' \
           AND (NOT u.mfa_enabled OR s.mfa_verified) \
           AND (NOT r.requires_mfa OR (u.mfa_enabled AND s.mfa_verified)) \
           AND rp.permission_key = $4",
    )
    .bind(ctx.session_id)
    .bind(ctx.user_id)
    .bind(tenant_id)
    .bind(permission.key())
    .fetch_optional(conn)
    .await?;
    rank.ok_or(ApiError::Forbidden)
}

/// Client IP (resolved through trusted proxies) and user agent, for audit
/// records and rate limits.
#[derive(Clone, Debug, Default)]
pub struct ClientMeta {
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for ClientMeta {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let proxies = parts.extensions.get::<Arc<TrustedProxies>>();
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| match proxies {
                Some(proxies) => proxies.resolve(addr.ip(), &parts.headers),
                None => addr.ip().to_canonical(),
            })
            .map(|ip| ip.to_string());
        let user_agent = parts
            .headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.chars().take(512).collect());
        Ok(Self { ip, user_agent })
    }
}

pub fn session_cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value)
}

pub fn set_cookie_header(value: &str, max_age_seconds: i64, secure: bool) -> String {
    format!(
        "{SESSION_COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_seconds}{}",
        if secure { "; Secure" } else { "" }
    )
}

pub fn clear_cookie_header(secure: bool) -> String {
    set_cookie_header("", 0, secure)
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    id: Uuid,
    user_id: Uuid,
    tenant_id: Option<Uuid>,
    mfa_verified: bool,
    stale: bool,
}

#[derive(sqlx::FromRow)]
struct IdentityRow {
    email: String,
    display_name: String,
    status: String,
    is_platform_staff: bool,
    mfa_enabled: bool,
    role_key: Option<String>,
    rank: Option<i32>,
    requires_mfa: Option<bool>,
    slug: Option<String>,
    tenant_name: Option<String>,
    permissions: Vec<String>,
}

/// Loads the session for `token_hash` and everything a request needs to
/// authorise, in one transaction. `None` if the session is unknown, revoked,
/// expired, or belongs to a disabled user.
pub async fn load_context(
    conn: &mut PgConnection,
    token_hash: &[u8],
    idle_minutes: i64,
) -> Result<Option<AuthContext>, sqlx::Error> {
    // Selecting the session also sets app.user_id for the RLS policies that the
    // next query relies on: one round trip.
    let session = sqlx::query_as::<_, SessionRow>(
        "SELECT s.id, s.user_id, s.tenant_id, s.mfa_verified, \
                s.last_seen_at < now() - make_interval(secs => $2) AS stale, \
                set_config('app.user_id', s.user_id::text, true) AS _scope \
         FROM isp.sessions s \
         WHERE s.token_hash = $1 AND s.revoked_at IS NULL \
           AND s.idle_expires_at > now() AND s.absolute_expires_at > now()",
    )
    .bind(token_hash)
    .bind(f64::from(TOUCH_AFTER_SECONDS))
    .fetch_optional(&mut *conn)
    .await?;
    let Some(session) = session else {
        return Ok(None);
    };

    let identity = sqlx::query_as::<_, IdentityRow>(
        "SELECT u.email, u.display_name, u.status, u.is_platform_staff, u.mfa_enabled, \
                m.role_key, r.rank, r.requires_mfa, t.slug, t.display_name AS tenant_name, \
                coalesce(array_agg(rp.permission_key) FILTER (WHERE rp.permission_key IS NOT NULL), '{}') AS permissions \
         FROM isp.users u \
         LEFT JOIN isp.memberships m ON m.user_id = u.id AND m.tenant_id = $2 AND m.status = 'active' \
         LEFT JOIN isp.tenants t ON t.id = m.tenant_id AND t.status = 'active' \
         LEFT JOIN isp.roles r ON r.key = m.role_key \
         LEFT JOIN isp.role_permissions rp ON rp.role_key = r.key \
         WHERE u.id = $1 \
         GROUP BY u.id, u.email, u.display_name, u.status, u.is_platform_staff, u.mfa_enabled, \
                  m.role_key, r.rank, r.requires_mfa, t.slug, t.display_name",
    )
    .bind(session.user_id)
    .bind(session.tenant_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(identity) = identity else {
        return Ok(None);
    };

    if identity.status != "active" {
        sqlx::query("UPDATE isp.sessions SET revoked_at = now() WHERE id = $1")
            .bind(session.id)
            .execute(&mut *conn)
            .await?;
        return Ok(None);
    }

    if session.stale {
        sqlx::query(
            "UPDATE isp.sessions SET last_seen_at = now(), \
                    idle_expires_at = least(now() + make_interval(mins => $2), absolute_expires_at) \
             WHERE id = $1",
        )
        .bind(session.id)
        .bind(i32::try_from(idle_minutes).unwrap_or(30))
        .execute(&mut *conn)
        .await?;
    }

    let tenant = match (session.tenant_id, identity.role_key, identity.slug) {
        (Some(tenant_id), Some(role_key), Some(slug)) => Some(TenantMembership {
            tenant_id,
            slug,
            name: identity.tenant_name.unwrap_or_default(),
            role_key,
            role_rank: identity.rank.unwrap_or(0),
            role_requires_mfa: identity.requires_mfa.unwrap_or(true),
            permissions: identity
                .permissions
                .iter()
                .filter_map(|k| Permission::from_key(k))
                .collect(),
        }),
        _ => None,
    };

    Ok(Some(AuthContext {
        session_id: session.id,
        user_id: session.user_id,
        email: identity.email,
        display_name: identity.display_name,
        platform_staff: identity.is_platform_staff,
        mfa_enabled: identity.mfa_enabled,
        mfa_verified: session.mfa_verified,
        tenant,
    }))
}

impl FromRequestParts<AppState> for AuthContext {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let hash = session_cookie_value(&parts.headers)
            .and_then(token::hash_cookie_value)
            .ok_or(ApiError::Unauthenticated)?;
        let mut tx = state.pool.begin().await?;
        let context =
            load_context(&mut tx, &hash, state.config.session_idle.whole_minutes()).await?;
        tx.commit().await?;
        context.ok_or(ApiError::Unauthenticated)
    }
}

pub fn unix_now() -> u64 {
    u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn finds_session_cookie_among_others() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; isp_session=abc; b=2"),
        );
        assert_eq!(session_cookie_value(&headers), Some("abc"));
    }

    #[test]
    fn cookie_attributes() {
        let cookie = set_cookie_header("tok", 3600, true);
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Strict"));
        assert!(cookie.ends_with("; Secure"));
        assert!(clear_cookie_header(false).contains("Max-Age=0"));
    }

    fn context(
        mfa_enabled: bool,
        mfa_verified: bool,
        tenant: Option<TenantMembership>,
    ) -> AuthContext {
        AuthContext {
            session_id: Uuid::nil(),
            user_id: Uuid::nil(),
            email: "a@b.co".into(),
            display_name: "A".into(),
            platform_staff: false,
            mfa_enabled,
            mfa_verified,
            tenant,
        }
    }

    fn membership(requires_mfa: bool, permissions: &[Permission]) -> TenantMembership {
        TenantMembership {
            tenant_id: Uuid::nil(),
            slug: "isp".into(),
            name: "ISP".into(),
            role_key: "admin".into(),
            role_rank: 80,
            role_requires_mfa: requires_mfa,
            permissions: permissions.iter().copied().collect(),
        }
    }

    #[test]
    fn mfa_pending_blocks_everything() {
        let ctx = context(
            true,
            false,
            Some(membership(false, &[Permission::UsersRead])),
        );
        assert!(matches!(
            ctx.require_tenant(Permission::UsersRead),
            Err(ApiError::MfaRequired)
        ));
    }

    #[test]
    fn role_requiring_mfa_needs_setup() {
        let ctx = context(
            false,
            false,
            Some(membership(true, &[Permission::UsersRead])),
        );
        assert!(matches!(
            ctx.require_tenant(Permission::UsersRead),
            Err(ApiError::MfaSetupRequired)
        ));
    }

    #[test]
    fn missing_permission_is_forbidden() {
        let ctx = context(
            false,
            false,
            Some(membership(false, &[Permission::UsersRead])),
        );
        assert!(ctx.require_tenant(Permission::UsersRead).is_ok());
        assert!(matches!(
            ctx.require_tenant(Permission::UsersManage),
            Err(ApiError::Forbidden)
        ));
    }

    #[test]
    fn no_tenant_selected() {
        let ctx = context(false, false, None);
        assert!(matches!(
            ctx.require_tenant(Permission::TenantRead),
            Err(ApiError::NoTenantSelected)
        ));
    }

    #[test]
    fn tenant_scope_never_carries_platform_rights() {
        let mut ctx = context(true, true, Some(membership(false, &[])));
        ctx.platform_staff = true;
        let tenant = ctx.tenant.clone().unwrap();
        let scope = ctx.tenant_scope(&tenant);
        assert!(!scope.platform_staff);
        assert_eq!(scope.tenant_id, Some(Uuid::nil()));
    }
}
