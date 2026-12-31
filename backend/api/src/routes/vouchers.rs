//! Agent vouchers (Phase 7, slice 1). An agent buys a batch of hotspot
//! vouchers from a prepaid float; a customer redeems a code once on the portal
//! and gets a pass. Like a paid order, a redemption is only an access intent:
//! nothing here contacts a router.
//!
//! Codes are generated once, shown once, and never stored. Only a keyed hash is
//! kept, using a per-ISP key held as an encrypted secret, so a leaked database
//! does not yield usable codes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use hmac::{Hmac, Mac};
use isp_domain::Permission;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry, NewLine};
use crate::routes::portal;
use crate::secrets_store;
use crate::state::AppState;

/// 31 characters: no 0/O, 1/I/L. Twelve of them are about 59 bits.
const ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 12;
pub(crate) const KEY_NAME: &str = "vouchers.hmac";
const MAX_BATCH: i64 = 500;
/// Wrong codes one phone may try in ten minutes, and one address.
const FAILS_PER_PHONE: i64 = 5;
const FAILS_PER_IP: i64 = 20;

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

pub(crate) fn random_code() -> String {
    let mut out = String::with_capacity(CODE_LEN);
    let mut byte = [0_u8; 1];
    while out.len() < CODE_LEN {
        OsRng.fill_bytes(&mut byte);
        // 248 = 8 * 31: rejecting the rest keeps every character equally likely.
        if byte[0] < 248 {
            out.push(char::from(ALPHABET[usize::from(byte[0] % 31)]));
        }
    }
    out
}

pub(crate) fn pretty(code: &str) -> String {
    format!("{}-{}-{}", &code[0..4], &code[4..8], &code[8..12])
}

/// Upper case, no dashes or spaces; None when it cannot be a code.
pub(crate) fn normalise_code(input: &str) -> Option<String> {
    let code: String = input
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == CODE_LEN && code.bytes().all(|b| ALPHABET.contains(&b))).then_some(code)
}

pub(crate) fn hash_code(key: &[u8], tenant_id: Uuid, code: &str) -> ApiResult<Vec<u8>> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .map_err(|_| ApiError::Internal("voucher key".into()))?;
    mac.update(tenant_id.as_bytes());
    mac.update(code.as_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}

/// The ISP's voucher key, created on first use. Serialised per ISP so two
/// first batches cannot create two different keys.
pub(crate) async fn key_for_issue(
    conn: &mut PgConnection,
    state: &AppState,
    tenant_id: Uuid,
) -> ApiResult<Vec<u8>> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 7311))")
        .bind(format!("{KEY_NAME}:{tenant_id}"))
        .execute(&mut *conn)
        .await?;
    if let Some(key) = secrets_store::get(conn, &state.config.keyring, tenant_id, KEY_NAME).await? {
        return Ok(key);
    }
    let mut key = [0_u8; 32];
    OsRng.fill_bytes(&mut key);
    secrets_store::put(conn, &state.config.keyring, tenant_id, KEY_NAME, &key).await?;
    Ok(key.to_vec())
}

pub(crate) async fn account_ids(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    codes: &[&str],
) -> ApiResult<Vec<(String, Uuid)>> {
    let wanted: Vec<String> = codes.iter().map(|c| (*c).to_string()).collect();
    let rows: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT code, id FROM isp.accounts WHERE tenant_id = $1 AND code = ANY($2)")
            .bind(tenant_id)
            .bind(&wanted)
            .fetch_all(&mut *conn)
            .await?;
    if rows.len() != codes.len() {
        return Err(ApiError::Internal("the ISP's accounts are missing".into()));
    }
    Ok(rows)
}

pub(crate) fn account(rows: &[(String, Uuid)], code: &str) -> ApiResult<Uuid> {
    rows.iter()
        .find(|(c, _)| c == code)
        .map(|(_, id)| *id)
        .ok_or_else(|| ApiError::Internal("account missing".into()))
}

pub(crate) fn line(account_id: Uuid, debit_minor: i64, credit_minor: i64) -> NewLine {
    NewLine {
        account_id,
        debit_minor,
        credit_minor,
    }
}

// ----- agents (staff) -----

#[derive(Serialize, sqlx::FromRow)]
pub struct AgentView {
    pub id: Uuid,
    pub name: String,
    pub phone: String,
    pub commission_bp: i32,
    pub status: String,
    pub float_minor: i64,
}

const AGENT_SQL: &str = "SELECT a.id, a.name, a.phone, a.commission_bp, a.status, \
        coalesce((SELECT sum(f.amount_minor) FROM isp.agent_float_entries f \
                   WHERE f.tenant_id = a.tenant_id AND f.agent_id = a.id), 0)::bigint AS float_minor \
     FROM isp.agents a";

pub async fn list_agents(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<AgentView>>> {
    let tenant = ctx.require_tenant(Permission::VouchersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, AgentView>(&format!(
        "{AGENT_SQL} WHERE a.tenant_id = $1 ORDER BY a.name LIMIT 500"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct StatementLine {
    pub id: Uuid,
    /// topup, batch, commission or void_refund.
    pub kind: String,
    pub amount_minor: i64,
    /// The balance after this line.
    pub balance_minor: i64,
    pub created_at: time::OffsetDateTime,
}

#[derive(Serialize)]
pub struct AgentStatement {
    pub agent_id: Uuid,
    pub name: String,
    pub float_minor: i64,
    pub topups_minor: i64,
    pub batches_minor: i64,
    pub commission_minor: i64,
    pub refunds_minor: i64,
    pub lines: Vec<StatementLine>,
}

/// An agent's whole float history, newest first, with the running balance on each line and totals by kind.
pub async fn agent_statement(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(agent_id): Path<Uuid>,
) -> ApiResult<Json<AgentStatement>> {
    let tenant = ctx.require_tenant(Permission::VouchersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM isp.agents WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(agent_id)
            .fetch_optional(&mut *tx)
            .await?;
    let name = name.ok_or(ApiError::NotFound)?;
    let totals: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(amount_minor), 0)::bigint, \
                coalesce(sum(amount_minor) FILTER (WHERE kind = 'topup'), 0)::bigint, \
                coalesce(-sum(amount_minor) FILTER (WHERE kind = 'batch'), 0)::bigint, \
                coalesce(sum(amount_minor) FILTER (WHERE kind = 'commission'), 0)::bigint, \
                coalesce(sum(amount_minor) FILTER (WHERE kind = 'void_refund'), 0)::bigint \
           FROM isp.agent_float_entries WHERE tenant_id = $1 AND agent_id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(agent_id)
    .fetch_one(&mut *tx)
    .await?;
    let lines = sqlx::query_as::<_, StatementLine>(
        "SELECT id, kind, amount_minor, balance_minor, created_at FROM ( \
            SELECT f.id, f.kind, f.amount_minor, f.created_at, \
                   sum(f.amount_minor) OVER (ORDER BY f.created_at, f.id)::bigint AS balance_minor \
              FROM isp.agent_float_entries f WHERE f.tenant_id = $1 AND f.agent_id = $2) h \
          ORDER BY created_at DESC, id DESC LIMIT 300",
    )
    .bind(tenant.tenant_id)
    .bind(agent_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(AgentStatement {
        agent_id,
        name,
        float_minor: totals.0,
        topups_minor: totals.1,
        batches_minor: totals.2,
        commission_minor: totals.3,
        refunds_minor: totals.4,
        lines,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewAgent {
    pub name: String,
    #[serde(default)]
    pub phone: String,
    pub commission_bp: i32,
}

pub async fn create_agent(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<NewAgent>,
) -> ApiResult<(StatusCode, Json<AgentView>)> {
    let tenant = ctx.require_tenant(Permission::VouchersManage)?;
    let name = request.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(bad("name must be 1 to 80 characters"));
    }
    if !(0..=5000).contains(&request.commission_bp) {
        return Err(bad("commission must be between 0 and 5000 basis points"));
    }
    if request.phone.chars().count() > 20 {
        return Err(bad("phone is too long"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::VouchersManage,
        false,
    )
    .await?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO isp.agents (tenant_id, name, phone, commission_bp, created_by) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id, name) DO NOTHING RETURNING id",
    )
    .bind(tenant.tenant_id)
    .bind(&name)
    .bind(request.phone.trim())
    .bind(request.commission_bp)
    .bind(ctx.user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or_else(|| ApiError::Conflict("an agent with that name exists".into()))?;
    audit::record(
        &mut tx,
        &AuditEvent::new("vouchers.agent.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("agent", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "commission_bp": request.commission_bp })),
    )
    .await?;
    let view = sqlx::query_as::<_, AgentView>(&format!(
        "{AGENT_SQL} WHERE a.tenant_id = $1 AND a.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopUp {
    pub amount_minor: i64,
    pub method: String,
    #[serde(default)]
    pub reference: String,
    pub idempotency_key: String,
}

/// Locks the agent and returns its status.
pub(crate) async fn lock_agent(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    agent: Uuid,
) -> ApiResult<String> {
    sqlx::query_scalar("SELECT status FROM isp.agents WHERE tenant_id = $1 AND id = $2 FOR UPDATE")
        .bind(tenant_id)
        .bind(agent)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(ApiError::NotFound)
}

pub async fn top_up(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(agent): Path<Uuid>,
    Json(request): Json<TopUp>,
) -> ApiResult<Json<AgentView>> {
    let tenant = ctx.require_tenant(Permission::VouchersManage)?;
    let asset = match request.method.as_str() {
        "cash" => "1010",
        "mpesa" => "1020",
        "bank" => "1030",
        _ => return Err(bad("method must be cash, mpesa or bank")),
    };
    let reference = request.reference.trim().to_string();
    if request.method != "cash" && reference.is_empty() {
        return Err(bad("a reference is required for M-Pesa and bank"));
    }
    if reference.len() > 64 {
        return Err(bad("reference is too long"));
    }
    if !(1..=10_000_000_000).contains(&request.amount_minor) {
        return Err(bad("amount is out of range"));
    }
    let key = request.idempotency_key.trim().to_string();
    if !(8..=64).contains(&key.len()) {
        return Err(bad("idempotency key must be 8 to 64 characters"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::VouchersManage,
        false,
    )
    .await?;
    let status = lock_agent(&mut tx, tenant.tenant_id, agent).await?;
    let existing: Option<(Uuid, i64)> = sqlx::query_as(
        "SELECT agent_id, amount_minor FROM isp.agent_float_entries \
          WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(tenant.tenant_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((same_agent, amount)) = existing {
        if same_agent != agent || amount != request.amount_minor {
            return Err(ApiError::Conflict(
                "that idempotency key was used for a different top-up".into(),
            ));
        }
    } else {
        if status != "active" {
            return Err(ApiError::Conflict("the agent is suspended".into()));
        }
        let entry_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO isp.agent_float_entries \
                 (tenant_id, id, agent_id, kind, amount_minor, reference, idempotency_key, created_by) \
             VALUES ($1, $2, $3, 'topup', $4, $5, $6, $7)",
        )
        .bind(tenant.tenant_id)
        .bind(entry_id)
        .bind(agent)
        .bind(request.amount_minor)
        .bind(&reference)
        .bind(&key)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
        let accounts = account_ids(&mut tx, tenant.tenant_id, &[asset, "2300"]).await?;
        journal::post(
            &mut tx,
            tenant.tenant_id,
            Some(ctx.user_id),
            &NewEntry {
                idempotency_key: format!("agent-topup:{entry_id}"),
                currency: "KES".into(),
                memo: format!("Agent float top-up ({})", request.method),
                lines: vec![
                    line(account(&accounts, asset)?, request.amount_minor, 0),
                    line(account(&accounts, "2300")?, 0, request.amount_minor),
                ],
            },
            None,
        )
        .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("vouchers.float.topup", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("agent", agent)
                .ip(meta.ip.as_deref())
                .details(json!({ "amount_minor": request.amount_minor, "method": request.method })),
        )
        .await?;
    }
    let view = sqlx::query_as::<_, AgentView>(&format!(
        "{AGENT_SQL} WHERE a.tenant_id = $1 AND a.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(view))
}

// ----- batches (staff) -----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBatch {
    pub plan_id: Uuid,
    pub quantity: i64,
    pub expires_in_days: i64,
    pub idempotency_key: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct BatchView {
    pub id: Uuid,
    pub agent_id: Uuid,
    pub plan_name: String,
    pub duration_minutes: i32,
    pub face_minor: i64,
    pub commission_bp: i32,
    pub quantity: i32,
    pub expires_at: String,
    pub issued: i64,
    pub redeemed: i64,
    pub expired: i64,
    pub voided: i64,
}

#[derive(Serialize)]
pub struct IssuedBatch {
    pub batch: BatchView,
    /// Shown this once. They cannot be read back later.
    pub codes: Vec<String>,
}

const BATCH_SQL: &str = "SELECT b.id, b.agent_id, b.plan_name, b.duration_minutes, b.face_minor, \
        b.commission_bp, b.quantity, \
        to_char(b.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS expires_at, \
        (SELECT count(*) FROM isp.vouchers v WHERE v.tenant_id = b.tenant_id AND v.batch_id = b.id \
            AND v.state = 'issued') AS issued, \
        (SELECT count(*) FROM isp.vouchers v WHERE v.tenant_id = b.tenant_id AND v.batch_id = b.id \
            AND v.state = 'redeemed') AS redeemed, \
        (SELECT count(*) FROM isp.vouchers v WHERE v.tenant_id = b.tenant_id AND v.batch_id = b.id \
            AND v.state = 'expired') AS expired, \
        (SELECT count(*) FROM isp.vouchers v WHERE v.tenant_id = b.tenant_id AND v.batch_id = b.id \
            AND v.state = 'voided') AS voided \
     FROM isp.voucher_batches b";

pub async fn create_batch(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(agent): Path<Uuid>,
    Json(request): Json<NewBatch>,
) -> ApiResult<(StatusCode, Json<IssuedBatch>)> {
    let tenant = ctx.require_tenant(Permission::VouchersManage)?;
    if !(1..=MAX_BATCH).contains(&request.quantity) {
        return Err(bad("quantity must be 1 to 500"));
    }
    if !(1..=730).contains(&request.expires_in_days) {
        return Err(bad("expiry must be 1 to 730 days"));
    }
    let key = request.idempotency_key.trim().to_string();
    if !(8..=64).contains(&key.len()) {
        return Err(bad("idempotency key must be 8 to 64 characters"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::VouchersManage,
        false,
    )
    .await?;
    let status = lock_agent(&mut tx, tenant.tenant_id, agent).await?;
    let repeated: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.voucher_batches WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(tenant.tenant_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if repeated.is_some() {
        return Err(ApiError::Conflict(
            "that batch was already created; codes are shown only once".into(),
        ));
    }
    if status != "active" {
        return Err(ApiError::Conflict("the agent is suspended".into()));
    }
    let commission_bp: i32 =
        sqlx::query_scalar("SELECT commission_bp FROM isp.agents WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(agent)
            .fetch_one(&mut *tx)
            .await?;
    let plan: Option<(String, i32, i64, i64, i64)> = sqlx::query_as(
        "SELECT p.name, p.duration_minutes, a.net_minor, a.tax_minor, a.gross_minor \
           FROM isp.service_plans p \
           JOIN isp.service_settings ss ON ss.tenant_id = p.tenant_id AND ss.hotspot_enabled \
          CROSS JOIN LATERAL isp.invoice_amounts(p.price_minor, ss.tax_mode, ss.tax_rate_bp) a \
          WHERE p.tenant_id = $1 AND p.id = $2 AND p.kind = 'hotspot' \
            AND p.retired_at IS NULL AND p.price_minor > 0",
    )
    .bind(tenant.tenant_id)
    .bind(request.plan_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (plan_name, duration, net, tax, face) =
        plan.ok_or_else(|| bad("choose an active hotspot plan"))?;
    let total = face
        .checked_mul(request.quantity)
        .ok_or_else(|| bad("batch value is too large"))?;
    let balance: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(amount_minor), 0)::bigint FROM isp.agent_float_entries \
          WHERE tenant_id = $1 AND agent_id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    if balance < total {
        return Err(ApiError::Conflict(
            "the agent's float is too low for this batch".into(),
        ));
    }
    let hmac_key = key_for_issue(&mut tx, &state, tenant.tenant_id).await?;
    let batch_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.voucher_batches \
             (tenant_id, id, agent_id, plan_id, plan_name, duration_minutes, net_minor, tax_minor, \
              face_minor, commission_bp, quantity, expires_at, idempotency_key, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, \
                 now() + make_interval(days => $12::int), $13, $14)",
    )
    .bind(tenant.tenant_id)
    .bind(batch_id)
    .bind(agent)
    .bind(request.plan_id)
    .bind(&plan_name)
    .bind(duration)
    .bind(net)
    .bind(tax)
    .bind(face)
    .bind(commission_bp)
    .bind(i32::try_from(request.quantity).map_err(|_| bad("quantity"))?)
    .bind(i32::try_from(request.expires_in_days).map_err(|_| bad("expiry"))?)
    .bind(&key)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    let mut codes = Vec::new();
    let mut hashes: Vec<Vec<u8>> = Vec::new();
    let mut last4: Vec<String> = Vec::new();
    while codes.len() < usize::try_from(request.quantity).unwrap_or(0) {
        let code = random_code();
        let hash = hash_code(&hmac_key, tenant.tenant_id, &code)?;
        // Astronomically rare, but a repeat inside one batch would break the insert.
        if hashes.contains(&hash) {
            continue;
        }
        last4.push(code[8..12].to_string());
        hashes.push(hash);
        codes.push(pretty(&code));
    }
    sqlx::query(
        "INSERT INTO isp.vouchers (tenant_id, batch_id, code_hash, last4) \
         SELECT $1, $2, h, l FROM UNNEST($3::bytea[], $4::text[]) AS t(h, l)",
    )
    .bind(tenant.tenant_id)
    .bind(batch_id)
    .bind(&hashes)
    .bind(&last4)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.agent_float_entries \
             (tenant_id, agent_id, kind, amount_minor, reference, idempotency_key, created_by) \
         VALUES ($1, $2, 'batch', $3, $4, $5, $6)",
    )
    .bind(tenant.tenant_id)
    .bind(agent)
    .bind(-total)
    .bind(batch_id.to_string())
    .bind(format!("batch:{batch_id}"))
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    let accounts = account_ids(&mut tx, tenant.tenant_id, &["2300", "2400"]).await?;
    journal::post(
        &mut tx,
        tenant.tenant_id,
        Some(ctx.user_id),
        &NewEntry {
            idempotency_key: format!("voucher-batch:{batch_id}"),
            currency: "KES".into(),
            memo: "Voucher batch issued to agent".into(),
            lines: vec![
                line(account(&accounts, "2300")?, total, 0),
                line(account(&accounts, "2400")?, 0, total),
            ],
        },
        None,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("vouchers.batch.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("voucher_batch", batch_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "agent_id": agent, "plan_id": request.plan_id,
                "quantity": request.quantity, "total_minor": total
            })),
    )
    .await?;
    let batch = sqlx::query_as::<_, BatchView>(&format!(
        "{BATCH_SQL} WHERE b.tenant_id = $1 AND b.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(batch_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(IssuedBatch { batch, codes })))
}

pub async fn list_batches(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(agent): Path<Uuid>,
) -> ApiResult<Json<Vec<BatchView>>> {
    let tenant = ctx.require_tenant(Permission::VouchersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, BatchView>(&format!(
        "{BATCH_SQL} WHERE b.tenant_id = $1 AND b.agent_id = $2 ORDER BY b.created_at DESC LIMIT 200"
    ))
    .bind(tenant.tenant_id)
    .bind(agent)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

/// One voucher of a batch. Codes are stored only as hashes, so the list shows the last four
/// characters and what happened to it. The phone that redeemed it is not shown.
#[derive(Serialize, sqlx::FromRow)]
pub struct BatchVoucher {
    pub id: Uuid,
    pub last4: String,
    pub state: String,
    pub redeemed_at: Option<String>,
}

pub async fn list_batch_vouchers(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path((agent, batch)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Vec<BatchVoucher>>> {
    let tenant = ctx.require_tenant(Permission::VouchersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, BatchVoucher>(
        "SELECT v.id, v.last4, v.state, \
                to_char(v.redeemed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS redeemed_at \
         FROM isp.vouchers v JOIN isp.voucher_batches b \
           ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
         WHERE v.tenant_id = $1 AND b.agent_id = $2 AND v.batch_id = $3 \
         ORDER BY v.created_at, v.id LIMIT 500",
    )
    .bind(tenant.tenant_id)
    .bind(agent)
    .bind(batch)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

// ----- redemption (public) -----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redeem {
    pub code: String,
    pub phone: String,
}

#[derive(Serialize)]
pub struct Redeemed {
    pub plan_name: String,
    pub duration_minutes: i32,
    pub status: &'static str,
}

#[derive(sqlx::FromRow)]
struct VoucherRow {
    id: Uuid,
    state: String,
    expired: bool,
    agent_id: Uuid,
    plan_name: String,
    duration_minutes: i32,
    net_minor: i64,
    tax_minor: i64,
    face_minor: i64,
    commission_bp: i32,
}

fn system(tenant_id: Uuid) -> Scope {
    Scope {
        tenant_id: Some(tenant_id),
        system_worker: true,
        ..Scope::default()
    }
}

/// Every refusal looks the same, so the page cannot be used to learn which
/// codes exist, are used, or have expired.
fn not_valid() -> ApiError {
    bad("this code is not valid")
}

pub async fn redeem(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(request): Json<Redeem>,
) -> ApiResult<Json<Redeemed>> {
    let tenant_id = portal::resolve(&state, &meta, &slug).await?;
    let phone =
        portal::kenyan_mobile(&request.phone).ok_or_else(|| bad("enter a Kenyan mobile number"))?;
    let ip = meta.ip.clone().unwrap_or_default();
    let mut tx = db::begin_scoped(&state.pool, &system(tenant_id)).await?;
    for (column, value, limit) in [
        ("phone", phone.as_str(), FAILS_PER_PHONE),
        ("ip", ip.as_str(), FAILS_PER_IP),
    ] {
        if column == "ip" && value.is_empty() {
            continue;
        }
        let fails: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM isp.voucher_attempts WHERE tenant_id = $1 AND {column} = $2 \
               AND NOT ok AND created_at > now() - interval '10 minutes'"
        ))
        .bind(tenant_id)
        .bind(value)
        .fetch_one(&mut *tx)
        .await?;
        if fails >= limit {
            return Err(ApiError::RateLimited);
        }
    }
    let found = match normalise_code(&request.code) {
        Some(code) => {
            match secrets_store::get(&mut tx, &state.config.keyring, tenant_id, KEY_NAME).await? {
                Some(key) => {
                    let hash = hash_code(&key, tenant_id, &code)?;
                    sqlx::query_as::<_, VoucherRow>(
                        "SELECT v.id, v.state, now() > b.expires_at AS expired, b.agent_id, \
                                b.plan_name, b.duration_minutes, b.net_minor, b.tax_minor, \
                                b.face_minor, b.commission_bp \
                           FROM isp.vouchers v \
                           JOIN isp.voucher_batches b ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
                          WHERE v.tenant_id = $1 AND v.code_hash = $2 FOR UPDATE OF v",
                    )
                    .bind(tenant_id)
                    .bind(hash)
                    .fetch_optional(&mut *tx)
                    .await?
                }
                None => None,
            }
        }
        None => None,
    };
    let usable = found
        .as_ref()
        .filter(|row| row.state == "issued" && !row.expired);
    let Some(row) = usable else {
        sqlx::query(
            "INSERT INTO isp.voucher_attempts (tenant_id, phone, ip, ok) VALUES ($1, $2, $3, false)",
        )
        .bind(tenant_id)
        .bind(&phone)
        .bind((!ip.is_empty()).then_some(&ip))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Err(not_valid());
    };
    sqlx::query(
        "UPDATE isp.vouchers SET state = 'redeemed', redeemed_at = now(), redeemed_phone = $3 \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(row.id)
    .bind(&phone)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.hotspot_passes (tenant_id, voucher_id, phone, duration_minutes) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant_id)
    .bind(row.id)
    .bind(&phone)
    .bind(row.duration_minutes)
    .execute(&mut *tx)
    .await?;
    let commission = (row.face_minor * i64::from(row.commission_bp) + 5000) / 10_000;
    let accounts = account_ids(
        &mut tx,
        tenant_id,
        &["2400", "4100", "2200", "5200", "2300"],
    )
    .await?;
    let mut lines = vec![line(account(&accounts, "2400")?, row.face_minor, 0)];
    if row.net_minor > 0 {
        lines.push(line(account(&accounts, "4100")?, 0, row.net_minor));
    }
    if row.tax_minor > 0 {
        lines.push(line(account(&accounts, "2200")?, 0, row.tax_minor));
    }
    if commission > 0 {
        lines.push(line(account(&accounts, "5200")?, commission, 0));
        lines.push(line(account(&accounts, "2300")?, 0, commission));
        sqlx::query(
            "INSERT INTO isp.agent_float_entries \
                 (tenant_id, agent_id, kind, amount_minor, reference, idempotency_key) \
             VALUES ($1, $2, 'commission', $3, $4, $5)",
        )
        .bind(tenant_id)
        .bind(row.agent_id)
        .bind(commission)
        .bind(row.id.to_string())
        .bind(format!("commission:{}", row.id))
        .execute(&mut *tx)
        .await?;
    }
    journal::post(
        &mut tx,
        tenant_id,
        None,
        &NewEntry {
            idempotency_key: format!("voucher:{}", row.id),
            currency: "KES".into(),
            memo: "Voucher redeemed".into(),
            lines,
        },
        None,
    )
    .await?;
    sqlx::query(
        "INSERT INTO isp.voucher_attempts (tenant_id, phone, ip, ok) VALUES ($1, $2, $3, true)",
    )
    .bind(tenant_id)
    .bind(&phone)
    .bind((!ip.is_empty()).then_some(&ip))
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("vouchers.redeemed", Outcome::Success)
            .tenant(tenant_id)
            .target("voucher", row.id)
            .ip(meta.ip.as_deref())
            .details(json!({ "face_minor": row.face_minor, "commission_minor": commission })),
    )
    .await?;
    crate::sms_notices::notify_pass(
        &mut tx,
        &state,
        tenant_id,
        row.id,
        &phone,
        row.duration_minutes,
    )
    .await;
    let reply = Redeemed {
        plan_name: row.plan_name.clone(),
        duration_minutes: row.duration_minutes,
        status: "redeemed",
    };
    tx.commit().await?;
    Ok(Json(reply))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_only_the_safe_alphabet_and_round_trip() {
        for _ in 0..200 {
            let code = random_code();
            assert_eq!(code.len(), 12);
            assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
            assert_eq!(
                normalise_code(&pretty(&code)).as_deref(),
                Some(code.as_str())
            );
            assert_eq!(
                normalise_code(&pretty(&code).to_lowercase()).as_deref(),
                Some(code.as_str())
            );
        }
        assert_eq!(normalise_code("ABCD-EFGH-IJKL"), None); // I is not in the alphabet
        assert_eq!(normalise_code("short"), None);
    }

    #[test]
    fn the_hash_depends_on_key_isp_and_code() {
        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        let a = hash_code(&[1; 32], t1, "ABCDEFGHJKMN").unwrap();
        assert_ne!(a, hash_code(&[2; 32], t1, "ABCDEFGHJKMN").unwrap());
        assert_ne!(a, hash_code(&[1; 32], t2, "ABCDEFGHJKMN").unwrap());
        assert_ne!(a, hash_code(&[1; 32], t1, "ABCDEFGHJKMP").unwrap());
        assert_eq!(a, hash_code(&[1; 32], t1, "ABCDEFGHJKMN").unwrap());
    }
}
