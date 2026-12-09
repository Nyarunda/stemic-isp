//! Voucher voiding (Phase 7). Unused vouchers of an unexpired batch are taken out
//! of circulation and their face value goes back to the agent's float:
//! Dr 2400 Deferred voucher revenue / Cr 2300 Agent float. No revenue, tax,
//! breakage or commission is touched.
//!
//! One person requests, another approves (a sole-owner ISP may approve its own,
//! recorded as self-approved). Both need MFA in this session. Approving executes
//! in one transaction: the agent row and then the chosen voucher rows are locked
//! (so a simultaneous redemption either wins first or finds the voucher voided),
//! and the refund is computed from the vouchers actually voided.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry};
use crate::routes::vouchers::{
    account, account_ids, hash_code, line, lock_agent, normalise_code, KEY_NAME,
};
use crate::secrets_store;
use crate::state::AppState;

const MAX_VOUCHERS: usize = 500;
const REASONS: [&str; 7] = [
    "wrong_agent",
    "wrong_plan",
    "lost_or_stolen",
    "printing_fault",
    "dispute",
    "agent_ended",
    "other",
];

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn require_mfa(ctx: &AuthContext) -> ApiResult<()> {
    if !ctx.mfa_enabled {
        return Err(ApiError::MfaSetupRequired);
    }
    if !ctx.mfa_verified {
        return Err(ApiError::MfaRequired);
    }
    Ok(())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct VoidView {
    pub id: Uuid,
    pub batch_id: Uuid,
    pub agent_id: Uuid,
    pub mode: String,
    pub requested_count: Option<i32>,
    pub listed: i32,
    pub on_conflict: String,
    pub reason_code: String,
    pub reason_note: String,
    pub decision_note: String,
    pub state: String,
    pub requested_by: Uuid,
    pub decided_by: Option<Uuid>,
    pub self_approved: bool,
    pub voided_count: Option<i32>,
    pub skipped_count: Option<i32>,
    pub refund_minor: Option<i64>,
    pub created_at: String,
    pub decided_at: Option<String>,
}

const VOID_SQL: &str = "SELECT v.id, v.batch_id, v.agent_id, v.mode, v.requested_count, \
        cardinality(v.selected_ids) AS listed, v.on_conflict, v.reason_code, v.reason_note, \
        v.decision_note, v.state, v.requested_by, v.decided_by, v.self_approved, v.voided_count, \
        v.skipped_count, v.refund_minor, \
        to_char(v.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_at, \
        to_char(v.decided_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS decided_at \
     FROM isp.voucher_voids v";

async fn view(conn: &mut PgConnection, tenant: Uuid, id: Uuid) -> ApiResult<VoidView> {
    Ok(
        sqlx::query_as::<_, VoidView>(&format!("{VOID_SQL} WHERE v.tenant_id = $1 AND v.id = $2"))
            .bind(tenant)
            .bind(id)
            .fetch_one(&mut *conn)
            .await?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewVoid {
    /// `all`, `count` or `codes`.
    pub mode: String,
    pub count: Option<i64>,
    pub codes: Option<Vec<String>>,
    /// `skip` or `fail`; defaults to fail for a list of codes, skip otherwise.
    pub on_conflict: Option<String>,
    pub reason_code: String,
    pub reason_note: Option<String>,
    pub idempotency_key: String,
}

pub async fn request_void(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path((agent, batch)): Path<(Uuid, Uuid)>,
    Json(request): Json<NewVoid>,
) -> ApiResult<(StatusCode, Json<VoidView>)> {
    let tenant = ctx.require_tenant(Permission::VouchersVoid)?;
    require_mfa(&ctx)?;
    let key = request.idempotency_key.trim().to_string();
    if !(8..=64).contains(&key.len()) {
        return Err(bad("idempotency key must be 8 to 64 characters"));
    }
    if !REASONS.contains(&request.reason_code.as_str()) {
        return Err(bad("choose a reason"));
    }
    let note = request.reason_note.clone().unwrap_or_default();
    let note = note.trim().to_string();
    if note.chars().count() > 200 {
        return Err(bad("the note can be at most 200 characters"));
    }
    if request.reason_code == "other" && note.is_empty() {
        return Err(bad("add a note for the reason 'other'"));
    }
    // A whole-batch void always skips what was used; a pasted list is all or
    // nothing; a count may do either (skip by default).
    let on_conflict = match (request.mode.as_str(), request.on_conflict.as_deref()) {
        ("all", None | Some("skip")) => "skip",
        ("all", Some(_)) => return Err(bad("a whole-batch void always skips used vouchers")),
        ("codes", None | Some("fail")) => "fail",
        ("codes", Some(_)) => return Err(bad("a list of codes is voided whole or not at all")),
        (_, None | Some("skip")) => "skip",
        (_, Some("fail")) => "fail",
        (_, Some(_)) => return Err(bad("on_conflict must be skip or fail")),
    }
    .to_string();
    let (requested_count, codes) = match request.mode.as_str() {
        "all" => {
            if request.count.is_some() || request.codes.is_some() {
                return Err(bad("an 'all' void takes no count or codes"));
            }
            (None, Vec::new())
        }
        "count" => {
            let count = request.count.ok_or_else(|| bad("give a count"))?;
            if request.codes.is_some() || !(1..=MAX_VOUCHERS as i64).contains(&count) {
                return Err(bad("count must be 1 to 500 and no codes"));
            }
            (
                Some(i32::try_from(count).map_err(|_| bad("count"))?),
                Vec::new(),
            )
        }
        "codes" => {
            let codes = request.codes.clone().unwrap_or_default();
            if request.count.is_some() || codes.is_empty() || codes.len() > MAX_VOUCHERS {
                return Err(bad("give 1 to 500 codes and no count"));
            }
            (None, codes)
        }
        _ => return Err(bad("mode must be all, count or codes")),
    };

    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::VouchersVoid,
        false,
    )
    .await?;
    let mut selected: Vec<Uuid> = Vec::new();
    if !codes.is_empty() {
        let hmac_key =
            secrets_store::get(&mut tx, &state.config.keyring, tenant.tenant_id, KEY_NAME)
                .await?
                .ok_or_else(|| bad("those codes do not belong to this batch"))?;
        let mut hashes: Vec<Vec<u8>> = Vec::new();
        for code in &codes {
            let normal = normalise_code(code)
                .ok_or_else(|| bad("one of the codes is not a voucher code"))?;
            let hash = hash_code(&hmac_key, tenant.tenant_id, &normal)?;
            if !hashes.contains(&hash) {
                hashes.push(hash);
            }
        }
        selected = sqlx::query_scalar(
            "SELECT id FROM isp.vouchers WHERE tenant_id = $1 AND batch_id = $2 \
                AND code_hash = ANY($3) ORDER BY id",
        )
        .bind(tenant.tenant_id)
        .bind(batch)
        .bind(&hashes)
        .fetch_all(&mut *tx)
        .await?;
        if selected.len() != hashes.len() {
            return Err(bad("those codes do not belong to this batch"));
        }
    }
    let earlier: Option<Earlier> = sqlx::query_as(
        "SELECT id, batch_id, agent_id, mode, requested_count, selected_ids, on_conflict, \
                reason_code, reason_note, requested_by \
           FROM isp.voucher_voids WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(tenant.tenant_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(earlier) = earlier {
        let same = earlier.batch_id == batch
            && earlier.agent_id == agent
            && earlier.mode == request.mode
            && earlier.requested_count == requested_count
            && earlier.selected_ids == selected
            && earlier.on_conflict == on_conflict
            && earlier.reason_code == request.reason_code
            && earlier.reason_note == note
            && earlier.requested_by == ctx.user_id;
        if !same {
            return Err(ApiError::Conflict(
                "that idempotency key was used for a different request".into(),
            ));
        }
        let existing = view(&mut tx, tenant.tenant_id, earlier.id).await?;
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(existing)));
    }
    let open: Option<bool> = sqlx::query_scalar(
        "SELECT expires_at > clock_timestamp() FROM isp.voucher_batches \
          WHERE tenant_id = $1 AND id = $2 AND agent_id = $3",
    )
    .bind(tenant.tenant_id)
    .bind(batch)
    .bind(agent)
    .fetch_optional(&mut *tx)
    .await?;
    match open {
        None => return Err(ApiError::NotFound),
        Some(false) => return Err(ApiError::Conflict("the batch has expired".into())),
        Some(true) => {}
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.voucher_voids \
             (tenant_id, id, batch_id, agent_id, mode, requested_count, selected_ids, on_conflict, \
              reason_code, reason_note, requested_by, idempotency_key) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(batch)
    .bind(agent)
    .bind(&request.mode)
    .bind(requested_count)
    .bind(&selected)
    .bind(&on_conflict)
    .bind(&request.reason_code)
    .bind(&note)
    .bind(ctx.user_id)
    .bind(&key)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("vouchers.void.requested", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("voucher_void", id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "batch_id": batch, "agent_id": agent, "mode": request.mode,
                "reason_code": request.reason_code, "on_conflict": on_conflict
            })),
    )
    .await?;
    let created = view(&mut tx, tenant.tenant_id, id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn list_voids(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(agent): Path<Uuid>,
) -> ApiResult<Json<Vec<VoidView>>> {
    let tenant = ctx.require_tenant(Permission::VouchersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, VoidView>(&format!(
        "{VOID_SQL} WHERE v.tenant_id = $1 AND v.agent_id = $2 ORDER BY v.created_at DESC LIMIT 200"
    ))
    .bind(tenant.tenant_id)
    .bind(agent)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(sqlx::FromRow)]
struct Earlier {
    id: Uuid,
    batch_id: Uuid,
    agent_id: Uuid,
    mode: String,
    requested_count: Option<i32>,
    selected_ids: Vec<Uuid>,
    on_conflict: String,
    reason_code: String,
    reason_note: String,
    requested_by: Uuid,
}

#[derive(sqlx::FromRow)]
struct Pending {
    state: String,
    requested_by: Uuid,
    batch_id: Uuid,
    agent_id: Uuid,
    mode: String,
    requested_count: Option<i32>,
    selected_ids: Vec<Uuid>,
    on_conflict: String,
}

/// The request, locked for this decision.
async fn lock_request(conn: &mut PgConnection, tenant: Uuid, id: Uuid) -> ApiResult<Pending> {
    sqlx::query_as::<_, Pending>(
        "SELECT state, requested_by, batch_id, agent_id, mode, requested_count, selected_ids, \
                on_conflict FROM isp.voucher_voids WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)
}

fn system_with_user(scope: Scope) -> Scope {
    Scope {
        system_worker: true,
        ..scope
    }
}

/// A request that can no longer be carried out is rejected and recorded with the
/// reason, not left open. Returns the error to send back.
async fn reject_stale(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    meta: &ClientMeta,
    ctx: &AuthContext,
    tenant_id: Uuid,
    id: Uuid,
    reason: &str,
    message: String,
) -> ApiError {
    let done: ApiResult<()> = async {
        sqlx::query(
            "UPDATE isp.voucher_voids SET state = 'rejected', decided_by = $3, \
                 decided_at = now(), decision_note = $4 WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(ctx.user_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("vouchers.void.rejected", Outcome::Success)
                .tenant(tenant_id)
                .actor(ctx.user_id)
                .target("voucher_void", id)
                .ip(meta.ip.as_deref())
                .details(json!({ "reason": reason })),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    match done {
        Ok(()) => ApiError::Conflict(message),
        Err(error) => error,
    }
}

pub async fn approve_void(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<VoidView>> {
    let tenant = ctx.require_tenant(Permission::VouchersVoidApprove)?;
    require_mfa(&ctx)?;
    let tenant_id = tenant.tenant_id;
    let scope = ctx.tenant_scope(tenant);
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant_id,
        Permission::VouchersVoidApprove,
        false,
    )
    .await?;
    // The checks above ran as the person; the money movement below runs as the
    // system worker, as redemption and expiry do, naming the person as approver.
    db::apply_scope(&mut tx, &system_with_user(scope)).await?;

    let request = lock_request(&mut tx, tenant_id, id).await?;
    if request.state == "executed" {
        let done = view(&mut tx, tenant_id, id).await?;
        tx.commit().await?;
        return Ok(Json(done));
    }
    if request.state != "requested" {
        return Err(ApiError::Conflict(
            "that request was already decided".into(),
        ));
    }
    let self_approved = request.requested_by == ctx.user_id;
    if self_approved {
        if tenant.role_key != "owner" {
            return Err(ApiError::Forbidden);
        }
        let staff: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.memberships WHERE tenant_id = $1 AND status = 'active'",
        )
        .bind(tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        if staff != 1 {
            return Err(ApiError::Forbidden);
        }
    }
    // Lock order: the agent, then the vouchers by id. Redemption locks one voucher.
    lock_agent(&mut tx, tenant_id, request.agent_id).await?;
    let (face, open): (i64, bool) = sqlx::query_as(
        "SELECT face_minor, expires_at > clock_timestamp() FROM isp.voucher_batches \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(request.batch_id)
    .fetch_one(&mut *tx)
    .await?;
    if !open {
        return Err(reject_stale(
            tx,
            &meta,
            &ctx,
            tenant_id,
            id,
            "batch_expired",
            "the batch has expired; the request was rejected".into(),
        )
        .await);
    }
    let rows: Vec<(Uuid, String)> = if request.mode == "codes" {
        sqlx::query_as(
            "SELECT id, state FROM isp.vouchers WHERE tenant_id = $1 AND batch_id = $2 \
                AND id = ANY($3) ORDER BY id FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(request.batch_id)
        .bind(&request.selected_ids)
        .fetch_all(&mut *tx)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, state FROM isp.vouchers WHERE tenant_id = $1 AND batch_id = $2 \
                ORDER BY id FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(request.batch_id)
        .fetch_all(&mut *tx)
        .await?
    };
    let unused: Vec<Uuid> = rows
        .iter()
        .filter(|(_, state)| state == "issued")
        .map(|(id, _)| *id)
        .collect();
    let (chosen, skipped): (Vec<Uuid>, usize) = match request.mode.as_str() {
        "count" => {
            let wanted = usize::try_from(request.requested_count.unwrap_or(0)).unwrap_or(0);
            let taken: Vec<Uuid> = unused.iter().copied().take(wanted).collect();
            let short = wanted.saturating_sub(taken.len());
            (taken, short)
        }
        "codes" => {
            let short = request.selected_ids.len().saturating_sub(unused.len());
            (unused, short)
        }
        _ => {
            // Skipped means used or expired, not earlier voids; they are not visible to the lock.
            let total: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM isp.vouchers WHERE tenant_id = $1 AND batch_id = $2 \
                    AND state IN ('redeemed', 'expired')",
            )
            .bind(tenant_id)
            .bind(request.batch_id)
            .fetch_one(&mut *tx)
            .await?;
            (unused, usize::try_from(total).unwrap_or(0))
        }
    };
    if request.on_conflict == "fail" && skipped > 0 {
        return Err(reject_stale(
            tx,
            &meta,
            &ctx,
            tenant_id,
            id,
            "chosen_vouchers_used",
            format!(
                "{skipped} of the chosen vouchers are no longer unused; nothing was voided and the request was rejected"
            ),
        )
        .await);
    }
    if chosen.is_empty() {
        return Err(reject_stale(
            tx,
            &meta,
            &ctx,
            tenant_id,
            id,
            "nothing_voidable",
            "none of those vouchers can be voided any more; the request was rejected".into(),
        )
        .await);
    }
    let count = i64::try_from(chosen.len()).map_err(|_| ApiError::Internal("count".into()))?;
    let refund = face
        .checked_mul(count)
        .ok_or_else(|| ApiError::Internal("amount".into()))?;
    sqlx::query(
        "INSERT INTO isp.voucher_void_items (tenant_id, void_id, voucher_id) \
         SELECT $1, $2, x FROM UNNEST($3::uuid[]) AS t(x)",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(&chosen)
    .execute(&mut *tx)
    .await?;
    let changed = sqlx::query(
        "UPDATE isp.vouchers SET state = 'voided' \
          WHERE tenant_id = $1 AND id = ANY($2) AND state = 'issued'",
    )
    .bind(tenant_id)
    .bind(&chosen)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if i64::try_from(changed).ok() != Some(count) {
        return Err(ApiError::Internal(
            "voucher state changed under lock".into(),
        ));
    }
    let float_entry: Uuid = sqlx::query_scalar(
        "INSERT INTO isp.agent_float_entries \
             (tenant_id, agent_id, kind, amount_minor, reference, idempotency_key, created_by) \
         VALUES ($1, $2, 'void_refund', $3, $4, $5, $6) RETURNING id",
    )
    .bind(tenant_id)
    .bind(request.agent_id)
    .bind(refund)
    .bind(id.to_string())
    .bind(format!("void:{id}"))
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    let accounts = account_ids(&mut tx, tenant_id, &["2300", "2400"]).await?;
    let posted = journal::post(
        &mut tx,
        tenant_id,
        Some(ctx.user_id),
        &NewEntry {
            idempotency_key: format!("voucher-void:{id}"),
            currency: "KES".into(),
            memo: "Unused vouchers voided, refunded to agent float".into(),
            lines: vec![
                line(account(&accounts, "2400")?, refund, 0),
                line(account(&accounts, "2300")?, 0, refund),
            ],
        },
        None,
    )
    .await?;
    sqlx::query(
        "UPDATE isp.voucher_voids SET state = 'executed', decided_by = $3, self_approved = $4, \
             voided_count = $5, skipped_count = $6, refund_minor = $7, journal_entry_id = $8, \
             float_entry_id = $9, decided_at = now() \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(ctx.user_id)
    .bind(self_approved)
    .bind(i32::try_from(chosen.len()).map_err(|_| ApiError::Internal("count".into()))?)
    .bind(i32::try_from(skipped).map_err(|_| ApiError::Internal("count".into()))?)
    .bind(refund)
    .bind(posted.entry_id)
    .bind(float_entry)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("vouchers.void.executed", Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .target("voucher_void", id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "batch_id": request.batch_id, "agent_id": request.agent_id,
                "voided": count, "skipped": skipped, "refund_minor": refund,
                "self_approved": self_approved, "requested_by": request.requested_by,
                "journal_entry_id": posted.entry_id
            })),
    )
    .await?;
    let done = view(&mut tx, tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(done))
}

/// Reject (an approver) or cancel (the requester) a request that is still open.
async fn close_request(
    state: AppState,
    meta: ClientMeta,
    ctx: AuthContext,
    id: Uuid,
    outcome: &'static str,
) -> ApiResult<Json<VoidView>> {
    let permission = if outcome == "rejected" {
        Permission::VouchersVoidApprove
    } else {
        Permission::VouchersVoid
    };
    let tenant = ctx.require_tenant(permission)?;
    require_mfa(&ctx)?;
    let tenant_id = tenant.tenant_id;
    let scope = ctx.tenant_scope(tenant);
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tenant_id, permission, false).await?;
    db::apply_scope(&mut tx, &system_with_user(scope)).await?;
    let request = lock_request(&mut tx, tenant_id, id).await?;
    if request.state == outcome {
        let done = view(&mut tx, tenant_id, id).await?;
        tx.commit().await?;
        return Ok(Json(done));
    }
    if request.state != "requested" {
        return Err(ApiError::Conflict(
            "that request was already decided".into(),
        ));
    }
    if outcome == "cancelled" && request.requested_by != ctx.user_id {
        return Err(ApiError::Forbidden);
    }
    sqlx::query(
        "UPDATE isp.voucher_voids SET state = $3, decided_by = $4, decided_at = now() \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(outcome)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    let action = if outcome == "rejected" {
        "vouchers.void.rejected"
    } else {
        "vouchers.void.cancelled"
    };
    audit::record(
        &mut tx,
        &AuditEvent::new(action, Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .target("voucher_void", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "batch_id": request.batch_id })),
    )
    .await?;
    let done = view(&mut tx, tenant_id, id).await?;
    tx.commit().await?;
    Ok(Json(done))
}

pub async fn reject_void(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<VoidView>> {
    close_request(state, meta, ctx, id, "rejected").await
}

pub async fn cancel_void(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<VoidView>> {
    close_request(state, meta, ctx, id, "cancelled").await
}
