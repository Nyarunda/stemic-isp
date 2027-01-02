//! Free hotspot trials. The ISP turns them on and chooses the length, the speed and a daily limit
//! (`GET/PUT /api/hotspot-trial`). A guest gets one trial per device, ever: the hotspot login page sends the
//! user name and password `trial`, and the RADIUS authorize answer grants a short session at the trial speed.
//! Nothing here touches a router. The device is the same keyed pseudonym passes use, never an address, and the
//! audit holds no device, address or number.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::radius::{self, TrialVerdict};
use crate::routes::radius::{device_key, record_failure, refuse};
use crate::routes::vouchers::{key_for_issue, KEY_NAME};
use crate::secrets_store;
use crate::state::AppState;

#[derive(Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct TrialSettings {
    pub enabled: bool,
    pub minutes: i16,
    pub up_kbps: i32,
    pub down_kbps: i32,
    pub daily_cap: i32,
}

impl TrialSettings {
    fn off() -> Self {
        Self {
            enabled: false,
            minutes: 10,
            up_kbps: 512,
            down_kbps: 512,
            daily_cap: 200,
        }
    }
    fn validate(&self) -> ApiResult<()> {
        if !(2..=30).contains(&self.minutes) {
            return Err(ApiError::BadRequest("a trial lasts 2 to 30 minutes".into()));
        }
        if !(64..=10_000).contains(&self.up_kbps) || !(64..=10_000).contains(&self.down_kbps) {
            return Err(ApiError::BadRequest(
                "trial speeds are 64 to 10000 kbps".into(),
            ));
        }
        if !(0..=5000).contains(&self.daily_cap) {
            return Err(ApiError::BadRequest("new trials per day: 0 to 5000".into()));
        }
        Ok(())
    }
}

const FIELDS: &str = "enabled, minutes, up_kbps, down_kbps, daily_cap";

pub async fn get(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<TrialSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let row = sqlx::query_as::<_, TrialSettings>(&format!(
        "SELECT {FIELDS} FROM isp.hotspot_trial_settings WHERE tenant_id = $1"
    ))
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(row.unwrap_or_else(TrialSettings::off)))
}

pub async fn put(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<TrialSettings>,
) -> ApiResult<Json<TrialSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    request.validate()?;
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
        // The device pseudonym needs the ISP's key; make sure it exists before any guest asks.
        key_for_issue(&mut tx, &state, tenant.tenant_id).await?;
    }
    let saved = sqlx::query_as::<_, TrialSettings>(&format!(
        "INSERT INTO isp.hotspot_trial_settings (tenant_id, {FIELDS}, updated_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (tenant_id) DO UPDATE SET enabled = EXCLUDED.enabled, minutes = EXCLUDED.minutes, \
             up_kbps = EXCLUDED.up_kbps, down_kbps = EXCLUDED.down_kbps, daily_cap = EXCLUDED.daily_cap, \
             updated_by = EXCLUDED.updated_by, updated_at = now() \
         RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(request.enabled)
    .bind(request.minutes)
    .bind(request.up_kbps)
    .bind(request.down_kbps)
    .bind(request.daily_cap)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("hotspot.trial.settings", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "enabled": saved.enabled, "minutes": saved.minutes, "daily_cap": saved.daily_cap })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(saved))
}

/// The authorize answer for a trial login. Every refusal looks like any other refusal.
pub(crate) async fn grant(
    state: &AppState,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    tenant_id: Uuid,
    mac: &str,
) -> ApiResult<Response> {
    let Some(key) = secrets_store::get(&mut tx, &state.config.keyring, tenant_id, KEY_NAME).await?
    else {
        record_failure(&mut tx, &state.config.keyring, tenant_id, mac).await?;
        tx.commit().await?;
        return Ok(refuse());
    };
    let device = device_key(&key, tenant_id, mac)?;
    // Two first logins at once must not both start a trial.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 7314))")
        .bind(format!(
            "{tenant_id}:{}",
            device
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ))
        .execute(&mut *tx)
        .await?;
    let settings = sqlx::query_as::<_, TrialSettings>(&format!(
        "SELECT {FIELDS} FROM isp.hotspot_trial_settings WHERE tenant_id = $1"
    ))
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_else(TrialSettings::off);
    let own_end: Option<OffsetDateTime> = sqlx::query_scalar(
        "SELECT end_at FROM isp.hotspot_trials WHERE tenant_id = $1 AND device_key = $2",
    )
    .bind(tenant_id)
    .bind(&device)
    .fetch_optional(&mut *tx)
    .await?;
    let started: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.hotspot_trials WHERE tenant_id = $1 AND started_at > now() - interval '24 hours'",
    )
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    let now = OffsetDateTime::now_utc();
    let verdict = radius::decide_trial(
        now,
        settings.enabled,
        i64::from(settings.minutes),
        own_end,
        started,
        i64::from(settings.daily_cap),
    );
    let timeout = match verdict {
        TrialVerdict::Reject(_) => {
            record_failure(&mut tx, &state.config.keyring, tenant_id, mac).await?;
            tx.commit().await?;
            return Ok(refuse());
        }
        TrialVerdict::Resume { timeout_seconds } => timeout_seconds,
        TrialVerdict::Start {
            end_at,
            timeout_seconds,
        } => {
            sqlx::query(
                "INSERT INTO isp.hotspot_trials (tenant_id, device_key, started_at, end_at) VALUES ($1, $2, $3, $4)",
            )
            .bind(tenant_id)
            .bind(&device)
            .bind(now)
            .bind(end_at)
            .execute(&mut *tx)
            .await?;
            audit::record(
                &mut tx,
                &AuditEvent::new("hotspot.trial.started", Outcome::Success).tenant(tenant_id),
            )
            .await?;
            timeout_seconds
        }
    };
    tx.commit().await?;
    let reply = json!({
        "reply:Session-Timeout": { "value": [timeout], "op": ":=" },
        "reply:Mikrotik-Rate-Limit": {
            "value": [format!("{}k/{}k", settings.up_kbps, settings.down_kbps)], "op": ":="
        },
    });
    Ok((StatusCode::OK, Json(reply)).into_response())
}
