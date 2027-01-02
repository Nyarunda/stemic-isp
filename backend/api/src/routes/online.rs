//! Who is online now, ending a session, and blocking a device.
//!
//! Sessions come from the router's accounting reports, so this shows what the router last said, up to
//! about 20 minutes old. Ending a session only queues a disconnect (see `radius_disconnect`): nothing
//! is sent unless the operator has turned that sender on. A device is blocked by its one-way code and
//! is refused at the next login; its running session is ended where possible.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::Deserialize;
use serde_json::{json, Value};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::radius;
use crate::routes::vouchers::key_for_issue;
use crate::state::AppState;

const LIMIT: i64 = 300;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..32)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok())
        .collect()
}

pub async fn list(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    #[allow(clippy::type_complexity)]
    let monthly: Vec<(String, String, String, String, OffsetDateTime, i64, i64, i64)> =
        sqlx::query_as(
            "SELECT s.session_id, coalesce(r.name, ''), c.name, c.account_number, s.started_at, \
                    s.session_seconds, s.input_octets, s.output_octets \
               FROM isp.radius_sessions s \
               JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
          LEFT JOIN isp.routers r ON r.tenant_id = s.tenant_id AND r.id = s.router_id \
              WHERE s.tenant_id = $1 AND NOT s.closed AND s.updated_at > now() - interval '20 minutes' \
              ORDER BY s.updated_at DESC LIMIT $2",
        )
        .bind(tenant.tenant_id)
        .bind(LIMIT)
        .fetch_all(&mut *tx)
        .await?;
    #[allow(clippy::type_complexity)]
    let hotspot: Vec<(String, String, Vec<u8>, OffsetDateTime, i64, i64, i64, bool)> =
        sqlx::query_as(
            "SELECT s.session_id, coalesce(r.name, ''), s.device, s.started_at, \
                    s.session_seconds, s.input_octets, s.output_octets, \
                    EXISTS (SELECT 1 FROM isp.blocked_devices b WHERE b.tenant_id = s.tenant_id AND b.device = s.device) \
               FROM isp.hotspot_sessions s \
          LEFT JOIN isp.routers r ON r.tenant_id = s.tenant_id AND r.id = s.router_id \
              WHERE s.tenant_id = $1 AND NOT s.closed AND s.updated_at > now() - interval '20 minutes' \
              ORDER BY s.updated_at DESC LIMIT $2",
        )
        .bind(tenant.tenant_id)
        .bind(LIMIT)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut items: Vec<Value> = Vec::new();
    for (session, router, name, account, started, seconds, down, up) in monthly {
        items.push(json!({
            "kind": "monthly", "session_id": session, "router": router,
            "customer": name, "account": account, "started_at": started,
            "seconds": seconds, "bytes_in": down, "bytes_out": up, "can_block": false,
        }));
    }
    for (session, router, device, started, seconds, down, up, blocked) in hotspot {
        items.push(json!({
            "kind": "hotspot", "session_id": session, "router": router,
            "device": hex(&device)[..8], "started_at": started,
            "seconds": seconds, "bytes_in": down, "bytes_out": up,
            "can_block": !blocked, "blocked": blocked,
        }));
    }
    Ok(Json(
        json!({ "items": items, "note": "As last reported by the routers, up to about 20 minutes old." }),
    ))
}

async fn queue_end(
    tx: &mut sqlx::PgConnection,
    tenant: Uuid,
    router: Uuid,
    customer: Option<Uuid>,
    session: &str,
    by: Uuid,
) -> ApiResult<u64> {
    Ok(sqlx::query(
        "INSERT INTO isp.radius_disconnects (tenant_id, router_id, customer_id, session_id, requested_by) \
         SELECT $1, $2, $3, $4, $5 \
          WHERE NOT EXISTS (SELECT 1 FROM isp.radius_disconnects d \
                             WHERE d.tenant_id = $1 AND d.router_id = $2 AND d.session_id = $4 AND d.state = 'pending')",
    )
    .bind(tenant)
    .bind(router)
    .bind(customer)
    .bind(session)
    .bind(by)
    .execute(tx)
    .await?
    .rows_affected())
}

pub async fn end_session(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(session): Path<String>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let found: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT router_id, customer_id FROM isp.radius_sessions \
          WHERE tenant_id = $1 AND session_id = $2 AND NOT closed \
         UNION ALL \
         SELECT router_id, NULL FROM isp.hotspot_sessions \
          WHERE tenant_id = $1 AND session_id = $2 AND NOT closed LIMIT 2",
    )
    .bind(tenant.tenant_id)
    .bind(&session)
    .fetch_all(&mut *tx)
    .await?;
    // A session id is only unique per router. Never guess which router's session to end.
    if found.len() > 1 {
        return Err(ApiError::BadRequest(
            "that session id is open on more than one router".into(),
        ));
    }
    let (router, customer) = found.into_iter().next().ok_or(ApiError::NotFound)?;
    let queued = queue_end(
        &mut tx,
        tenant.tenant_id,
        router,
        customer,
        &session,
        ctx.user_id,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("session.end.requested", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "queued": queued })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// Block the device behind a session in the list...
    #[serde(default)]
    pub session_id: Option<String>,
    /// ...or a device address typed in. It is turned into its one-way code and not kept.
    #[serde(default)]
    pub mac: Option<String>,
    #[serde(default)]
    pub note: String,
}

pub async fn block(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<Block>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let note = request.note.trim().to_string();
    if note.chars().count() > 80 {
        return Err(ApiError::BadRequest(
            "the note is at most 80 characters".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let device: Vec<u8> = match (&request.session_id, &request.mac) {
        (Some(session), None) => {
            let rows: Vec<Vec<u8>> = sqlx::query_scalar(
                "SELECT device FROM isp.hotspot_sessions WHERE tenant_id = $1 AND session_id = $2 \
                  ORDER BY updated_at DESC LIMIT 2",
            )
            .bind(tenant.tenant_id)
            .bind(session)
            .fetch_all(&mut *tx)
            .await?;
            // A session id is only unique per router; two different devices would be a guess.
            if rows.len() > 1 && rows[0] != rows[1] {
                return Err(ApiError::BadRequest(
                    "that session id belongs to different devices on different routers".into(),
                ));
            }
            rows.into_iter().next().ok_or(ApiError::NotFound)?
        }
        (None, Some(mac)) => {
            let mac = radius::normalise_mac(mac)
                .ok_or_else(|| ApiError::BadRequest("that is not a device address".into()))?;
            let key = key_for_issue(&mut tx, &state, tenant.tenant_id).await?;
            crate::routes::radius::device_key(&key, tenant.tenant_id, &mac)?
        }
        _ => {
            return Err(ApiError::BadRequest(
                "give a session or a device address".into(),
            ))
        }
    };
    let inserted = sqlx::query(
        "INSERT INTO isp.blocked_devices (tenant_id, device, note, blocked_by) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id, device) DO NOTHING",
    )
    .bind(tenant.tenant_id)
    .bind(&device)
    .bind(&note)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    // End every running session of this device, not only the one clicked.
    let sessions: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT session_id, router_id FROM isp.hotspot_sessions \
          WHERE tenant_id = $1 AND device = $2 AND NOT closed AND updated_at > now() - interval '20 minutes'",
    )
    .bind(tenant.tenant_id)
    .bind(&device)
    .fetch_all(&mut *tx)
    .await?;
    for (session, router) in sessions {
        queue_end(
            &mut tx,
            tenant.tenant_id,
            router,
            None,
            &session,
            ctx.user_id,
        )
        .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("device.blocked", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "device": &hex(&device)[..8] })),
    )
    .await?;
    tx.commit().await?;
    Ok((
        if inserted == 1 {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(json!({ "id": hex(&device), "already": inserted == 0 })),
    ))
}

pub async fn blocked(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows: Vec<(Vec<u8>, String, OffsetDateTime)> = sqlx::query_as(
        "SELECT device, note, created_at FROM isp.blocked_devices WHERE tenant_id = $1 \
          ORDER BY created_at DESC LIMIT 500",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "items": rows.into_iter().map(|(d, note, at)| json!({
            "id": hex(&d), "device": &hex(&d)[..8], "note": note, "created_at": at
        })).collect::<Vec<_>>()
    })))
}

pub async fn unblock(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let device = unhex(&id).ok_or(ApiError::NotFound)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let removed =
        sqlx::query("DELETE FROM isp.blocked_devices WHERE tenant_id = $1 AND device = $2")
            .bind(tenant.tenant_id)
            .bind(&device)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if removed == 0 {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("device.unblocked", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "device": &id[..8] })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
