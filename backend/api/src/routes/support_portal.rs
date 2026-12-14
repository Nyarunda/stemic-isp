//! Public customer support (T3a) and the staff switch for it.
//!
//! A customer proves control of a Kenyan mobile number with an SMS code and
//! receives a short-lived grant. The grant lets them open a ticket, list the
//! tickets of that number and recover a lost access token. Each ticket has its
//! own private access token for reading and replying.
//!
//! Security properties (see docs/t3a-public-support.md):
//! * every public statement runs with `app.ticket_portal = on` plus the ISP,
//!   never with a user; row-level policies, not this code alone, confine it;
//! * codes, grants and access tokens are stored only as hashes; codes are
//!   keyed hashes so a leaked table cannot be brute-forced offline;
//! * the number is stored sealed under the ISP's data key (so master-key
//!   rotation keeps it readable) and found again through a keyed hash;
//! * verification SMS use their own database budgets and send path;
//! * the number, codes and tokens never appear in logs, audit or toasts.

use std::net::IpAddr;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use isp_domain::Permission;
use isp_secrets::{open, seal, Key};
use rand_core::{OsRng, RngCore};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::routes::portal::kenyan_mobile;
use crate::secrets_store;
use crate::sms::PublicSend;
use crate::state::AppState;

const OTP_TTL_SECONDS: i64 = 600;
const OTP_MAX_ATTEMPTS: i16 = 5;
const GRANT_TTL_SECONDS: i64 = 900;
const RECOVERY_DAYS: i64 = 30;
const MAX_OPEN_PER_PHONE: i64 = 5;
const REPLIES_PER_HOUR: i64 = 30;
const MAX_TENANT_SMS_BUDGET: i32 = 100;

type Tx = Transaction<'static, Postgres>;
type Hmac256 = Hmac<Sha256>;

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn unavailable_sms() -> ApiError {
    ApiError::Conflict("text verification is not available right now".into())
}

/// Text from a customer: control characters become spaces (the database
/// refuses them), runs of spaces collapse, length is bounded.
fn clean(input: &str, max: usize, what: &str) -> ApiResult<String> {
    let mut out = String::with_capacity(input.len().min(max + 8));
    let mut last_space = true;
    for c in input.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if c == ' ' {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    let text = out.trim();
    if text.is_empty() || text.chars().count() > max {
        return Err(ApiError::BadRequest(format!(
            "{what} must be 1 to {max} characters"
        )));
    }
    Ok(text.to_owned())
}

fn valid_key(key: &str) -> ApiResult<()> {
    let ok = (8..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    ok.then_some(()).ok_or_else(|| bad("invalid request key"))
}

// ----- keys, hashes and tokens -----

fn mac(key: &[u8], parts: &[&[u8]]) -> ApiResult<[u8; 32]> {
    let mut mac =
        <Hmac256 as Mac>::new_from_slice(key).map_err(|_| ApiError::Internal("hmac key".into()))?;
    for part in parts {
        mac.update(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        mac.update(part);
    }
    let out = mac.finalize().into_bytes();
    let mut array = [0_u8; 32];
    array.copy_from_slice(&out);
    Ok(array)
}

fn phone_aad(tenant: Uuid) -> Vec<u8> {
    format!("support-phone:{tenant}").into_bytes()
}

/// The ISP's data key and a purpose-bound subkey for indexes and code hashes.
/// Master-key rotation re-wraps the data key without changing it, so every
/// hash and sealed number below stays valid across a rotation.
struct Keys {
    dek: Key,
    version: i32,
    index: [u8; 32],
}

impl Keys {
    async fn active(conn: &mut PgConnection, state: &AppState, tenant: Uuid) -> ApiResult<Self> {
        let (version, dek) =
            secrets_store::active_data_key(conn, &state.config.keyring, tenant).await?;
        let index = mac(dek.as_bytes(), &[b"stemic/public-support/index/v1"])?;
        Ok(Self {
            dek,
            version,
            index,
        })
    }

    fn phone(&self, tenant: Uuid, phone: &str) -> ApiResult<[u8; 32]> {
        mac(
            &self.index,
            &[b"phone", tenant.as_bytes(), phone.as_bytes()],
        )
    }

    fn code(&self, challenge: Uuid, code: &str) -> ApiResult<[u8; 32]> {
        mac(
            &self.index,
            &[b"otp", challenge.as_bytes(), code.as_bytes()],
        )
    }

    fn source(&self, tenant: Uuid, source: &str) -> ApiResult<[u8; 32]> {
        mac(
            &self.index,
            &[b"source", tenant.as_bytes(), source.as_bytes()],
        )
    }

    fn ticket(&self, tenant: Uuid, ticket: Uuid) -> ApiResult<[u8; 32]> {
        mac(
            &self.index,
            &[b"ticket", tenant.as_bytes(), ticket.as_bytes()],
        )
    }

    fn seal_phone(&self, tenant: Uuid, phone: &str) -> ApiResult<Vec<u8>> {
        Ok(seal(&self.dek, phone.as_bytes(), &phone_aad(tenant))?)
    }
}

/// Opens a sealed number with the data key version it was sealed under.
async fn open_phone(
    conn: &mut PgConnection,
    state: &AppState,
    tenant: Uuid,
    version: i32,
    cipher: &[u8],
) -> ApiResult<String> {
    let key = secrets_store::data_key(conn, &state.config.keyring, tenant, version).await?;
    let plain = open(&key, cipher, &phone_aad(tenant))?;
    String::from_utf8(plain).map_err(|_| ApiError::Internal("stored number".into()))
}

fn new_code() -> String {
    let mut bytes = [0_u8; 4];
    OsRng.fill_bytes(&mut bytes);
    format!("{:06}", u32::from_le_bytes(bytes) % 1_000_000)
}

/// A fresh 256-bit token: the text to hand out once, and its stored hash.
fn new_token() -> (String, Vec<u8>) {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let text = URL_SAFE_NO_PAD.encode(bytes);
    let hash = Sha256::digest(bytes).to_vec();
    bytes.iter_mut().for_each(|b| *b = 0);
    (text, hash)
}

/// Hash of a presented token, or None if it is not a well-formed token.
fn token_hash(text: &str) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(text.as_bytes()).ok()?;
    (bytes.len() == 32).then(|| Sha256::digest(&bytes).to_vec())
}

fn key_hash(key: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(b"stemic-support-request-key-v1\0");
    hasher.update(key.as_bytes());
    hasher.finalize().to_vec()
}

/// A client address worth rate-limiting on: public, and (behind proxies)
/// resolved through the configured trusted-proxy rules. Loopback and private
/// addresses usually mean an unconfigured reverse proxy, where every visitor
/// would share one key; those are not reliable, so only the other limits apply.
fn reliable_source(meta: &ClientMeta) -> Option<String> {
    let ip: IpAddr = meta.ip.as_deref()?.parse().ok()?;
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let shared = o[0] == 100 && (o[1] & 0xc0) == 64;
            let internal = v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || o[0] >= 240
                || shared;
            (!internal).then(|| v4.to_string())
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let internal = v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] == 0x2001 && s[1] == 0x0db8);
            (!internal).then(|| format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]))
        }
    }
}

// ----- transactions and shared checks -----

/// A transaction for the public portal: the ISP's id and the portal setting,
/// no user.
async fn begin(state: &AppState, tenant: Option<Uuid>) -> ApiResult<Tx> {
    let scope = Scope {
        tenant_id: tenant,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    sqlx::query("SELECT set_config('app.ticket_portal', 'on', true)")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// The ISP behind a support address, or NotFound for an unknown, inactive or
/// not opted-in one; all three look the same to the caller.
async fn resolve(state: &AppState, meta: &ClientMeta, slug: &str) -> ApiResult<Uuid> {
    state.support_limit.check(meta.ip.as_deref())?;
    let valid = (1..=64).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid {
        return Err(ApiError::NotFound);
    }
    let mut tx = begin(state, None).await?;
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT isp.support_tenant($1)")
        .bind(slug)
        .fetch_one(&mut *tx)
        .await?;
    tx.rollback().await?;
    tenant.ok_or(ApiError::NotFound)
}

/// Counts one event for `key` and refuses it when a window is already full.
/// Per-key advisory lock, so concurrent requests cannot slip past the limit.
async fn gate(
    conn: &mut PgConnection,
    tenant: Uuid,
    kind: &str,
    key: &[u8; 32],
    windows: &[(i64, i64)],
) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1937011371))")
        .bind(format!("{tenant}:{kind}:{}", URL_SAFE_NO_PAD.encode(key)))
        .execute(&mut *conn)
        .await?;
    for (seconds, max) in windows {
        let used: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.public_rate_events \
             WHERE tenant_id = $1 AND kind = $2 AND key_hash = $3 \
               AND at > now() - make_interval(secs => $4)",
        )
        .bind(tenant)
        .bind(kind)
        .bind(&key[..])
        .bind(*seconds as f64)
        .fetch_one(&mut *conn)
        .await?;
        if used >= *max {
            return Err(ApiError::RateLimited);
        }
    }
    sqlx::query(
        "INSERT INTO isp.public_rate_events (tenant_id, kind, key_hash) VALUES ($1, $2, $3)",
    )
    .bind(tenant)
    .bind(kind)
    .bind(&key[..])
    .execute(&mut *conn)
    .await?;
    Ok(())
}

struct Grant {
    phone_hmac: Vec<u8>,
    phone_cipher: Vec<u8>,
    dek_version: i32,
}

/// The verified number behind a grant token, or VerificationRequired.
async fn load_grant(conn: &mut PgConnection, tenant: Uuid, token: &str) -> ApiResult<Grant> {
    let hash = token_hash(token).ok_or(ApiError::VerificationRequired)?;
    let row: Option<(Vec<u8>, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT phone_hmac, phone_cipher, dek_version FROM isp.public_grants \
         WHERE tenant_id = $1 AND token_hash = $2 AND expires_at > now()",
    )
    .bind(tenant)
    .bind(&hash)
    .fetch_optional(&mut *conn)
    .await?;
    let (phone_hmac, phone_cipher, dek_version) = row.ok_or(ApiError::VerificationRequired)?;
    Ok(Grant {
        phone_hmac,
        phone_cipher,
        dek_version,
    })
}

/// Reserves one verification message against the ISP's and the platform's
/// daily allowance. Refuses (and leaves nothing behind) when either is spent.
async fn reserve_sms(conn: &mut PgConnection, state: &AppState, tenant: Uuid) -> ApiResult<()> {
    let tenant_budget: i32 = sqlx::query_scalar(
        "SELECT sms_daily_budget FROM isp.ticket_portal_settings WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or(0);
    let platform_budget = i32::try_from(state.sms.public_daily_limit()).unwrap_or(i32::MAX);
    if tenant_budget <= 0 || platform_budget <= 0 {
        return Err(unavailable_sms());
    }
    for (scope, limit) in [
        (tenant.to_string(), tenant_budget),
        ("platform".to_string(), platform_budget),
    ] {
        let taken: Option<i32> = sqlx::query_scalar(
            "INSERT INTO isp.public_sms_spend (day, scope, sent) \
             VALUES ((now() AT TIME ZONE 'UTC')::date, $1, 1) \
             ON CONFLICT (day, scope) DO UPDATE SET sent = public_sms_spend.sent + 1 \
                 WHERE public_sms_spend.sent < $2 \
             RETURNING sent",
        )
        .bind(&scope)
        .bind(limit)
        .fetch_optional(&mut *conn)
        .await?;
        if taken.is_none() {
            return Err(unavailable_sms());
        }
    }
    Ok(())
}

/// Gives back a reservation when nothing was sent.
async fn refund_sms(state: &AppState, tenant: Uuid) {
    let Ok(mut tx) = begin(state, Some(tenant)).await else {
        return;
    };
    let done = sqlx::query(
        "UPDATE isp.public_sms_spend SET sent = sent - 1 \
         WHERE day = (now() AT TIME ZONE 'UTC')::date AND scope IN ($1, 'platform') AND sent > 0",
    )
    .bind(tenant.to_string())
    .execute(&mut *tx)
    .await;
    if done.is_ok() {
        let _ = tx.commit().await;
    }
}

// ----- staff: switch, allowance, callback number -----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsBody {
    public_enabled: bool,
    sms_daily_budget: i32,
}

async fn load_settings(
    conn: &mut PgConnection,
    tenant: Uuid,
    state: &AppState,
) -> ApiResult<Value> {
    let row: Option<(bool, i32)> = sqlx::query_as(
        "SELECT public_enabled, sms_daily_budget FROM isp.ticket_portal_settings WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_optional(&mut *conn)
    .await?;
    let (enabled, budget) = row.unwrap_or((false, 0));
    Ok(json!({
        "public_enabled": enabled,
        "sms_daily_budget": budget,
        "max_sms_daily_budget": MAX_TENANT_SMS_BUDGET,
        "sms_available": state.sms.enabled() && state.sms.public_daily_limit() > 0,
        "slug": Value::Null,
    }))
}

pub async fn get_settings(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsSettings)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let mut settings = load_settings(&mut tx, tenant.tenant_id, &state).await?;
    settings["slug"] = json!(tenant.slug);
    tx.commit().await?;
    Ok(Json(settings))
}

pub async fn put_settings(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(body): Json<SettingsBody>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsSettings)?;
    if !(0..=MAX_TENANT_SMS_BUDGET).contains(&body.sms_daily_budget) {
        return Err(bad("the daily text allowance must be 0 to 100"));
    }
    let tid = tenant.tenant_id;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tid, Permission::TicketsSettings, true).await?;
    // The public form needs categories to choose from.
    sqlx::query("SELECT isp.seed_ticket_categories()")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO isp.ticket_portal_settings (tenant_id, public_enabled, sms_daily_budget, updated_by) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id) DO UPDATE SET public_enabled = EXCLUDED.public_enabled, \
             sms_daily_budget = EXCLUDED.sms_daily_budget, updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(tid)
    .bind(body.public_enabled)
    .bind(body.sms_daily_budget)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("support.portal.update", Outcome::Success)
            .tenant(tid)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "public_enabled": body.public_enabled,
                "sms_daily_budget": body.sms_daily_budget,
            })),
    )
    .await?;
    let mut settings = load_settings(&mut tx, tid, &state).await?;
    settings["slug"] = json!(tenant.slug);
    tx.commit().await?;
    Ok(Json(settings))
}

/// The requester's number for a portal ticket, for staff who may manage
/// tickets. Every view is audited, without the number.
pub async fn callback(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsManage)?;
    let tid = tenant.tenant_id;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let row: Option<(Vec<u8>, i32)> = sqlx::query_as(
        "SELECT phone_cipher, dek_version FROM isp.ticket_requesters WHERE tenant_id = $1 AND ticket_id = $2",
    )
    .bind(tid)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let (cipher, version) = row.ok_or(ApiError::NotFound)?;
    let phone = open_phone(&mut tx, &state, tid, version, &cipher).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("ticket.callback_viewed", Outcome::Success)
            .tenant(tid)
            .actor(ctx.user_id)
            .target("ticket", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "phone": phone })))
}

// ----- public: the page -----

pub async fn page(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
) -> ApiResult<Json<Value>> {
    let tenant = resolve(&state, &meta, &slug).await?;
    let mut tx = begin(&state, Some(tenant)).await?;
    let info: Option<Value> = sqlx::query_scalar("SELECT isp.support_page()")
        .fetch_one(&mut *tx)
        .await?;
    let info = info.ok_or(ApiError::NotFound)?;
    let categories: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM isp.ticket_categories WHERE tenant_id = $1 AND active \
         ORDER BY sort_order, name LIMIT 50",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await?;
    let budget: i32 = sqlx::query_scalar(
        "SELECT sms_daily_budget FROM isp.ticket_portal_settings WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "display_name": info["display_name"],
        "care_phone": info["care_phone"],
        "notice": info["notice"],
        "categories": categories.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
        "verification_available": state.sms.enabled() && state.sms.public_daily_limit() > 0 && budget > 0,
    })))
}

// ----- public: verify a number -----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeRequest {
    phone: String,
}

pub async fn request_code(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<CodeRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let tenant = resolve(&state, &meta, &slug).await?;
    let phone = kenyan_mobile(&body.phone)
        .ok_or_else(|| bad("enter a Kenyan mobile number such as 0712 345 678"))?;
    if !state.sms.enabled() {
        return Err(unavailable_sms());
    }
    let challenge = Uuid::new_v4();
    let code = new_code();
    let mut tx = begin(&state, Some(tenant)).await?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT public_enabled FROM isp.ticket_portal_settings WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or(false);
    if !enabled {
        return Err(ApiError::NotFound);
    }
    let keys = Keys::active(&mut tx, &state, tenant).await?;
    let phone_key = keys.phone(tenant, &phone)?;
    gate(
        &mut tx,
        tenant,
        "otp_phone",
        &phone_key,
        &[(60, 1), (3600, 5)],
    )
    .await?;
    if let Some(source) = reliable_source(&meta) {
        let source_key = keys.source(tenant, &source)?;
        gate(&mut tx, tenant, "otp_ip", &source_key, &[(3600, 10)]).await?;
    }
    reserve_sms(&mut tx, &state, tenant).await?;
    // Only the newest code for a number can be used.
    sqlx::query(
        "UPDATE isp.public_otp_challenges SET consumed_at = now() \
         WHERE tenant_id = $1 AND phone_hmac = $2 AND consumed_at IS NULL",
    )
    .bind(tenant)
    .bind(&phone_key[..])
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.public_otp_challenges \
             (tenant_id, id, phone_hmac, code_hash, phone_cipher, dek_version, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))",
    )
    .bind(tenant)
    .bind(challenge)
    .bind(&phone_key[..])
    .bind(&keys.code(challenge, &code)?[..])
    .bind(keys.seal_phone(tenant, &phone)?)
    .bind(keys.version)
    .bind(OTP_TTL_SECONDS as f64)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("support.otp.requested", Outcome::Success)
            .tenant(tenant)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;

    let text = format!(
        "Your support verification code is {code}. It expires in {} minutes. Do not share it.",
        OTP_TTL_SECONDS / 60
    );
    match state.sms.send_public(&phone, &text).await {
        PublicSend::Sent | PublicSend::Uncertain => {}
        PublicSend::NotAttempted => {
            // Nothing left this server, so the allowance goes back and the
            // code is void.
            refund_sms(&state, tenant).await;
            if let Ok(mut tx) = begin(&state, Some(tenant)).await {
                let voided = sqlx::query(
                    "UPDATE isp.public_otp_challenges SET consumed_at = now() WHERE tenant_id = $1 AND id = $2",
                )
                .bind(tenant)
                .bind(challenge)
                .execute(&mut *tx)
                .await;
                if voided.is_ok() {
                    let _ = tx.commit().await;
                }
            }
            return Err(ApiError::Unavailable);
        }
    }
    // The same answer whether or not the number belongs to a customer.
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "challenge_id": challenge, "expires_in_seconds": OTP_TTL_SECONDS })),
    ))
}

#[derive(sqlx::FromRow)]
struct Challenge {
    code_hash: Vec<u8>,
    phone_hmac: Vec<u8>,
    phone_cipher: Vec<u8>,
    dek_version: i32,
    attempts: i16,
    live: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeConfirm {
    challenge_id: Uuid,
    code: String,
}

pub async fn confirm_code(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<CodeConfirm>,
) -> ApiResult<Json<Value>> {
    let tenant = resolve(&state, &meta, &slug).await?;
    let invalid = || bad("that code is not valid; ask for a new one");
    if body.code.len() != 6 || !body.code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let mut tx = begin(&state, Some(tenant)).await?;
    let row: Option<Challenge> = sqlx::query_as(
        "SELECT code_hash, phone_hmac, phone_cipher, dek_version, attempts, \
                (expires_at > now() AND consumed_at IS NULL) AS live \
         FROM isp.public_otp_challenges WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(body.challenge_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(challenge) = row else {
        return Err(invalid());
    };
    let Challenge {
        code_hash: stored,
        phone_hmac,
        phone_cipher,
        dek_version,
        attempts,
        live,
    } = challenge;
    if !live || attempts >= OTP_MAX_ATTEMPTS {
        return Err(invalid());
    }
    let keys = Keys::active(&mut tx, &state, tenant).await?;
    let expected = keys.code(body.challenge_id, &body.code)?;
    if !bool::from(expected.ct_eq(stored.as_slice())) {
        sqlx::query(
            "UPDATE isp.public_otp_challenges SET attempts = attempts + 1 WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(body.challenge_id)
        .execute(&mut *tx)
        .await?;
        // The wrong guess must be counted even though the request fails.
        tx.commit().await?;
        return Err(invalid());
    }
    sqlx::query(
        "UPDATE isp.public_otp_challenges SET consumed_at = now() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(body.challenge_id)
    .execute(&mut *tx)
    .await?;
    let (grant, hash) = new_token();
    sqlx::query(
        "INSERT INTO isp.public_grants (tenant_id, token_hash, phone_hmac, phone_cipher, dek_version, expires_at) \
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6))",
    )
    .bind(tenant)
    .bind(&hash)
    .bind(&phone_hmac)
    .bind(&phone_cipher)
    .bind(dek_version)
    .bind(GRANT_TTL_SECONDS as f64)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("support.otp.verified", Outcome::Success)
            .tenant(tenant)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "grant": grant, "expires_in_seconds": GRANT_TTL_SECONDS }),
    ))
}

// ----- public: tickets -----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTicket {
    grant: String,
    category_id: Uuid,
    subject: String,
    message: String,
    idempotency_key: String,
}

pub async fn create_ticket(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<NewTicket>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let tenant = resolve(&state, &meta, &slug).await?;
    valid_key(&body.idempotency_key)?;
    let subject = clean(&body.subject, 160, "the subject")?;
    let message = clean(&body.message, 4000, "the message")?;
    let mut tx = begin(&state, Some(tenant)).await?;
    let grant = load_grant(&mut tx, tenant, &body.grant).await?;
    let phone = open_phone(
        &mut tx,
        &state,
        tenant,
        grant.dek_version,
        &grant.phone_cipher,
    )
    .await?;
    let key = key_hash(&body.idempotency_key);

    // One person, one request at a time.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1937011372))")
        .bind(format!(
            "{tenant}:{}",
            URL_SAFE_NO_PAD.encode(&grant.phone_hmac)
        ))
        .execute(&mut *tx)
        .await?;
    let repeated: Option<Uuid> = sqlx::query_scalar(
        "SELECT ticket_id FROM isp.public_idempotency WHERE tenant_id = $1 AND scope = $2 AND key_hash = $3",
    )
    .bind(tenant)
    .bind(&grant.phone_hmac)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(ticket) = repeated {
        let number: i64 =
            sqlx::query_scalar("SELECT number FROM isp.tickets WHERE tenant_id = $1 AND id = $2")
                .bind(tenant)
                .bind(ticket)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        // The access token was shown once, when the ticket was made.
        return Ok((
            StatusCode::OK,
            Json(json!({ "number": number, "already_created": true })),
        ));
    }

    let priority: String = sqlx::query_scalar(
        "SELECT default_priority FROM isp.ticket_categories WHERE tenant_id = $1 AND id = $2 AND active",
    )
    .bind(tenant)
    .bind(body.category_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| bad("choose a support category"))?;

    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.tickets t JOIN isp.ticket_requesters r \
           ON r.tenant_id = t.tenant_id AND r.ticket_id = t.id \
         WHERE t.tenant_id = $1 AND r.phone_hmac = $2 AND t.status NOT IN ('resolved', 'closed')",
    )
    .bind(tenant)
    .bind(&grant.phone_hmac)
    .fetch_one(&mut *tx)
    .await?;
    if open >= MAX_OPEN_PER_PHONE {
        return Err(ApiError::Conflict(
            "you already have the maximum number of open requests; wait for one to be resolved"
                .into(),
        ));
    }

    // Link only an unambiguous live customer; never reveal the match.
    let matches: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.customers WHERE tenant_id = $1 AND phone = $2 AND closed_at IS NULL LIMIT 2",
    )
    .bind(tenant)
    .bind(&phone)
    .fetch_all(&mut *tx)
    .await?;
    let customer = (matches.len() == 1).then(|| matches[0]);

    let number: i64 = sqlx::query_scalar("SELECT isp.next_ticket_number()")
        .fetch_one(&mut *tx)
        .await?;
    let hint: String = phone
        .chars()
        .skip(phone.chars().count().saturating_sub(4))
        .collect();
    let ticket: Uuid = sqlx::query_scalar(
        "INSERT INTO isp.tickets (tenant_id, number, subject, priority, category_id, source, customer_id, requester_phone_hint) \
         VALUES ($1, $2, $3, $4, $5, 'portal', $6, $7) RETURNING id",
    )
    .bind(tenant)
    .bind(number)
    .bind(&subject)
    .bind(&priority)
    .bind(body.category_id)
    .bind(customer)
    .bind(&hint)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.ticket_requesters (tenant_id, ticket_id, phone_hmac, phone_cipher, dek_version) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant)
    .bind(ticket)
    .bind(&grant.phone_hmac)
    .bind(&grant.phone_cipher)
    .bind(grant.dek_version)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) \
         VALUES ($1, $2, 'customer', 'public', $3)",
    )
    .bind(tenant)
    .bind(ticket)
    .bind(&message)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.ticket_events (tenant_id, ticket_id, kind) VALUES ($1, $2, 'created')",
    )
    .bind(tenant)
    .bind(ticket)
    .execute(&mut *tx)
    .await?;
    let (access, access_hash) = new_token();
    sqlx::query("INSERT INTO isp.public_ticket_access (tenant_id, ticket_id, token_hash) VALUES ($1, $2, $3)")
        .bind(tenant)
        .bind(ticket)
        .bind(&access_hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO isp.public_idempotency (tenant_id, scope, key_hash, ticket_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant)
    .bind(&grant.phone_hmac)
    .bind(&key)
    .bind(ticket)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("support.ticket.created", Outcome::Success)
            .tenant(tenant)
            .target("ticket", ticket)
            .ip(meta.ip.as_deref())
            .details(json!({ "customer_linked": customer.is_some() })),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "number": number, "access_token": access })),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantBody {
    grant: String,
}

pub async fn my_tickets(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<GrantBody>,
) -> ApiResult<Json<Value>> {
    let tenant = resolve(&state, &meta, &slug).await?;
    let mut tx = begin(&state, Some(tenant)).await?;
    let grant = load_grant(&mut tx, tenant, &body.grant).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('number', t.number, 'subject', t.subject, 'status', t.status, \
                'category', c.name, 'created_at', t.created_at, 'updated_at', t.updated_at, \
                'can_reply', t.status <> 'closed') \
           FROM isp.tickets t \
           JOIN isp.ticket_requesters r ON r.tenant_id = t.tenant_id AND r.ticket_id = t.id \
           JOIN isp.ticket_categories c ON c.tenant_id = t.tenant_id AND c.id = t.category_id \
          WHERE t.tenant_id = $1 AND r.phone_hmac = $2 \
            AND (t.status <> 'closed' OR t.closed_at > now() - make_interval(days => $3)) \
          ORDER BY t.updated_at DESC, t.id DESC LIMIT 50",
    )
    .bind(tenant)
    .bind(&grant.phone_hmac)
    .bind(i32::try_from(RECOVERY_DAYS).unwrap_or(30))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "items": rows })))
}

struct Located {
    id: Uuid,
    status: String,
    token_hash: Vec<u8>,
}

/// The ticket a presented access token belongs to. A wrong number, a wrong or
/// revoked token and an unknown ticket all look the same.
async fn locate(
    conn: &mut PgConnection,
    tenant: Uuid,
    number: i64,
    token: &str,
) -> ApiResult<Located> {
    let hash = token_hash(token).ok_or(ApiError::NotFound)?;
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT t.id, t.status FROM isp.public_ticket_access a \
           JOIN isp.tickets t ON t.tenant_id = a.tenant_id AND t.id = a.ticket_id \
          WHERE a.tenant_id = $1 AND a.token_hash = $2 AND a.revoked_at IS NULL AND t.number = $3",
    )
    .bind(tenant)
    .bind(&hash)
    .bind(number)
    .fetch_optional(&mut *conn)
    .await?;
    let (id, status) = row.ok_or(ApiError::NotFound)?;
    Ok(Located {
        id,
        status,
        token_hash: hash,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TicketAccess {
    number: i64,
    access_token: String,
}

pub async fn view_ticket(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<TicketAccess>,
) -> ApiResult<Json<Value>> {
    let tenant = resolve(&state, &meta, &slug).await?;
    let mut tx = begin(&state, Some(tenant)).await?;
    let found = locate(&mut tx, tenant, body.number, &body.access_token).await?;
    let ticket: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('number', t.number, 'subject', t.subject, 'status', t.status, \
                'category', c.name, 'created_at', t.created_at, 'updated_at', t.updated_at, \
                'can_reply', t.status <> 'closed') \
           FROM isp.tickets t JOIN isp.ticket_categories c \
             ON c.tenant_id = t.tenant_id AND c.id = t.category_id \
          WHERE t.tenant_id = $1 AND t.id = $2",
    )
    .bind(tenant)
    .bind(found.id)
    .fetch_one(&mut *tx)
    .await?;
    let messages: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('from', CASE author_kind WHEN 'customer' THEN 'you' ELSE 'support' END, \
                'body', body, 'created_at', created_at) \
           FROM isp.ticket_messages \
          WHERE tenant_id = $1 AND ticket_id = $2 AND visibility = 'public' \
          ORDER BY created_at, id LIMIT 500",
    )
    .bind(tenant)
    .bind(found.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "ticket": ticket, "messages": messages })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    number: i64,
    access_token: String,
    message: String,
    idempotency_key: String,
}

pub async fn reply(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<Reply>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let tenant = resolve(&state, &meta, &slug).await?;
    valid_key(&body.idempotency_key)?;
    let message = clean(&body.message, 4000, "the message")?;
    let mut tx = begin(&state, Some(tenant)).await?;
    let mut found = locate(&mut tx, tenant, body.number, &body.access_token).await?;
    // Lock the open ticket. The portal's update policy hides closed tickets, so
    // a ticket closed since the first look is simply not found here.
    let locked: Option<String> = sqlx::query_scalar(
        "SELECT status FROM isp.tickets WHERE tenant_id = $1 AND id = $2 AND status <> 'closed' FOR UPDATE",
    )
    .bind(tenant)
    .bind(found.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(status) = locked else {
        return Err(ApiError::Conflict(
            "this request is closed; please open a new one".into(),
        ));
    };
    found.status = status;
    let keys = Keys::active(&mut tx, &state, tenant).await?;
    let scope = keys.ticket(tenant, found.id)?;
    let key = key_hash(&body.idempotency_key);
    let repeated: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.public_idempotency WHERE tenant_id = $1 AND scope = $2 AND key_hash = $3)",
    )
    .bind(tenant)
    .bind(&scope[..])
    .bind(&key)
    .fetch_one(&mut *tx)
    .await?;
    if repeated {
        tx.commit().await?;
        return Ok((
            StatusCode::OK,
            Json(json!({ "ok": true, "already_sent": true })),
        ));
    }
    let rate_key = mac(&keys.index, &[b"reply", &found.token_hash])?;
    gate(
        &mut tx,
        tenant,
        "reply",
        &rate_key,
        &[(3600, REPLIES_PER_HOUR)],
    )
    .await?;
    let message_id: Uuid = sqlx::query_scalar(
        "INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) \
         VALUES ($1, $2, 'customer', 'public', $3) RETURNING id",
    )
    .bind(tenant)
    .bind(found.id)
    .bind(&message)
    .fetch_one(&mut *tx)
    .await?;
    let next = match found.status.as_str() {
        "resolved" => Some("open"),
        "pending_customer" => Some("in_progress"),
        _ => None,
    };
    sqlx::query(
        "UPDATE isp.tickets SET status = COALESCE($3, status), updated_at = now(), revision = revision + 1 \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(found.id)
    .bind(next)
    .execute(&mut *tx)
    .await?;
    let kind = match next {
        Some("open") => "reopened",
        Some(_) => "status_changed",
        None => "replied",
    };
    sqlx::query(
        "INSERT INTO isp.ticket_events (tenant_id, ticket_id, kind, from_value, to_value) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant)
    .bind(found.id)
    .bind(kind)
    .bind(next.map(|_| found.status.as_str()))
    .bind(next)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.public_idempotency (tenant_id, scope, key_hash, ticket_id, message_id) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant)
    .bind(&scope[..])
    .bind(&key)
    .bind(found.id)
    .bind(message_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("support.ticket.customer_reply", Outcome::Success)
            .tenant(tenant)
            .target("ticket", found.id)
            .ip(meta.ip.as_deref())
            .details(json!({ "reopened": next == Some("open") })),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({ "ok": true }))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recover {
    grant: String,
    number: i64,
}

/// A fresh access token for a ticket of the verified number. The old token
/// stops working.
pub async fn recover(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(body): Json<Recover>,
) -> ApiResult<Json<Value>> {
    let tenant = resolve(&state, &meta, &slug).await?;
    let mut tx = begin(&state, Some(tenant)).await?;
    let grant = load_grant(&mut tx, tenant, &body.grant).await?;
    let ticket: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM isp.tickets t \
           JOIN isp.ticket_requesters r ON r.tenant_id = t.tenant_id AND r.ticket_id = t.id \
          WHERE t.tenant_id = $1 AND t.number = $2 AND r.phone_hmac = $3 \
            AND (t.status <> 'closed' OR t.closed_at > now() - make_interval(days => $4))",
    )
    .bind(tenant)
    .bind(body.number)
    .bind(&grant.phone_hmac)
    .bind(i32::try_from(RECOVERY_DAYS).unwrap_or(30))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    // Two recoveries at once must not leave two live tokens.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1937011373))")
        .bind(format!("{tenant}:{ticket}"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE isp.public_ticket_access SET revoked_at = now() \
         WHERE tenant_id = $1 AND ticket_id = $2 AND revoked_at IS NULL",
    )
    .bind(tenant)
    .bind(ticket)
    .execute(&mut *tx)
    .await?;
    let (access, hash) = new_token();
    sqlx::query("INSERT INTO isp.public_ticket_access (tenant_id, ticket_id, token_hash) VALUES ($1, $2, $3)")
        .bind(tenant)
        .bind(ticket)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("support.ticket.access_recovered", Outcome::Success)
            .tenant(tenant)
            .target("ticket", ticket)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "number": body.number, "access_token": access }),
    ))
}

// ----- retention -----

/// Removes expired security records. The policies allow a delete only when
/// the portal and worker settings are both on and the row is past its
/// retention (codes and grants 24 hours, rate records 48 hours, request keys
/// 7 days, spend records 90 days). Returns the number of rows removed.
pub async fn cleanup(state: &AppState) -> ApiResult<u64> {
    let scope = Scope {
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    sqlx::query("SELECT set_config('app.ticket_portal', 'on', true)")
        .execute(&mut *tx)
        .await?;
    let mut removed = 0;
    for sql in [
        "DELETE FROM isp.public_otp_challenges WHERE created_at < now() - interval '24 hours'",
        "DELETE FROM isp.public_grants WHERE created_at < now() - interval '24 hours'",
        "DELETE FROM isp.public_ticket_access WHERE revoked_at < now() - interval '48 hours'",
        "DELETE FROM isp.public_rate_events WHERE at < now() - interval '48 hours'",
        "DELETE FROM isp.public_idempotency WHERE created_at < now() - interval '7 days'",
        "DELETE FROM isp.public_sms_spend WHERE day < current_date - 90",
    ] {
        removed += sqlx::query(sql).execute(&mut *tx).await?.rows_affected();
    }
    tx.commit().await?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(ip: &str) -> ClientMeta {
        ClientMeta {
            ip: Some(ip.into()),
            user_agent: None,
        }
    }

    #[test]
    fn only_public_addresses_are_reliable_for_rate_limits() {
        for internal in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.9",
            "172.16.5.5",
            "169.254.1.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert_eq!(reliable_source(&meta(internal)), None, "{internal}");
        }
        assert_eq!(
            reliable_source(&meta("41.80.1.9")).as_deref(),
            Some("41.80.1.9")
        );
        assert_eq!(
            reliable_source(&meta("2001:db8:1:2:3:4:5:6")),
            None,
            "documentation range is not a real client"
        );
        assert_eq!(
            reliable_source(&meta("2a00:1450:4001:81b::200e")).as_deref(),
            Some("2a00:1450:4001:81b::/64")
        );
        assert_eq!(
            reliable_source(&ClientMeta {
                ip: None,
                user_agent: None
            }),
            None
        );
    }

    #[test]
    fn customer_text_is_cleaned_and_bounded() {
        assert_eq!(clean("  hello\n\tworld  ", 20, "x").unwrap(), "hello world");
        assert!(clean("   \n ", 20, "x").is_err());
        assert!(clean(&"a".repeat(21), 20, "x").is_err());
        assert_eq!(clean("caf\u{e9}", 20, "x").unwrap(), "caf\u{e9}");
    }

    #[test]
    fn tokens_hash_and_round_trip() {
        let (text, hash) = new_token();
        assert_eq!(token_hash(&text), Some(hash));
        assert_eq!(token_hash("short"), None);
        assert_eq!(token_hash("not base64 !!"), None);
        let (other, _) = new_token();
        assert_ne!(text, other);
    }

    #[test]
    fn codes_are_six_digits_and_keys_are_validated() {
        for _ in 0..50 {
            let code = new_code();
            assert_eq!(code.len(), 6);
            assert!(code.bytes().all(|b| b.is_ascii_digit()));
        }
        assert!(valid_key("abcdefgh").is_ok());
        assert!(valid_key("short").is_err());
        assert!(valid_key("has space in it").is_err());
        assert!(valid_key(&"k".repeat(65)).is_err());
    }
}
