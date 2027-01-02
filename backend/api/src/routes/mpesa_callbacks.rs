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
use crate::mpesa_status::{self as status, RegisterRequest, TransportError};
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

/// Asks Safaricom to send confirmations for the ISP's paybill to this system.
/// A one-off owner action, never repeated automatically.
pub async fn register_urls(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(environment): Path<String>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    if !ENVIRONMENTS.contains(&environment.as_str()) {
        return Err(ApiError::NotFound);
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
    let shortcode: Option<String> =
        sqlx::query_scalar(
            "SELECT COALESCE(paybill_shortcode, till_number) FROM isp.mpesa_settings WHERE tenant_id = $1",
        )
            .bind(tenant.tenant_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
    let token = secrets_store::get(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        &c2b::callback_secret_name(&environment),
    )
    .await?
    .and_then(|bytes| String::from_utf8(bytes).ok())
    .filter(|t| c2b::token_shaped(t));
    // Nothing is held open while Safaricom is called.
    tx.rollback().await?;
    let Some(shortcode) = shortcode else {
        return Err(ApiError::Conflict(
            "save your paybill or till number first".into(),
        ));
    };
    let Some(token) = token else {
        return Err(ApiError::Conflict(
            "create the callback address for this environment first".into(),
        ));
    };
    let request = RegisterRequest {
        tenant_id: tenant.tenant_id,
        environment: environment.clone(),
        shortcode,
        confirmation_path: format!(
            "/api/public/pay-callbacks/{}/{token}/confirmation",
            tenant.tenant_id
        ),
    };
    let outcome = state.daraja.register_urls(&request).await;
    // Only a fixed code is kept, never an address, a token or a reply body.
    let (audit_outcome, code) = match &outcome {
        Ok(()) => (Outcome::Success, "ok".to_string()),
        Err(TransportError::NotWired) => (Outcome::Failure, "not_set_up".to_string()),
        Err(TransportError::Failed(code)) => (Outcome::Failure, code.clone()),
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.callback.registered", audit_outcome)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment, "result": code })),
    )
    .await?;
    tx.commit().await?;
    match outcome {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(TransportError::NotWired) => Err(ApiError::Conflict(
            "this server is not set up to call Safaricom".into(),
        )),
        Err(TransportError::Failed(code)) => Err(ApiError::Conflict(format!(
            "Safaricom did not accept the request ({code})"
        ))),
    }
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

/// Counts a refused attempt against the sender's address.
fn counted(state: &AppState, meta: &ClientMeta, error: ApiError) -> ApiError {
    match state.callback_limit.check(meta.ip.as_deref()) {
        Ok(()) => error,
        Err(limited) => limited,
    }
}

/// Decides whether a request from Safaricom's side may be acted on, and for
/// which environment: the address must carry a valid token, and for production
/// it must also come from the owner's allow-list. Used by every public callback.
async fn admit(
    state: &AppState,
    meta: &ClientMeta,
    tenant_id: Uuid,
    token: &str,
    body_len: usize,
) -> ApiResult<&'static str> {
    if !c2b::token_shaped(token) || body_len > c2b::MAX_BODY_BYTES {
        return Err(counted(state, meta, ApiError::NotFound));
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
    let Some(environment) = environment_for(token, sandbox.as_deref(), production.as_deref())
    else {
        tx.rollback().await?;
        // Unknown ISP, unset token and wrong token all look the same.
        return Err(counted(state, meta, ApiError::NotFound));
    };
    if environment == "production" {
        let allowed = load_allowed(&mut tx, state, tenant_id).await?;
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
            reject(state, tenant_id, meta, environment, reason).await;
            return Err(counted(state, meta, ApiError::Forbidden));
        }
    } else {
        tx.rollback().await?;
    }
    Ok(environment)
}

/// Safaricom asks for a validation address when URLs are registered. This one
/// checks the same secret and source rules as the confirmation address, stores
/// nothing, and always answers "accepted".
pub async fn validation(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((tenant_id, token)): Path<(Uuid, String)>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    admit(&state, &meta, tenant_id, &token, body.len()).await?;
    Ok(Json(contract::acknowledgement()))
}

pub async fn confirmation(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((tenant_id, token)): Path<(Uuid, String)>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let environment = admit(&state, &meta, tenant_id, &token, body.len()).await?;
    let fail = |error: ApiError| counted(&state, &meta, error);
    let mut tx = db::begin_scoped(&state.pool, &worker(tenant_id)).await?;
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

/// UNVERIFIED STK callback contract. A success is only a receipt claim.
pub async fn stk_result(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((tenant_id, token, request_id)): Path<(Uuid, String, Uuid)>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let environment = admit(&state, &meta, tenant_id, &token, body.len()).await?;
    if environment != "sandbox" {
        return Err(ApiError::Forbidden);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| bad("unreadable STK result"))?;
    let result = &value["Body"]["stkCallback"];
    let checkout = result["CheckoutRequestID"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .ok_or_else(|| bad("unreadable STK result"))?;
    let code = result["ResultCode"]
        .as_i64()
        .ok_or_else(|| bad("unreadable STK result"))?;
    let mut tx = db::begin_scoped(&state.pool, &worker(tenant_id)).await?;
    let known: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, shortcode, account_reference FROM isp.mpesa_stk_requests
         WHERE tenant_id=$1 AND id=$2 AND state IN ('created','sent','expired','answered')
         AND (checkout_request_id=$3 OR checkout_request_id IS NULL) FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(request_id)
    .bind(checkout)
    .fetch_optional(&mut *tx)
    .await?;
    if code != 0 {
        if let Some((id, _, _)) = known {
            sqlx::query(
                "UPDATE isp.mpesa_stk_requests SET state='failed',updated_at=now()
                         WHERE tenant_id=$1 AND id=$2 AND state IN ('created','sent')",
            )
            .bind(tenant_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            // Only the numeric result code is kept, so a failed prompt can be explained.
            audit::record(
                &mut tx,
                &AuditEvent::new("mpesa.stk.failed", Outcome::Failure)
                    .tenant(tenant_id)
                    .target("mpesa_stk_request", id)
                    .ip(meta.ip.as_deref())
                    .details(json!({ "environment": environment, "result_code": code })),
            )
            .await?;
        }
        tx.commit().await?;
        return Ok(Json(contract::acknowledgement()));
    }
    let items = result["CallbackMetadata"]["Item"]
        .as_array()
        .ok_or_else(|| bad("unreadable STK result"))?;
    let field = |name: &str| -> Option<String> {
        let mut matching = items.iter().filter(|v| v["Name"].as_str() == Some(name));
        let first = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        match &first["Value"] {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };
    // Missing receipt facts never pay an order. The original C2B callback
    // can still deliver a complete receipt independently.
    let (Some(trans_id), Some(amount), Some(raw_time)) = (
        field("MpesaReceiptNumber"),
        field("Amount"),
        field("TransactionDate"),
    ) else {
        tx.commit().await?;
        return Ok(Json(contract::acknowledgement()));
    };
    let shortcode = match &known {
        Some((_, shortcode, _)) => shortcode.clone(),
        None => sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(paybill_shortcode, till_number) FROM isp.mpesa_settings WHERE tenant_id=$1
             AND environment='sandbox' AND (paybill_shortcode IS NOT NULL OR till_number IS NOT NULL)",
        )
        .bind(tenant_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| bad("receiving shortcode unavailable"))?,
    };
    // STK metadata does not independently establish shortcode. Store the
    // expected shortcode as a claim only; independent verification is required.
    let synthetic = json!({
        "TransID": trans_id, "TransAmount": amount, "TransTime": raw_time,
        "BusinessShortCode": shortcode,
        "BillRefNumber": known.as_ref().map(|(_, _, reference)| reference)
    });
    let bytes = serde_json::to_vec(&synthetic).map_err(|_| bad("unreadable STK result"))?;
    let receipt = contract::parse_confirmation(&bytes)
        .map_err(|_| bad("unreadable STK result"))?
        .into_receipt(environment);
    let outcome = receipts::ingest(&mut tx, tenant_id, &receipt).await?;
    if let (Some((id, _, _)), Ingested::Stored(receipt_id) | Ingested::Duplicate(receipt_id)) =
        (known, outcome)
    {
        sqlx::query(
            "UPDATE isp.mpesa_stk_requests SET state='answered',checkout_request_id=$3,
             receipt_id=$4,updated_at=now()
             WHERE tenant_id=$1 AND id=$2 AND amount_minor=$5 AND shortcode=$6
               AND receipt_id IS NULL AND NOT EXISTS (
                   SELECT 1 FROM isp.mpesa_stk_requests WHERE tenant_id=$1 AND receipt_id=$4)",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(checkout)
        .bind(receipt_id)
        .bind(receipt.amount_minor)
        .bind(&receipt.shortcode)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(contract::acknowledgement()))
}

/// Safaricom's answer to a Transaction Status question. The address carries the
/// id of the question, so the answer is tied to one receipt by us, not by
/// anything Safaricom echoes. It can verify a receipt only if it establishes all
/// five facts (see `mpesa_receipts::apply_status_result`).
pub async fn status_result(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((tenant_id, token, request_id)): Path<(Uuid, String, Uuid)>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let environment = admit(&state, &meta, tenant_id, &token, body.len()).await?;
    let fail = |error: ApiError| counted(&state, &meta, error);
    let parsed = match status::contract::parse_result(&body) {
        Ok(parsed) => parsed,
        Err(error) => {
            reject(&state, tenant_id, &meta, environment, &error.code()).await;
            return Err(fail(bad("unreadable status result")));
        }
    };
    let mut tx = db::begin_scoped(&state.pool, &worker(tenant_id)).await?;
    // One answer per question, and only for a question we asked recently.
    let open: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT r.id, r.environment FROM isp.mpesa_status_requests q \
           JOIN isp.mpesa_receipts r ON r.id = q.receipt_id \
          WHERE q.id = $1 AND q.tenant_id = $2 AND q.state = 'sent' \
            AND q.created_at > now() - interval '24 hours' \
          FOR UPDATE OF q",
    )
    .bind(request_id)
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((receipt_id, receipt_environment)) = open else {
        tx.rollback().await?;
        reject(&state, tenant_id, &meta, environment, "unknown_request").await;
        return Err(fail(ApiError::NotFound));
    };
    if receipt_environment != environment {
        tx.rollback().await?;
        reject(
            &state,
            tenant_id,
            &meta,
            environment,
            "environment_mismatch",
        )
        .await;
        return Err(fail(ApiError::Forbidden));
    }
    let result = receipts::StatusResult {
        tenant_id,
        environment: environment.to_string(),
        receipt_no: parsed.receipt_no,
        amount_minor: parsed.amount_minor,
        shortcode: parsed.shortcode,
        success: parsed.success,
    };
    let verdict = match receipts::apply_status_result(&mut tx, tenant_id, receipt_id, &result).await
    {
        Ok(receipts::StatusOutcome::Verified) => "verified",
        Ok(receipts::StatusOutcome::Failed) => "failed",
        Ok(receipts::StatusOutcome::AlreadyVerified) => "already_verified",
        // The receipt moved on (for example a person dealt with it): the
        // answer is no longer needed, so it is acknowledged and set aside.
        Err(ApiError::Conflict(_)) => "set_aside",
        Err(other) => return Err(other),
    };
    sqlx::query(
        "UPDATE isp.mpesa_status_requests SET state = 'answered', answered_at = now() \
          WHERE id = $1",
    )
    .bind(request_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.status.answered", Outcome::Success)
            .tenant(tenant_id)
            .target("mpesa_receipt", receipt_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment, "verdict": verdict })),
    )
    .await?;
    tx.commit().await?;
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
