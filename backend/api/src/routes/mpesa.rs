//! Per-ISP M-Pesa settings and credentials (Phase 6C, slice 1).
//!
//! Settings only. Nothing here sends or receives a payment, registers a
//! callback or contacts Safaricom. Credentials are write-only and sealed in the
//! encrypted secrets store. Only the ISP owner may change anything, with a
//! verified second step, because this decides where customers' money goes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::secrets_store;
use crate::state::AppState;

const ENVIRONMENTS: [&str; 2] = ["sandbox", "production"];

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

pub fn secret_name(environment: &str) -> String {
    format!("mpesa.{environment}")
}

fn valid_shortcode(value: &str) -> bool {
    (5..=7).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit())
}

/// Secret name for the business's Safaricom initiator (used to ask Safaricom about a payment).
pub fn initiator_secret_name(environment: &str) -> String {
    format!("mpesa.initiator.{environment}")
}

fn valid_credential(value: &str) -> bool {
    (1..=200).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
}

#[derive(sqlx::FromRow)]
struct Row {
    environment: String,
    enabled: bool,
    paybill_shortcode: Option<String>,
    till_number: Option<String>,
    alert_phone: Option<String>,
}

#[derive(Serialize)]
pub struct CredentialsSet {
    pub sandbox: bool,
    pub production: bool,
    /// Whether the initiator login (used to ask Safaricom about a payment) is stored.
    pub initiator_sandbox: bool,
    pub initiator_production: bool,
    /// Whether Safaricom's public certificate is stored for each environment.
    pub certificate_sandbox: bool,
    pub certificate_production: bool,
}

#[derive(Serialize)]
pub struct MpesaSettings {
    pub environment: String,
    pub enabled: bool,
    pub paybill_shortcode: Option<String>,
    pub till_number: Option<String>,
    /// Where the owner is texted about conflicts and failures.
    pub alert_phone: Option<String>,
    /// Whether credentials are stored. Their values are never returned.
    pub credentials: CredentialsSet,
}

async fn load(conn: &mut sqlx::PgConnection, tenant_id: Uuid) -> ApiResult<(Row, CredentialsSet)> {
    let row = sqlx::query_as::<_, Row>(
        "SELECT environment, enabled, paybill_shortcode, till_number, alert_phone \
           FROM isp.mpesa_settings WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or(Row {
        environment: "sandbox".into(),
        enabled: false,
        paybill_shortcode: None,
        till_number: None,
        alert_phone: None,
    });
    let names = secrets_store::list(&mut *conn, tenant_id).await?;
    let has = |environment: &str| names.iter().any(|s| s.name == secret_name(environment));
    let has_initiator = |environment: &str| {
        names
            .iter()
            .any(|s| s.name == initiator_secret_name(environment))
    };
    let has_certificate = |environment: &str| {
        names
            .iter()
            .any(|s| s.name == crate::mpesa_sealer::certificate_secret_name(environment))
    };
    let credentials = CredentialsSet {
        sandbox: has("sandbox"),
        production: has("production"),
        initiator_sandbox: has_initiator("sandbox"),
        initiator_production: has_initiator("production"),
        certificate_sandbox: has_certificate("sandbox"),
        certificate_production: has_certificate("production"),
    };
    Ok((row, credentials))
}

fn view(row: Row, credentials: CredentialsSet) -> MpesaSettings {
    MpesaSettings {
        environment: row.environment,
        enabled: row.enabled,
        paybill_shortcode: row.paybill_shortcode,
        till_number: row.till_number,
        alert_phone: row.alert_phone,
        credentials,
    }
}

pub async fn get_settings(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<MpesaSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let (row, credentials) = load(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(view(row, credentials)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutSettings {
    pub environment: String,
    pub enabled: bool,
    pub paybill_shortcode: Option<String>,
    pub till_number: Option<String>,
    #[serde(default)]
    pub alert_phone: Option<String>,
}

/// Replaces the settings. Switching it on needs a shortcode and stored
/// credentials for the chosen environment. Switching environment needs the
/// integration off in the same request, so going live is always a deliberate
/// second step.
pub async fn put_settings(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<PutSettings>,
) -> ApiResult<Json<MpesaSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    if !ENVIRONMENTS.contains(&request.environment.as_str()) {
        return Err(bad("environment must be sandbox or production"));
    }
    let clean = |value: &Option<String>| -> ApiResult<Option<String>> {
        match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) if valid_shortcode(v) => Ok(Some(v.to_string())),
            Some(_) => Err(bad("a Paybill or Till number is 5 to 7 digits")),
        }
    };
    let paybill = clean(&request.paybill_shortcode)?;
    let till = clean(&request.till_number)?;
    let alert_phone = match request
        .alert_phone
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        None => None,
        Some(raw) => Some(
            crate::auth::identifier::normalise_phone(raw)
                .filter(|p| crate::sms::valid_phone(p))
                .ok_or_else(|| bad("the alert phone must be a Kenyan mobile number"))?,
        ),
    };
    if request.enabled && paybill.is_none() && till.is_none() {
        return Err(bad("enter a Paybill or a Till number before switching on"));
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
    let (current, credentials) = load(&mut tx, tenant.tenant_id).await?;
    if request.environment != current.environment && request.enabled {
        return Err(bad(
            "switch the environment with M-Pesa off, then switch it on again",
        ));
    }
    if request.enabled {
        let stored = if request.environment == "production" {
            credentials.production
        } else {
            credentials.sandbox
        };
        if !stored {
            return Err(ApiError::Conflict(
                "store the credentials for this environment first".into(),
            ));
        }
    }
    sqlx::query(
        "INSERT INTO isp.mpesa_settings (tenant_id, environment, enabled, paybill_shortcode, \
             till_number, updated_by, alert_phone) VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (tenant_id) DO UPDATE SET environment = EXCLUDED.environment, \
             enabled = EXCLUDED.enabled, paybill_shortcode = EXCLUDED.paybill_shortcode, \
             till_number = EXCLUDED.till_number, updated_by = EXCLUDED.updated_by, \
             alert_phone = EXCLUDED.alert_phone, \
             updated_at = now()",
    )
    .bind(tenant.tenant_id)
    .bind(&request.environment)
    .bind(request.enabled)
    .bind(&paybill)
    .bind(&till)
    .bind(ctx.user_id)
    .bind(&alert_phone)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.settings.put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "environment": request.environment, "enabled": request.enabled,
                "paybill": paybill.is_some(), "till": till.is_some(),
                "alert_phone": alert_phone.is_some(),
                "was_enabled": current.enabled, "was_environment": current.environment
            })),
    )
    .await?;
    let (row, credentials) = load(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(view(row, credentials)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutCredentials {
    pub consumer_key: String,
    pub consumer_secret: String,
    pub passkey: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutCertificate {
    pub certificate: String,
}

/// Stores Safaricom's public certificate for one environment (sandbox and production
/// differ). It is public, but kept with the other M-Pesa secrets so one place holds
/// everything the verification step needs. Checked for shape before it is saved.
pub async fn put_certificate(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(environment): Path<String>,
    Json(request): Json<PutCertificate>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    if !ENVIRONMENTS.contains(&environment.as_str()) {
        return Err(ApiError::NotFound);
    }
    let pem = request.certificate.trim();
    if crate::mpesa_sealer::public_key_from_pem(pem).is_err() {
        return Err(bad("that is not a readable RSA certificate in PEM form"));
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
        &crate::mpesa_sealer::certificate_secret_name(&environment),
        pem.as_bytes(),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.certificate.put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutInitiator {
    pub initiator_name: String,
    pub initiator_password: String,
}

/// Stores or replaces the initiator login for one environment. Write-only: the
/// values are sealed and never returned, logged or audited.
pub async fn put_initiator(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(environment): Path<String>,
    Json(request): Json<PutInitiator>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    if !ENVIRONMENTS.contains(&environment.as_str()) {
        return Err(ApiError::NotFound);
    }
    let name = request.initiator_name.trim();
    let password = request.initiator_password.trim();
    if ![name, password].into_iter().all(valid_credential) {
        return Err(bad(
            "initiator name and password must be 1 to 200 characters without spaces",
        ));
    }
    let value =
        serde_json::to_vec(&json!({ "initiator_name": name, "initiator_password": password }))
            .map_err(|_| ApiError::Internal("mpesa initiator".into()))?;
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
        &initiator_secret_name(&environment),
        &value,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.initiator.put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stores or replaces the credentials for one environment. Write-only: the
/// values are sealed and never returned, logged or audited.
pub async fn put_credentials(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(environment): Path<String>,
    Json(request): Json<PutCredentials>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    if tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    if !ENVIRONMENTS.contains(&environment.as_str()) {
        return Err(ApiError::NotFound);
    }
    let key = request.consumer_key.trim();
    let secret = request.consumer_secret.trim();
    let passkey = request.passkey.trim();
    if ![key, secret, passkey].into_iter().all(valid_credential) {
        return Err(bad(
            "consumer key, consumer secret and passkey must be 1 to 200 characters without spaces",
        ));
    }
    let value = serde_json::to_vec(&json!({
        "consumer_key": key, "consumer_secret": secret, "passkey": passkey
    }))
    .map_err(|_| ApiError::Internal("mpesa secret".into()))?;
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
        &secret_name(&environment),
        &value,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.credentials.put", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "environment": environment })),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
