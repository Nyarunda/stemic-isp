//! The authorization question FreeRADIUS asks for a hotspot login.
//!
//! Off unless `RADIUS_AUTH_TOKEN` is set, and then only for the caller that
//! holds it (FreeRADIUS on this server). It never talks to a router, never
//! changes a router, and answers every refusal the same way so a guesser
//! learns nothing. See docs/radius-integration.md.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{Hmac, Mac};
use isp_secrets::Keyring;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::radius::{self, Grant, Verdict};
use crate::routes::vouchers::{hash_code, normalise_code, KEY_NAME};
use crate::secrets_store;
use crate::state::AppState;

/// Wrong tries allowed per device per ten minutes before it is simply refused.
const FAILS_PER_DEVICE: i64 = 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    username: String,
    password: String,
    calling_station_id: String,
    nas_identifier: String,
    /// The address the packet came from, added by FreeRADIUS.
    #[serde(default)]
    nas_ip: String,
}

pub(crate) fn refuse() -> Response {
    // The same answer for every refusal; FreeRADIUS turns 401 into Access-Reject.
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "refused" })),
    )
        .into_response()
}

pub(crate) fn token_ok(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(expected) = state.config.radius_token_sha256 else {
        return false;
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    let digest = Sha256::digest(given.as_bytes());
    bool::from(digest.as_slice().ct_eq(&expected))
}

pub(crate) fn device_key(key: &[u8], tenant_id: Uuid, mac: &str) -> ApiResult<Vec<u8>> {
    let mut mac_ctx = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .map_err(|_| ApiError::Internal("voucher key".into()))?;
    mac_ctx.update(b"hotspot-device");
    mac_ctx.update(tenant_id.as_bytes());
    mac_ctx.update(mac.as_bytes());
    Ok(mac_ctx.finalize().into_bytes().to_vec())
}

pub async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(ask): Json<Ask>,
) -> ApiResult<Response> {
    // Not configured: the endpoint does not exist.
    if state.config.radius_token_sha256.is_none() {
        return Err(ApiError::NotFound);
    }
    if !token_ok(&state, &headers) {
        return Ok(refuse());
    }
    let (Some((tenant_id, router_id)), Some(mac)) = (
        radius::nas_from_identifier(&ask.nas_identifier),
        radius::normalise_mac(&ask.calling_station_id),
    ) else {
        return Ok(refuse());
    };
    let scope = Scope {
        tenant_id: Some(tenant_id),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    let active: Option<String> = sqlx::query_scalar("SELECT status FROM isp.tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(&mut *tx)
        .await?;
    if active.as_deref() != Some("active")
        || !router_is_ours(&mut tx, tenant_id, router_id).await?
        || !source_allowed(
            &mut tx,
            state.config.radius_source_check,
            tenant_id,
            router_id,
            &ask.nas_ip,
        )
        .await?
    {
        tx.commit().await?;
        return Ok(refuse());
    }
    let reference = attempt_ref(&mut tx, &state.config.keyring, tenant_id, &mac).await?;
    let fails: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.voucher_attempts WHERE tenant_id = $1 AND ip = $2 \
           AND NOT ok AND created_at > now() - interval '10 minutes'",
    )
    .bind(tenant_id)
    .bind(reference)
    .fetch_one(&mut *tx)
    .await?;
    if fails >= FAILS_PER_DEVICE {
        tx.commit().await?;
        return Ok(refuse());
    }
    // A device the ISP has blocked gets nothing, and the answer is the same as any other refusal.
    if let Some(key) =
        secrets_store::get(&mut tx, &state.config.keyring, tenant_id, KEY_NAME).await?
    {
        let device = device_key(&key, tenant_id, &mac)?;
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM isp.blocked_devices WHERE tenant_id = $1 AND device = $2)",
        )
        .bind(tenant_id)
        .bind(&device)
        .fetch_one(&mut *tx)
        .await?;
        if blocked {
            tx.commit().await?;
            return Ok(refuse());
        }
    }
    // A device-address login: a remembered device reconnecting to a pass that still has time.
    if radius::mac_login(&ask.username, &mac) {
        return crate::routes::hotspot_remember::login(&state, tx, tenant_id, &mac).await;
    }
    // The hotspot login page's free-trial button sends the user name and password `trial`.
    if ask.username.eq_ignore_ascii_case(radius::TRIAL_LOGIN)
        && ask.password.eq_ignore_ascii_case(radius::TRIAL_LOGIN)
    {
        return crate::routes::hotspot_trial::grant(&state, tx, tenant_id, &mac).await;
    }
    // A seven-digit user name is a monthly customer's account number.
    if ask.username.len() == 7 && ask.username.bytes().all(|b| b.is_ascii_digit()) {
        return crate::routes::radius_service::pppoe(
            &state,
            tx,
            tenant_id,
            &mac,
            &ask.username,
            &ask.password,
        )
        .await;
    }
    let code =
        normalise_code(&ask.username).filter(|c| Some(c) == normalise_code(&ask.password).as_ref());
    let key = secrets_store::get(&mut tx, &state.config.keyring, tenant_id, KEY_NAME).await?;
    let found = match (code, key) {
        (Some(code), Some(key)) => {
            let hash = hash_code(&key, tenant_id, &code)?;
            let device = device_key(&key, tenant_id, &mac)?;
            // A voucher code, or the code a portal buyer was shown after paying.
            sqlx::query_as::<_, (Uuid, i32, OffsetDateTime, bool)>(
                "SELECT p.id, p.duration_minutes, p.created_at, false \
                   FROM isp.vouchers v \
                   JOIN isp.hotspot_passes p ON p.tenant_id = v.tenant_id AND p.voucher_id = v.id \
                  WHERE v.tenant_id = $1 AND v.code_hash = $2 AND v.state = 'redeemed' \
                 UNION ALL \
                 SELECT p.id, p.duration_minutes, p.created_at, true \
                   FROM isp.hotspot_access_codes c \
                   JOIN isp.hotspot_passes p ON p.tenant_id = c.tenant_id AND p.id = c.pass_id \
                  WHERE c.tenant_id = $1 AND c.code_hash = $2",
            )
            .bind(tenant_id)
            .bind(hash)
            .fetch_optional(&mut *tx)
            .await?
            .map(|row| (row, device))
        }
        _ => None,
    };
    let Some(((pass_id, minutes, created_at, from_order), device)) = found else {
        record_failure(&mut tx, &state.config.keyring, tenant_id, &mac).await?;
        tx.commit().await?;
        return Ok(refuse());
    };
    if !plan_on_router(
        &mut tx,
        state.config.plan_router_check,
        tenant_id,
        pass_id,
        router_id,
    )
    .await?
    {
        tx.commit().await?;
        return Ok(refuse());
    }
    // Two first logins at once must not both start the clock.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 7312))")
        .bind(pass_id.to_string())
        .execute(&mut *tx)
        .await?;
    let stored: Vec<(Vec<u8>, OffsetDateTime)> = sqlx::query_as(
        "SELECT device_key, end_at FROM isp.hotspot_access_grants WHERE tenant_id = $1 AND pass_id = $2",
    )
    .bind(tenant_id)
    .bind(pass_id)
    .fetch_all(&mut *tx)
    .await?;
    let grants: Vec<Grant> = stored
        .into_iter()
        .map(|(device_key, end_at)| Grant { device_key, end_at })
        .collect();
    let max_devices: i16 = sqlx::query_scalar(
        "SELECT coalesce( \
            (SELECT o.devices FROM isp.hotspot_passes p \
               JOIN isp.hotspot_orders o ON o.tenant_id = p.tenant_id AND o.id = p.order_id \
              WHERE p.tenant_id = $1 AND p.id = $2), \
            (SELECT devices_per_pass FROM isp.portal_settings WHERE tenant_id = $1), \
            1::smallint)",
    )
    .bind(tenant_id)
    .bind(pass_id)
    .fetch_one(&mut *tx)
    .await?;
    let now = OffsetDateTime::now_utc();
    let clock = if from_order {
        radius::Clock::Payment
    } else {
        radius::Clock::FirstUse
    };
    let verdict = radius::decide_devices(
        now,
        created_at,
        i64::from(minutes),
        clock,
        &grants,
        &device,
        usize::try_from(max_devices).unwrap_or(1),
    );
    let timeout = match verdict {
        Verdict::Reject(_) => {
            record_failure(&mut tx, &state.config.keyring, tenant_id, &mac).await?;
            tx.commit().await?;
            return Ok(refuse());
        }
        Verdict::Resume { timeout_seconds } => timeout_seconds,
        Verdict::AddDevice {
            end_at,
            timeout_seconds,
        } => {
            sqlx::query(
                "INSERT INTO isp.hotspot_access_grants (tenant_id, pass_id, device_key, started_at, end_at) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(tenant_id)
            .bind(pass_id)
            .bind(&device)
            .bind(now)
            .bind(end_at)
            .execute(&mut *tx)
            .await?;
            audit::record(
                &mut tx,
                &AuditEvent::new("hotspot.access.device_added", Outcome::Success)
                    .tenant(tenant_id)
                    .target("hotspot_pass", pass_id),
            )
            .await?;
            timeout_seconds
        }
        Verdict::Start {
            end_at,
            timeout_seconds,
        } => {
            sqlx::query(
                "INSERT INTO isp.hotspot_access_grants (tenant_id, pass_id, device_key, started_at, end_at) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(tenant_id)
            .bind(pass_id)
            .bind(&device)
            .bind(now)
            .bind(end_at)
            .execute(&mut *tx)
            .await?;
            audit::record(
                &mut tx,
                &AuditEvent::new("hotspot.access.started", Outcome::Success)
                    .tenant(tenant_id)
                    .target("hotspot_pass", pass_id),
            )
            .await?;
            timeout_seconds
        }
    };
    crate::routes::hotspot_remember::remember_after_login(&mut tx, tenant_id, &device, pass_id)
        .await?;
    let speeds = pass_speeds(&mut tx, tenant_id, pass_id).await?;
    tx.commit().await?;
    let mut reply = json!({ "reply:Session-Timeout": { "value": [timeout], "op": ":=" } });
    if let Some((up, down)) = speeds {
        reply["reply:Mikrotik-Rate-Limit"] =
            json!({ "value": [format!("{up}k/{down}k")], "op": ":=" });
    }
    Ok((StatusCode::OK, Json(reply)).into_response())
}

/// The plan's speeds for a pass, as the router wants them: (upload, download) in kbps.
pub(crate) async fn pass_speeds(
    tx: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    pass_id: Uuid,
) -> ApiResult<Option<(i32, i32)>> {
    Ok(sqlx::query_as(
        "SELECT sp.up_kbps, sp.down_kbps FROM isp.hotspot_passes p \
           LEFT JOIN isp.hotspot_orders o ON o.tenant_id = p.tenant_id AND o.id = p.order_id \
           LEFT JOIN isp.vouchers v ON v.tenant_id = p.tenant_id AND v.id = p.voucher_id \
           LEFT JOIN isp.voucher_batches b ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
           JOIN isp.service_plans sp ON sp.tenant_id = p.tenant_id AND sp.id = coalesce(o.plan_id, b.plan_id) \
          WHERE p.tenant_id = $1 AND p.id = $2",
    )
    .bind(tenant_id)
    .bind(pass_id)
    .fetch_optional(&mut *tx)
    .await?)
}

/// What failed attempts are counted under for one device: a keyed one-way code, never the
/// address. Without a voucher key there is nothing to key it with, so the attempt is recorded
/// without a device reference (and is not counted against one).
pub(crate) async fn attempt_ref(
    tx: &mut sqlx::PgConnection,
    keyring: &Keyring,
    tenant_id: Uuid,
    mac: &str,
) -> ApiResult<Option<String>> {
    let Some(key) = secrets_store::get(&mut *tx, keyring, tenant_id, KEY_NAME).await? else {
        return Ok(None);
    };
    let mut mac_ctx = <Hmac<Sha256> as Mac>::new_from_slice(&key)
        .map_err(|_| ApiError::Internal("voucher key".into()))?;
    mac_ctx.update(b"hotspot-attempt");
    mac_ctx.update(tenant_id.as_bytes());
    mac_ctx.update(mac.as_bytes());
    let code: String = mac_ctx
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Some(format!("radius:{code}")))
}

pub(crate) async fn record_failure(
    tx: &mut sqlx::PgConnection,
    keyring: &Keyring,
    tenant_id: Uuid,
    mac: &str,
) -> ApiResult<()> {
    let reference = attempt_ref(&mut *tx, keyring, tenant_id, mac).await?;
    sqlx::query("INSERT INTO isp.voucher_attempts (tenant_id, ip, ok) VALUES ($1, $2, false)")
        .bind(tenant_id)
        .bind(reference)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// How strictly a RADIUS request's source address must match its router's tunnel address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceCheck {
    /// Not checked.
    Off,
    /// A mismatch is logged (ISP and router ids only) and the request goes on.
    Warn,
    /// A mismatch is refused.
    Enforce,
}

impl SourceCheck {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "warn" => Some(Self::Warn),
            "enforce" => Some(Self::Enforce),
            _ => None,
        }
    }
}

/// The packet must come from the router's current WireGuard tunnel address. The address is
/// only compared, never stored or logged.
pub(crate) async fn source_allowed(
    tx: &mut sqlx::PgConnection,
    mode: SourceCheck,
    tenant_id: Uuid,
    router_id: Uuid,
    nas_ip: &str,
) -> ApiResult<bool> {
    if mode == SourceCheck::Off {
        return Ok(true);
    }
    let matches = match nas_ip.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => {
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM isp.wireguard_peers WHERE tenant_id = $1 \
               AND router_id = $2 AND revoked_at IS NULL AND tunnel_ip = $3::inet)",
            )
            .bind(tenant_id)
            .bind(router_id)
            .bind(ip.to_string())
            .fetch_one(&mut *tx)
            .await?
        }
        Err(_) => false,
    };
    if !matches && mode == SourceCheck::Warn {
        tracing::warn!(%tenant_id, %router_id, "radius request not from the router's tunnel address");
        return Ok(true);
    }
    Ok(matches)
}

/// Is the pass's plan assigned to this router? A plan with no assignment is assigned nowhere.
pub(crate) async fn plan_on_router(
    tx: &mut sqlx::PgConnection,
    mode: SourceCheck,
    tenant_id: Uuid,
    pass_id: Uuid,
    router_id: Uuid,
) -> ApiResult<bool> {
    if mode == SourceCheck::Off {
        return Ok(true);
    }
    let assigned: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.hotspot_passes p \
           LEFT JOIN isp.hotspot_orders o ON o.tenant_id = p.tenant_id AND o.id = p.order_id \
           LEFT JOIN isp.vouchers v ON v.tenant_id = p.tenant_id AND v.id = p.voucher_id \
           LEFT JOIN isp.voucher_batches b ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
           JOIN isp.plan_routers pr ON pr.tenant_id = p.tenant_id \
            AND pr.plan_id = coalesce(o.plan_id, b.plan_id) AND pr.router_id = $3 \
          WHERE p.tenant_id = $1 AND p.id = $2)",
    )
    .bind(tenant_id)
    .bind(pass_id)
    .bind(router_id)
    .fetch_one(&mut *tx)
    .await?;
    if !assigned && mode == SourceCheck::Warn {
        tracing::warn!(%tenant_id, %router_id, "pass used on a router its plan is not assigned to");
        return Ok(true);
    }
    Ok(assigned)
}

/// The request must come from a router this ISP has added and not retired.
pub(crate) async fn router_is_ours(
    tx: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    router_id: Uuid,
) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.routers WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL)",
    )
    .bind(tenant_id)
    .bind(router_id)
    .fetch_one(&mut *tx)
    .await?)
}
