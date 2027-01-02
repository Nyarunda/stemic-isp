//! Remembered devices. When the ISP turns this on, a device that logs in with a pass code is remembered for a number
//! of days (default 30) so it can reconnect to the same pass while the pass still has time, without the code.
//! It never gives time back: the pass's end is fixed. Only a keyed pseudonym of the device is stored. The router's
//! login page must log in by device address for the reconnect to reach the authorize answer.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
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
use crate::radius;
use crate::routes::radius::{device_key, pass_speeds, record_failure, refuse};
use crate::routes::vouchers::{key_for_issue, KEY_NAME};
use crate::secrets_store;
use crate::state::AppState;

#[derive(Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct RememberSettings {
    pub enabled: bool,
    pub days: i16,
}

#[derive(Serialize)]
pub struct RememberView {
    pub enabled: bool,
    pub days: i16,
    /// Devices remembered right now.
    pub remembered: i64,
}

pub(crate) async fn settings(
    conn: &mut PgConnection,
    tenant_id: Uuid,
) -> Result<RememberSettings, sqlx::Error> {
    Ok(sqlx::query_as::<_, RememberSettings>(
        "SELECT enabled, days FROM isp.hotspot_remember_settings WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(conn)
    .await?
    .unwrap_or(RememberSettings {
        enabled: false,
        days: 30,
    }))
}

async fn view(conn: &mut PgConnection, tenant_id: Uuid) -> Result<RememberView, sqlx::Error> {
    let s = settings(&mut *conn, tenant_id).await?;
    let remembered: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.hotspot_remembered_devices WHERE tenant_id = $1 AND remembered_until > now()",
    )
    .bind(tenant_id)
    .fetch_one(conn)
    .await?;
    Ok(RememberView {
        enabled: s.enabled,
        days: s.days,
        remembered,
    })
}

pub async fn get(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<RememberView>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let out = view(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

pub async fn put(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<RememberSettings>,
) -> ApiResult<Json<RememberView>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if !(1..=90).contains(&request.days) {
        return Err(ApiError::BadRequest(
            "remember a device for 1 to 90 days".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    if request.enabled {
        key_for_issue(&mut tx, &state, tenant.tenant_id).await?;
    }
    sqlx::query(
        "INSERT INTO isp.hotspot_remember_settings (tenant_id, enabled, days, updated_by) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id) DO UPDATE SET enabled = EXCLUDED.enabled, days = EXCLUDED.days, \
             updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(tenant.tenant_id)
    .bind(request.enabled)
    .bind(request.days)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("hotspot.remember.settings", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "enabled": request.enabled, "days": request.days })),
    )
    .await?;
    let out = view(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// Forget every remembered device of this ISP. The audit holds only how many.
pub async fn forget_all(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
) -> ApiResult<Json<RememberView>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    let gone = sqlx::query("DELETE FROM isp.hotspot_remembered_devices WHERE tenant_id = $1")
        .bind(tenant.tenant_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    audit::record(
        &mut tx,
        &AuditEvent::new("hotspot.remember.forget_all", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "forgotten": gone })),
    )
    .await?;
    let out = view(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// After a successful pass login: remember the device if the ISP has this on, and clear long-expired rows.
pub(crate) async fn remember_after_login(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    device: &[u8],
    pass_id: Uuid,
) -> ApiResult<()> {
    let s = settings(&mut *conn, tenant_id).await?;
    if !s.enabled {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM isp.hotspot_remembered_devices WHERE tenant_id = $1 AND remembered_until < now() - interval '1 day'",
    )
    .bind(tenant_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO isp.hotspot_remembered_devices (tenant_id, device_key, pass_id, remembered_until) \
         VALUES ($1, $2, $3, now() + make_interval(days => $4)) \
         ON CONFLICT (tenant_id, device_key) DO UPDATE SET pass_id = EXCLUDED.pass_id, \
             remembered_until = EXCLUDED.remembered_until",
    )
    .bind(tenant_id)
    .bind(device)
    .bind(pass_id)
    .bind(i32::from(s.days))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The authorize answer for a device-address login. Every refusal looks like any other refusal.
pub(crate) async fn login(
    state: &AppState,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    tenant_id: Uuid,
    mac: &str,
) -> ApiResult<Response> {
    let s = settings(&mut tx, tenant_id).await?;
    let key = secrets_store::get(&mut tx, &state.config.keyring, tenant_id, KEY_NAME).await?;
    let (true, Some(key)) = (s.enabled, key) else {
        record_failure(&mut tx, &state.config.keyring, tenant_id, mac).await?;
        tx.commit().await?;
        return Ok(refuse());
    };
    let device = device_key(&key, tenant_id, mac)?;
    let remembered: Option<Uuid> = sqlx::query_scalar(
        "SELECT pass_id FROM isp.hotspot_remembered_devices \
          WHERE tenant_id = $1 AND device_key = $2 AND remembered_until > now()",
    )
    .bind(tenant_id)
    .bind(&device)
    .fetch_optional(&mut *tx)
    .await?;
    let end: Option<OffsetDateTime> = match remembered {
        Some(pass_id) => {
            sqlx::query_scalar(
                "SELECT end_at FROM isp.hotspot_access_grants \
                  WHERE tenant_id = $1 AND pass_id = $2 AND device_key = $3",
            )
            .bind(tenant_id)
            .bind(pass_id)
            .bind(&device)
            .fetch_optional(&mut *tx)
            .await?
        }
        None => None,
    };
    let timeout = end.and_then(|e| radius::remembered_timeout(OffsetDateTime::now_utc(), e));
    let (Some(timeout), Some(pass_id)) = (timeout, remembered) else {
        // Not remembered, or the pass has run out: the guest enters a code.
        record_failure(&mut tx, &state.config.keyring, tenant_id, mac).await?;
        tx.commit().await?;
        return Ok(refuse());
    };
    let speeds = pass_speeds(&mut tx, tenant_id, pass_id).await?;
    tx.commit().await?;
    let mut reply = json!({ "reply:Session-Timeout": { "value": [timeout], "op": ":=" } });
    if let Some((up, down)) = speeds {
        reply["reply:Mikrotik-Rate-Limit"] =
            json!({ "value": [format!("{up}k/{down}k")], "op": ":=" });
    }
    Ok((StatusCode::OK, Json(reply)).into_response())
}
