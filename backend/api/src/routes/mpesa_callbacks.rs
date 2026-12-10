//! Payment confirmation callbacks (Phase 6C, slice 2, part B1).
//!
//! The public route is reached by Safaricom's servers, not by a browser, so it
//! carries no session and no Origin header. It is protected instead by:
//!   * an unguessable per-environment token in the address, which the owner
//!     creates here and registers with Safaricom (stored sealed, shown once);
//!   * for production, an allow-list of source addresses that the owner types
//!     in from Safaricom's own written confirmation. Nothing is built in, and
//!     production is refused while the list is empty.
//!
//! A stored confirmation is only a claim: it credits nothing until verified.
//! Tokens and payloads are never logged or audited.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::client_ip::TrustedProxies;
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::mpesa_c2b::{self as c2b, contract};
use crate::mpesa_receipts::{self as receipts, Ingested};
use crate::secrets_store;
use crate::state::AppState;

const ENVIRONMENTS: [&str; 2] = ["sandbox", "production"];
const MAX_ALLOWED_IPS: usize = 32;

fn worker(tenant_id: Uuid) -> Scope {
    Scope {
        tenant_id: Some(tenant_id),
        system_worker: true,
        ..Scope::default()
    }
}

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

// ---------------------------------------------------------------- owner side

#[derive(Serialize)]
pub struct CallbackStatus {
    pub sandbox_token_set: bool,
    pub production_token_set: bool,
    /// Addresses production confirmations are accepted from. Empty means none.
    pub allowed_ips: Vec<String>,
}

async fn load_allowed(
    conn: &mut sqlx::PgConnection,
    state: &AppState,
    tenant_id: Uuid,
) -> ApiResult<Vec<String>> {
    let raw = secrets_store::get(
        conn,
        &state.config.keyring,
        tenant_id,
        c2b::ALLOWED_IPS_SECRET,
    )
    .await?;
    Ok(raw
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| {
            text.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default())
}

pub async fn get_status(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<CallbackStatus>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let names = secrets_store::list(&mut tx, tenant.tenant_id).await?;
    let has = |env: &str| {
        names
            .iter()
            .any(|s| s.name == c2b::callback_secret_name(env))
    };
    let allowed_ips = load_allowed(&mut tx, &state, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(CallbackStatus {
        sandbox_token_set: has("sandbox"),
        production_token_set: has("production"),
        allowed_ips,
    }))
}

#[derive(Serialize)]
pub struct NewCallback {
    /// The path to register with Safaricom, after the public https address of
    /// this system. Shown once: it is not kept in readable form anywhere else.
    pub confirmation_path: String,
}

/// Creates (or replaces) the callback token for one environment.
pub async fn rotate_token(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(environment): Path<String>,
) -> ApiResult<Json<NewCallback>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    if !ENVIRONMENTS.contains(&environment.as_str()) {
        return Err(ApiError::NotFound);
    }
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        &c2b::callback_secret_name(&environment),
        token.as_bytes(),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.callback.token_rotated", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(NewCallback {
        confirmation_path: format!(
            "/api/public/pay-callbacks/{}/{token}/confirmation",
            tenant.tenant_id
        ),
    }))
}

#[derive(Deserialize)]
pub struct PutAllowedIps {
    pub ips: Vec<String>,
}

/// An address or range typed by the owner. Whole-internet and very wide ranges
/// are refused: the list exists to be narrow.
fn acceptable_entry(entry: &str) -> bool {
    if entry.is_empty() || entry.len() > 64 || entry.contains(char::is_whitespace) {
        return false;
    }
    if TrustedProxies::parse(entry).is_err() {
        return false;
    }
    match entry.split_once('/') {
        None => true,
        Some((address, prefix)) => {
            let Ok(prefix) = prefix.parse::<u8>() else {
                return false;
            };
            if address.contains(':') {
                prefix >= 48
            } else {
                prefix >= 16
            }
        }
    }
}

pub async fn put_allowed_ips(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<PutAllowedIps>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    let entries: Vec<String> = request.ips.iter().map(|s| s.trim().to_string()).collect();
    if entries.is_empty() || entries.len() > MAX_ALLOWED_IPS {
        return Err(bad("give between 1 and 32 addresses"));
    }
    if !entries.iter().all(|e| acceptable_entry(e)) {
        return Err(bad(
            "each entry must be an address or a range of at least /16 (IPv4) or /48 (IPv6)",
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
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        c2b::ALLOWED_IPS_SECRET,
        entries.join(",").as_bytes(),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.callback.allowed_ips_put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "count": entries.len() })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------- Safaricom side

/// Which environment a presented token belongs to, comparing against both in
/// constant time so the answer does not depend on where they first differ.
fn environment_for(
    presented: &str,
    sandbox: Option<&[u8]>,
    production: Option<&[u8]>,
) -> Option<&'static str> {
    let matches = |stored: Option<&[u8]>| {
        stored.is_some_and(|stored| bool::from(stored.ct_eq(presented.as_bytes())))
    };
    let is_sandbox = matches(sandbox);
    let is_production = matches(production);
    match (is_sandbox, is_production) {
        (false, true) => Some("production"),
        (true, false) => Some("sandbox"),
        _ => None,
    }
}

async fn reject(
    state: &AppState,
    tenant_id: Uuid,
    meta: &ClientMeta,
    environment: &str,
    reason: &str,
) {
    // Best effort: a failure to write the note must not change the answer.
    let Ok(mut tx) = db::begin_scoped(&state.pool, &worker(tenant_id)).await else {
        return;
    };
    let _ = audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.callback.rejected", Outcome::Denied)
            .tenant(tenant_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment, "reason": reason })),
    )
    .await;
    let _ = tx.commit().await;
}

pub async fn confirmation(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((tenant_id, token)): Path<(Uuid, String)>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    // Anything that fails below counts against the sender's address.
    let fail = |error: ApiError| -> ApiError {
        match state.callback_limit.check(meta.ip.as_deref()) {
            Ok(()) => error,
            Err(limited) => limited,
        }
    };
    if !c2b::token_shaped(&token) || body.len() > c2b::MAX_BODY_BYTES {
        return Err(fail(ApiError::NotFound));
    }

    let mut tx = db::begin_scoped(&state.pool, &worker(tenant_id)).await?;
    let keyring = &state.config.keyring;
    let sandbox = secrets_store::get(
        &mut tx,
        keyring,
        tenant_id,
        &c2b::callback_secret_name("sandbox"),
    )
    .await?;
    let production = secrets_store::get(
        &mut tx,
        keyring,
        tenant_id,
        &c2b::callback_secret_name("production"),
    )
    .await?;
    let Some(environment) = environment_for(&token, sandbox.as_deref(), production.as_deref())
    else {
        tx.rollback().await?;
        // Unknown ISP, unset token and wrong token all look the same.
        return Err(fail(ApiError::NotFound));
    };

    if environment == "production" {
        let allowed = load_allowed(&mut tx, &state, tenant_id).await?;
        tx.rollback().await?;
        let permitted = !allowed.is_empty()
            && TrustedProxies::parse(&allowed.join(","))
                .ok()
                .zip(
                    meta.ip
                        .as_deref()
                        .and_then(|ip| ip.parse::<std::net::IpAddr>().ok()),
                )
                .is_some_and(|(set, ip)| set.is_trusted(ip));
        if !permitted {
            let reason = if allowed.is_empty() {
                "no_allowed_addresses"
            } else {
                "address_not_allowed"
            };
            reject(&state, tenant_id, &meta, environment, reason).await;
            return Err(fail(ApiError::Forbidden));
        }
        tx = db::begin_scoped(&state.pool, &worker(tenant_id)).await?;
    }

    let parsed = match contract::parse_confirmation(&body) {
        Ok(parsed) => parsed,
        Err(error) => {
            tx.rollback().await?;
            reject(&state, tenant_id, &meta, environment, &error.code()).await;
            return Err(fail(bad("unreadable confirmation")));
        }
    };
    let receipt = parsed.into_receipt(environment);
    let outcome = match receipts::ingest(&mut tx, tenant_id, &receipt).await {
        Ok(outcome) => outcome,
        Err(ApiError::BadRequest(_)) => {
            tx.rollback().await?;
            reject(&state, tenant_id, &meta, environment, "refused_by_rules").await;
            return Err(fail(bad("unreadable confirmation")));
        }
        Err(other) => return Err(other),
    };
    let (kind, receipt_id) = match &outcome {
        Ingested::Stored(id) => ("stored", *id),
        Ingested::Duplicate(id) => ("duplicate", *id),
        Ingested::Conflict { receipt_id, .. } => ("conflict", *receipt_id),
    };
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.callback.received", Outcome::Success)
            .tenant(tenant_id)
            .target("mpesa_receipt", receipt_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment, "result": kind })),
    )
    .await?;
    tx.commit().await?;
    // A duplicate or a conflict is still answered as received: the first copy
    // stands, and a refusal would only make the sender repeat itself.
    Ok(Json(contract::acknowledgement()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_selects_exactly_one_environment() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        assert_eq!(
            environment_for(&a, Some(a.as_bytes()), Some(b.as_bytes())),
            Some("sandbox")
        );
        assert_eq!(
            environment_for(&b, Some(a.as_bytes()), Some(b.as_bytes())),
            Some("production")
        );
        assert_eq!(environment_for(&a, None, None), None);
        assert_eq!(
            environment_for("c", Some(a.as_bytes()), Some(b.as_bytes())),
            None
        );
        // The same token stored for both environments selects neither.
        assert_eq!(
            environment_for(&a, Some(a.as_bytes()), Some(a.as_bytes())),
            None
        );
    }

    #[test]
    fn allow_list_entries_must_be_narrow() {
        for ok in [
            "196.201.214.200",
            "196.201.214.0/24",
            "10.1.0.0/16",
            "2001:db8:1::/48",
        ] {
            assert!(acceptable_entry(ok), "{ok}");
        }
        for no in [
            "",
            "0.0.0.0/0",
            "10.0.0.0/8",
            "::/0",
            "2001:db8::/32",
            "abc",
            "1.2.3.4 ",
            "1.2.3.4/33",
            "1.2.3.0/x",
        ] {
            assert!(!acceptable_entry(no), "{no}");
        }
    }
}
