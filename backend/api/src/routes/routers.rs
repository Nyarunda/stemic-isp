//! Inventory registration is database-only. No DNS lookup, socket or router
//! command is allowed here. A later tunnel-aware worker will use the record.

use std::net::Ipv4Addr;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::secrets_store;
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct RouterView {
    pub id: Uuid,
    pub name: String,
    pub site: String,
    pub management_ip: String,
    pub api_port: i32,
    pub tls_fingerprint: String,
    pub revision: i64,
    pub routeros_major: Option<i16>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub retired_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

const FIELDS: &str =
    "id, name, site, host(management_ip) AS management_ip, api_port, tls_fingerprint, revision, routeros_major, retired_at, updated_at";

#[derive(Deserialize)]
pub struct ListQuery {
    pub after: Option<Uuid>,
    pub limit: Option<i64>,
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<RouterView>>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, RouterView>(&format!(
        "SELECT {FIELDS} FROM isp.routers WHERE tenant_id=$1 AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT $3"
    ))
    .bind(tenant.tenant_id)
    .bind(query.after)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn load(conn: &mut PgConnection, tenant_id: Uuid, id: Uuid) -> ApiResult<RouterView> {
    sqlx::query_as::<_, RouterView>(&format!(
        "SELECT {FIELDS} FROM isp.routers WHERE tenant_id=$1 AND id=$2"
    ))
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or(ApiError::NotFound)
}

pub async fn get(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<RouterView>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let row = load(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub name: String,
    #[serde(default)]
    pub site: String,
    /// 6 or 7, as staff say it. Not read from the router. Empty means not known.
    #[serde(default)]
    pub routeros_major: Option<i16>,
}

impl Metadata {
    fn validate(&self) -> ApiResult<()> {
        match self.routeros_major {
            None | Some(7) => {}
            Some(6) => {
                return Err(ApiError::BadRequest(
                    "RouterOS 6 cannot join the WireGuard tunnel; upgrade the router to RouterOS 7 first".into(),
                ))
            }
            Some(_) => return Err(ApiError::BadRequest("RouterOS version must be 6 or 7".into())),
        }
        if self.name.trim().is_empty()
            || self.name.trim().chars().count() > 100
            || self.site.trim().chars().count() > 100
            || self.name.chars().any(char::is_control)
            || self.site.chars().any(char::is_control)
        {
            return Err(ApiError::BadRequest(
                "invalid router name or site (maximum 100 characters)".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub management_ip: String,
    #[serde(default = "default_port")]
    pub api_port: u16,
    pub tls_fingerprint: String,
    pub username: String,
    pub password: String,
}

fn default_port() -> u16 {
    8729
}

fn private_ip(value: &str) -> ApiResult<Ipv4Addr> {
    let ip: Ipv4Addr = value
        .trim()
        .parse()
        .map_err(|_| ApiError::BadRequest("enter a private IPv4 management address".into()))?;
    let octets = ip.octets();
    if !(ip.is_private() || (octets[0] == 100 && (64..=127).contains(&octets[1]))) {
        return Err(ApiError::BadRequest(
            "only private or shared-address IPv4 management IPs are supported".into(),
        ));
    }
    Ok(ip)
}

fn fingerprint(value: &str) -> ApiResult<String> {
    let hex: String = value.chars().filter(|c| !matches!(c, ':' | ' ')).collect();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::BadRequest(
            "enter the router certificate SHA-256 fingerprint".into(),
        ));
    }
    Ok(hex.to_ascii_lowercase())
}

#[derive(Serialize)]
struct Credential<'a> {
    username: &'a str,
    password: &'a str,
}

impl Connection {
    fn validated(&self) -> ApiResult<(String, String, Vec<u8>)> {
        let ip = private_ip(&self.management_ip)?.to_string();
        let pin = fingerprint(&self.tls_fingerprint)?;
        if self.api_port == 0
            || self.username.trim().is_empty()
            || self.username.len() > 128
            || self.password.is_empty()
            || self.password.len() > 1024
            || self.username.chars().any(char::is_control)
            || self.password.chars().any(char::is_control)
        {
            return Err(ApiError::BadRequest(
                "invalid API port or credentials".into(),
            ));
        }
        let bytes = serde_json::to_vec(&Credential {
            username: &self.username,
            password: &self.password,
        })
        .map_err(|_| ApiError::Internal("credential serialization failed".into()))?;
        if bytes.len() > 8192 {
            return Err(ApiError::BadRequest("credential is too large".into()));
        }
        Ok((ip, pin, bytes))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterRequest {
    pub metadata: Metadata,
    pub connection: Connection,
}

fn require_credential_mfa(ctx: &AuthContext) -> ApiResult<()> {
    ctx.require_tenant(Permission::RoutersCredentials)?;
    if !ctx.mfa_enabled {
        return Err(ApiError::MfaSetupRequired);
    }
    if !ctx.mfa_verified {
        return Err(ApiError::MfaRequired);
    }
    Ok(())
}

pub async fn register(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<RouterView>)> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    require_credential_mfa(&ctx)?;
    request.metadata.validate()?;
    let (ip, pin, credential) = request.connection.validated()?;
    let id = Uuid::new_v4();
    let secret_name = format!("router.{id}");
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersCredentials,
        true,
    )
    .await?;
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        &secret_name,
        &credential,
    )
    .await?;
    let row = sqlx::query_as::<_, RouterView>(&format!(
        "INSERT INTO isp.routers (tenant_id,id,name,site,management_ip,api_port,tls_fingerprint,credential_name,created_by,routeros_major) \
         VALUES ($1,$2,$3,$4,$5::inet,$6,$7,$8,$9,$10) RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(request.metadata.name.trim())
    .bind(request.metadata.site.trim())
    .bind(ip)
    .bind(i32::from(request.connection.api_port))
    .bind(pin)
    .bind(secret_name)
    .bind(ctx.user_id)
    .bind(request.metadata.routeros_major)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.register", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    pub revision: i64,
    pub metadata: Metadata,
}

async fn require_current(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    id: Uuid,
    revision: i64,
) -> ApiResult<()> {
    let current: Option<(i64, Option<OffsetDateTime>)> = sqlx::query_as(
        "SELECT revision, retired_at FROM isp.routers WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    let (actual, retired) = current.ok_or(ApiError::NotFound)?;
    if actual != revision || retired.is_some() {
        return Err(ApiError::Conflict(
            "router changed or retired; refresh inventory".into(),
        ));
    }
    Ok(())
}

pub async fn update(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<UpdateRequest>,
) -> ApiResult<Json<RouterView>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    request.metadata.validate()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    require_current(&mut tx, tenant.tenant_id, id, request.revision).await?;
    let row = sqlx::query_as::<_, RouterView>(&format!(
        "UPDATE isp.routers SET name=$3,site=$4,routeros_major=$5,revision=revision+1,updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(request.metadata.name.trim())
    .bind(request.metadata.site.trim())
    .bind(request.metadata.routeros_major)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotateRequest {
    pub revision: i64,
    pub connection: Connection,
}

pub async fn rotate_credentials(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RotateRequest>,
) -> ApiResult<Json<RouterView>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    require_credential_mfa(&ctx)?;
    let (ip, pin, credential) = request.connection.validated()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersCredentials,
        true,
    )
    .await?;
    require_current(&mut tx, tenant.tenant_id, id, request.revision).await?;
    // Endpoint and pin changes require fresh credentials in the same request.
    // No generic metadata patch can silently redirect an existing password.
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        &format!("router.{id}"),
        &credential,
    )
    .await?;
    let row = sqlx::query_as::<_, RouterView>(&format!(
        "UPDATE isp.routers SET management_ip=$3::inet,api_port=$4,tls_fingerprint=$5,revision=revision+1,updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id).bind(id).bind(ip)
    .bind(i32::from(request.connection.api_port)).bind(pin)
    .fetch_one(&mut *tx).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.credentials_rotate", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetireRequest {
    pub revision: i64,
}

pub async fn retire(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RetireRequest>,
) -> ApiResult<Json<RouterView>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersManage,
        true,
    )
    .await?;
    require_current(&mut tx, tenant.tenant_id, id, request.revision).await?;
    let row = sqlx::query_as::<_, RouterView>(&format!(
        "UPDATE isp.routers SET retired_at=now(),revision=revision+1,updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.retire", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", id)
            .ip(meta.ip.as_deref())
            .details(json!({"revision":row.revision})),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_address_and_pin_validation() {
        for ip in ["10.0.0.1", "192.168.88.1", "172.16.0.1", "100.64.0.1"] {
            assert!(private_ip(ip).is_ok());
        }
        for ip in [
            "127.0.0.1",
            "169.254.169.254",
            "8.8.8.8",
            "::1",
            "router.test",
            "0.0.0.0",
        ] {
            assert!(private_ip(ip).is_err());
        }
        assert_eq!(fingerprint(&"AB:".repeat(32)).ok(), Some("ab".repeat(32)));
        assert!(fingerprint("abcd").is_err());
    }
}

#[derive(Deserialize)]
pub struct PreviewQuery {
    #[serde(default)]
    pub radius_address: String,
}

/// The RADIUS settings this router would need, as text to read. Read-only: it
/// builds a document, touches no router, and never contains a secret.
pub async fn radius_preview(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Query(q): Query<PreviewQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let row = load(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    let text = crate::router_config::render(&crate::router_config::Preview {
        tenant: tenant.tenant_id,
        router: id,
        router_name: &row.name,
        radius_address: q.radius_address.trim(),
    });
    Ok(Json(json!({
        "nas_identifier": crate::router_config::nas_identifier(tenant.tenant_id, id),
        "preview_only": true,
        "text": text,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisconnectTarget {
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    /// The shared secret the router uses for disconnect messages. Sealed on save; never shown again.
    pub secret: String,
}

/// Where instant-disconnect messages for this router go. The secret is sealed like a router login.
pub async fn put_disconnect_target(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<DisconnectTarget>,
) -> ApiResult<Json<serde_json::Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    require_credential_mfa(&ctx)?;
    let ip: Ipv4Addr = request
        .host
        .trim()
        .parse()
        .map_err(|_| ApiError::BadRequest("host must be an IPv4 address".into()))?;
    if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || ip.is_link_local() {
        return Err(ApiError::BadRequest("that address cannot be used".into()));
    }
    let port = request.port.unwrap_or(3799);
    if port == 0 || request.secret.len() < 16 || request.secret.len() > 128 {
        return Err(ApiError::BadRequest(
            "port 1-65535 and a secret of 16 to 128 characters are required".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    for permission in [Permission::RoutersManage, Permission::RoutersCredentials] {
        auth::revalidate_tenant_mutation(&mut tx, &ctx, tenant.tenant_id, permission, true).await?;
    }
    load(&mut tx, tenant.tenant_id, id).await?;
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        &crate::radius_disconnect::secret_name(id),
        request.secret.as_bytes(),
    )
    .await?;
    sqlx::query(
        "INSERT INTO isp.router_coa (tenant_id, router_id, host, port, enabled) VALUES ($1,$2,$3,$4,true) \
         ON CONFLICT (tenant_id, router_id) DO UPDATE SET host = EXCLUDED.host, port = EXCLUDED.port, \
             enabled = true, updated_at = now()",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(ip.to_string())
    .bind(i32::from(port))
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.disconnect_target.set", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "saved": true, "port": port })))
}
