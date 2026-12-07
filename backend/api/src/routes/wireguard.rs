//! Desired WireGuard peer state. Public keys only. No privileged executor,
//! network calls, endpoint dialing, handshake claims or private keys.
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use base64::{engine::general_purpose::STANDARD, Engine};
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
use crate::state::AppState;

const FIELDS: &str = "id, router_id, encode(public_key,'base64') AS public_key, host(tunnel_ip) AS tunnel_ip, created_at";

#[derive(Serialize, sqlx::FromRow)]
pub struct Peer {
    pub id: Uuid,
    pub router_id: Uuid,
    pub public_key: String,
    pub tunnel_ip: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Serialize)]
pub struct PeerState {
    pub desired_peer: Option<Peer>,
    pub applied: bool,
}

fn parse_key(value: &str) -> ApiResult<Vec<u8>> {
    let invalid = || ApiError::BadRequest("enter a canonical WireGuard public key".into());
    if value.len() != 44 {
        return Err(invalid());
    }
    let key = STANDARD.decode(value).map_err(|_| invalid())?;
    if key.len() != 32 || key.iter().all(|b| *b == 0) || STANDARD.encode(&key) != value {
        return Err(invalid());
    }
    Ok(key)
}

async fn load_router(conn: &mut PgConnection, tenant: Uuid, id: Uuid) -> ApiResult<bool> {
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT retired_at IS NULL FROM isp.routers WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    active.ok_or(ApiError::NotFound)
}

async fn load_peer(conn: &mut PgConnection, tenant: Uuid, router: Uuid) -> ApiResult<Option<Peer>> {
    Ok(sqlx::query_as::<_, Peer>(&format!(
        "SELECT {FIELDS} FROM isp.wireguard_peers WHERE tenant_id=$1 AND router_id=$2 AND revoked_at IS NULL"
    ))
    .bind(tenant).bind(router).fetch_optional(conn).await?)
}

fn require_mfa(ctx: &AuthContext) -> ApiResult<()> {
    ctx.require_tenant(Permission::RoutersCredentials)?;
    if !ctx.mfa_enabled {
        return Err(ApiError::MfaSetupRequired);
    }
    if !ctx.mfa_verified {
        return Err(ApiError::MfaRequired);
    }
    Ok(())
}

pub async fn current(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<PeerState>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    load_router(&mut tx, tenant.tenant_id, id).await?;
    let desired_peer = load_peer(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(PeerState {
        desired_peer,
        applied: false,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceRequest {
    pub public_key: String,
    // null for first registration; the current ID for rotation.
    pub expected_peer_id: Option<Uuid>,
}

async fn revoke_existing(
    conn: &mut PgConnection,
    tenant: Uuid,
    router: Uuid,
    peer: Uuid,
) -> ApiResult<()> {
    let count = sqlx::query(
        "UPDATE isp.wireguard_peers SET revoked_at=clock_timestamp() \
         WHERE tenant_id=$1 AND router_id=$2 AND id=$3 AND revoked_at IS NULL",
    )
    .bind(tenant)
    .bind(router)
    .bind(peer)
    .execute(conn)
    .await?
    .rows_affected();
    if count != 1 {
        return Err(ApiError::Conflict("peer changed; refresh".into()));
    }
    Ok(())
}

pub async fn replace(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
    Json(request): Json<ReplaceRequest>,
) -> ApiResult<(StatusCode, Json<PeerState>)> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    require_mfa(&ctx)?;
    let key = parse_key(&request.public_key)?;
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
    if !load_router(&mut tx, tenant.tenant_id, router).await? {
        return Err(ApiError::Conflict("router is retired".into()));
    }
    // Bound each tenant's lifetime allocation budget; address reclamation
    // requires an executor that can prove old routes and peers are absent.
    let allocations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.wireguard_peers WHERE tenant_id=$1")
            .bind(tenant.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
    if allocations >= 1024 {
        return Err(ApiError::Conflict(
            "tenant tunnel allocation budget exhausted".into(),
        ));
    }
    let previous = load_peer(&mut tx, tenant.tenant_id, router).await?;
    if previous.as_ref().map(|p| p.id) != request.expected_peer_id {
        return Err(ApiError::Conflict("peer changed; refresh".into()));
    }
    if let Some(old) = previous.as_ref() {
        revoke_existing(&mut tx, tenant.tenant_id, router, old.id).await?;
    }
    let id = Uuid::new_v4();
    let row = sqlx::query_as::<_, Peer>(&format!(
        "INSERT INTO isp.wireguard_peers(tenant_id,router_id,id,public_key,created_by) \
         VALUES($1,$2,$3,$4,$5) RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(router)
    .bind(id)
    .bind(key)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("2200H") => {
            return Err(ApiError::Conflict(
                "tunnel address pool exhausted; contact platform administrator".into(),
            ));
        }
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("23505") => {
            return Err(ApiError::Conflict("this key cannot be used".into()));
        }
        Err(error) => return Err(error.into()),
    };
    audit::record(
        &mut tx,
        &AuditEvent::new(
            if previous.is_some() {
                "wireguard.rotate"
            } else {
                "wireguard.register"
            },
            Outcome::Success,
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("router", router)
        .ip(meta.ip.as_deref())
        .details(json!({"peer_id": id,"previous_peer_id":request.expected_peer_id})),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(PeerState {
            desired_peer: Some(row),
            applied: false,
        }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeRequest {
    pub expected_peer_id: Uuid,
}

pub async fn revoke(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(router): Path<Uuid>,
    Json(request): Json<RevokeRequest>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::RoutersManage)?;
    require_mfa(&ctx)?;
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
    if !load_router(&mut tx, tenant.tenant_id, router).await? {
        return Err(ApiError::Conflict("router is retired".into()));
    }
    revoke_existing(&mut tx, tenant.tenant_id, router, request.expected_peer_id).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("wireguard.revoke", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", router)
            .ip(meta.ip.as_deref())
            .details(json!({"peer_id":request.expected_peer_id})),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_must_be_canonical_nonzero_32_byte_values() {
        assert_eq!(
            parse_key(&STANDARD.encode([7u8; 32])).ok(),
            Some(vec![7; 32])
        );
        assert!(parse_key(&STANDARD.encode([0u8; 32])).is_err());
        assert!(parse_key(&STANDARD.encode([7u8; 31])).is_err());
        assert!(parse_key("not-a-public-key").is_err());
    }
}
