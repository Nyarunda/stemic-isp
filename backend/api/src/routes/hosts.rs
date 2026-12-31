//! Web addresses for each ISP, managed by platform staff, and the public "which address is this".

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::host::{self, Surface};
use crate::state::AppState;

/// What kind of address the browser is on. Public: the short name and display name are what the
/// ISP's public pages already show.
pub async fn whoami(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    Ok(Json(match host::surface(&state, &headers).await? {
        Surface::Open => json!({ "surface": "open" }),
        Surface::Admin => json!({ "surface": "admin" }),
        Surface::Support => json!({ "surface": "support" }),
        Surface::Isp { slug, name, .. } => json!({ "surface": "isp", "slug": slug, "name": name }),
        Surface::Unknown => json!({ "surface": "unknown" }),
    }))
}

/// The address this ISP's customers and staff should use, for the links shown in settings.
/// `origin` is null when no address has been handed out; the page then uses its own address.
pub async fn mine(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    ctx.require_signed_in()?;
    let tenant = ctx
        .tenant
        .as_ref()
        .ok_or(ApiError::NoTenantSelected)?
        .tenant_id;
    Ok(Json(
        json!({ "origin": host::public_origin(&state, tenant).await }),
    ))
}

/// The configured addresses, for the platform's "choose an address" form.
pub async fn settings(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let h = &state.config.hosts;
    Ok(Json(json!({
        "admin": h.admin, "support": h.support, "base_domains": h.isp_base_domains,
        "enforced": h.enforced(),
    })))
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(tenant): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT host, kind FROM isp.tenant_hosts WHERE tenant_id = $1 ORDER BY created_at, host",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "items": rows.into_iter().map(|(host, kind)| json!({ "host": host, "kind": kind })).collect::<Vec<_>>()
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddHost {
    /// A name under one of the platform's base domains: `oxywifi` + `stemic.net`.
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub base_domain: Option<String>,
    /// An ISP's own domain, added by hand after the platform has checked they own it.
    #[serde(default)]
    pub custom_host: Option<String>,
}

pub async fn add(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(tenant): Path<Uuid>,
    Json(request): Json<AddHost>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    let plan = &state.config.hosts;
    let (host, kind) = match (&request.label, &request.base_domain, &request.custom_host) {
        (Some(label), Some(base), None) => {
            let base = host::normalise(base)
                .filter(|b| plan.isp_base_domains.contains(b))
                .ok_or_else(|| {
                    ApiError::BadRequest("choose one of the platform's domains".into())
                })?;
            if !host::valid_label(label) {
                return Err(ApiError::BadRequest(
                    "the name must be 2 to 40 lower-case letters, digits or hyphens, and not a reserved name"
                        .into(),
                ));
            }
            (format!("{label}.{base}"), "subdomain")
        }
        (None, None, Some(custom)) => {
            let custom = host::normalise(custom)
                .ok_or_else(|| ApiError::BadRequest("that is not a valid domain name".into()))?;
            let ours = plan.admin.as_deref() == Some(custom.as_str())
                || plan.support.as_deref() == Some(custom.as_str())
                || plan
                    .isp_base_domains
                    .iter()
                    .any(|b| custom == *b || custom.ends_with(&format!(".{b}")));
            if ours {
                return Err(ApiError::BadRequest(
                    "use the name and domain form for the platform's own domains".into(),
                ));
            }
            (custom, "custom")
        }
        _ => {
            return Err(ApiError::BadRequest(
                "give a name and a domain, or a custom domain".into(),
            ))
        }
    };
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
    let inserted = sqlx::query(
        "INSERT INTO isp.tenant_hosts (host, tenant_id, kind, created_by) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (host) DO NOTHING",
    )
    .bind(&host)
    .bind(tenant)
    .bind(kind)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(ApiError::Conflict("that address is already taken".into()));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("tenant.host.added", Outcome::Success)
            .tenant(tenant)
            .actor(ctx.user_id)
            .target("tenant", tenant)
            .ip(meta.ip.as_deref())
            .details(json!({ "host": host, "kind": kind })),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "host": host, "kind": kind })),
    ))
}

pub async fn remove(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path((tenant, host_name)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    ctx.require_platform(PlatformPermission::TenantsManage)?;
    let host_name = host::normalise(&host_name).ok_or(ApiError::NotFound)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let removed = sqlx::query("DELETE FROM isp.tenant_hosts WHERE tenant_id = $1 AND host = $2")
        .bind(tenant)
        .bind(&host_name)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("tenant.host.removed", Outcome::Success)
            .tenant(tenant)
            .actor(ctx.user_id)
            .target("tenant", tenant)
            .ip(meta.ip.as_deref())
            .details(json!({ "host": host_name })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
pub struct AskQuery {
    pub domain: String,
}

/// Asked by the web server before it gets a certificate for a name: 200 if the name is ours,
/// 404 if not. It says nothing else, and the public side of the web server does not forward it.
pub async fn tls_ask(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<AskQuery>,
) -> ApiResult<axum::http::StatusCode> {
    if crate::host::is_ours(&state, &query.domain).await? {
        Ok(axum::http::StatusCode::OK)
    } else {
        Ok(axum::http::StatusCode::NOT_FOUND)
    }
}
