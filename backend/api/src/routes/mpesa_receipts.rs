//! Staff queue for M-Pesa receipts (Phase 6C, slice 2, part A).
//!
//! Viewing needs `billing.read`. Assigning, holding, releasing and dismissing
//! need `payments.record`. Verifying by hand and resolving conflicts need
//! `payments.verify`, which only the owner has by default. Every action is
//! audited, needs a written reason, and never edits a receipt's identity.
//! Nothing here contacts Safaricom or receives a callback.

use axum::extract::{Path, Query, State};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::mpesa_receipts::{self as receipts, Actor, Allocated, Reconciliation};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct ReceiptView {
    pub id: Uuid,
    pub environment: String,
    pub shortcode: String,
    pub trans_id: String,
    #[serde(with = "time::serde::rfc3339")]
    pub trans_time: OffsetDateTime,
    pub amount_minor: i64,
    pub bill_ref: Option<String>,
    pub verification: String,
    pub verified_via: Option<String>,
    pub verified_by: Option<Uuid>,
    pub verification_reason: Option<String>,
    pub evidence_ref: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub verified_at: Option<OffsetDateTime>,
    pub allocation: String,
    pub hold_reason: Option<String>,
    pub assigned_by: Option<Uuid>,
    pub allocation_reason: Option<String>,
    pub customer_id: Option<Uuid>,
    pub payment_id: Option<Uuid>,
    pub simulated_customer_id: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub matched_at: Option<OffsetDateTime>,
    pub attempts: i32,
    pub last_error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub next_attempt_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const VIEW_FIELDS: &str = "id, environment, shortcode, trans_id, trans_time, amount_minor, \
    bill_ref, verification, verified_via, verified_by, verification_reason, evidence_ref, verified_at, \
    allocation, hold_reason, assigned_by, allocation_reason, customer_id, payment_id, \
    simulated_customer_id, matched_at, attempts, last_error, next_attempt_at, created_at";

#[derive(Deserialize)]
pub struct ListQuery {
    /// One of: pending, failed, unmatched, held, matched, dismissed.
    pub state: Option<String>,
    /// Keyset cursor: the id of the last receipt of the previous page.
    pub before: Option<Uuid>,
    pub limit: Option<i64>,
}

pub async fn list_receipts(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<ReceiptView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let (allocation, verification) = match query.state.as_deref() {
        None | Some("") => (None, None),
        Some(s @ ("unmatched" | "held" | "matched" | "dismissed")) => (Some(s), None),
        Some(s @ ("pending" | "failed")) => (None, Some(s)),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "state must be pending, failed, unmatched, held, matched or dismissed".into(),
            ))
        }
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, ReceiptView>(&format!(
        "SELECT {VIEW_FIELDS} FROM isp.mpesa_receipts \
          WHERE tenant_id = $1 AND ($2::text IS NULL OR allocation = $2) \
            AND ($3::text IS NULL OR verification = $3) \
            AND ($4::uuid IS NULL OR (created_at, id) < \
                 (SELECT created_at, id FROM isp.mpesa_receipts WHERE tenant_id = $1 AND id = $4)) \
          ORDER BY created_at DESC, id DESC LIMIT $5"
    ))
    .bind(tenant.tenant_id)
    .bind(allocation)
    .bind(verification)
    .bind(query.before)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct TrailLine {
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
    pub action: String,
    pub outcome: String,
    pub actor_user_id: Option<Uuid>,
}

#[derive(Serialize)]
pub struct ReceiptDetail {
    pub receipt: ReceiptView,
    pub trail: Vec<TrailLine>,
}

pub async fn get_receipt(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ReceiptDetail>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let receipt = sqlx::query_as::<_, ReceiptView>(&format!(
        "SELECT {VIEW_FIELDS} FROM isp.mpesa_receipts WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let trail = sqlx::query_as::<_, TrailLine>(
        "SELECT occurred_at, action, outcome, actor_user_id FROM isp.audit_log \
          WHERE tenant_id = $1 AND target_type = 'mpesa_receipt' AND target_id = $2 \
          ORDER BY occurred_at, id",
    )
    .bind(tenant.tenant_id)
    .bind(id.to_string())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(ReceiptDetail { receipt, trail }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest {
    pub evidence: String,
    pub reason: String,
}

#[derive(Serialize)]
pub struct Done {
    pub ok: bool,
}

pub async fn verify_receipt(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<VerifyRequest>,
) -> ApiResult<Json<Done>> {
    let tenant = ctx.require_tenant(Permission::PaymentsVerify)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsVerify,
        false,
    )
    .await?;
    receipts::staff_verify(
        &mut tx,
        tenant.tenant_id,
        id,
        ctx.user_id,
        &request.evidence,
        &request.reason,
        meta.ip.as_deref(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(Done { ok: true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignRequest {
    pub customer_id: Uuid,
    pub reason: String,
}

#[derive(Serialize)]
pub struct Assigned {
    pub payment_id: Uuid,
    pub customer_id: Uuid,
    /// True when the receipt was already allocated to this customer.
    pub already: bool,
}

pub async fn assign_receipt(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<AssignRequest>,
) -> ApiResult<Json<Assigned>> {
    let tenant = ctx.require_tenant(Permission::PaymentsRecord)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsRecord,
        false,
    )
    .await?;
    let outcome = receipts::allocate(
        &mut tx,
        &state,
        tenant.tenant_id,
        id,
        request.customer_id,
        Actor {
            user_id: Some(ctx.user_id),
            ip: meta.ip.as_deref(),
        },
        Some(&request.reason),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(match outcome {
        Allocated::Matched {
            payment_id,
            customer_id,
        } => Assigned {
            payment_id,
            customer_id,
            already: false,
        },
        Allocated::AlreadyMatched {
            payment_id,
            customer_id,
        } => Assigned {
            payment_id,
            customer_id,
            already: true,
        },
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReasonRequest {
    pub reason: String,
}

#[derive(Clone, Copy)]
enum QueueAction {
    Hold,
    Release,
    Dismiss,
}

async fn queue_action(
    state: AppState,
    meta: ClientMeta,
    ctx: AuthContext,
    id: Uuid,
    request: ReasonRequest,
    action: QueueAction,
) -> ApiResult<Json<Done>> {
    let tenant = ctx.require_tenant(Permission::PaymentsRecord)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsRecord,
        false,
    )
    .await?;
    let actor = Actor {
        user_id: Some(ctx.user_id),
        ip: meta.ip.as_deref(),
    };
    match action {
        QueueAction::Hold => {
            receipts::hold(&mut tx, tenant.tenant_id, id, actor, &request.reason).await?
        }
        QueueAction::Release => {
            receipts::release(&mut tx, tenant.tenant_id, id, actor, &request.reason).await?
        }
        QueueAction::Dismiss => {
            receipts::dismiss(&mut tx, tenant.tenant_id, id, actor, &request.reason).await?
        }
    }
    tx.commit().await?;
    Ok(Json(Done { ok: true }))
}

pub async fn hold_receipt(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<ReasonRequest>,
) -> ApiResult<Json<Done>> {
    queue_action(state, meta, ctx, id, request, QueueAction::Hold).await
}

pub async fn release_receipt(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<ReasonRequest>,
) -> ApiResult<Json<Done>> {
    queue_action(state, meta, ctx, id, request, QueueAction::Release).await
}

pub async fn dismiss_receipt(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<ReasonRequest>,
) -> ApiResult<Json<Done>> {
    queue_action(state, meta, ctx, id, request, QueueAction::Dismiss).await
}

#[derive(Serialize, sqlx::FromRow)]
pub struct ConflictView {
    pub id: Uuid,
    pub environment: String,
    pub trans_id: String,
    pub receipt_id: Uuid,
    pub incoming_shortcode: String,
    pub incoming_amount_minor: i64,
    pub incoming_bill_ref: Option<String>,
    pub seen_count: i32,
    pub state: String,
    #[serde(with = "time::serde::rfc3339")]
    pub first_seen_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: OffsetDateTime,
}

pub async fn list_conflicts(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<ConflictView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, ConflictView>(
        "SELECT id, environment, trans_id, receipt_id, incoming_shortcode, \
                incoming_amount_minor, incoming_bill_ref, seen_count, state, first_seen_at, \
                last_seen_at \
           FROM isp.mpesa_receipt_conflicts WHERE tenant_id = $1 \
          ORDER BY first_seen_at DESC, id DESC LIMIT 200",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn resolve_conflict(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<ReasonRequest>,
) -> ApiResult<Json<Done>> {
    let tenant = ctx.require_tenant(Permission::PaymentsVerify)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsVerify,
        false,
    )
    .await?;
    receipts::resolve_conflict(
        &mut tx,
        tenant.tenant_id,
        id,
        ctx.user_id,
        &request.reason,
        meta.ip.as_deref(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(Done { ok: true }))
}

#[derive(Deserialize)]
pub struct ReconciliationQuery {
    /// RFC 3339, for example 2026-12-01T00:00:00Z. Default: 30 days ago.
    pub from: Option<String>,
    /// RFC 3339, exclusive. Default: tomorrow.
    pub to: Option<String>,
}

fn parse_time(value: Option<&str>, default: OffsetDateTime) -> ApiResult<OffsetDateTime> {
    match value {
        None | Some("") => Ok(default),
        Some(text) => OffsetDateTime::parse(text, &Rfc3339).map_err(|_| {
            ApiError::BadRequest("times are RFC 3339, like 2026-12-01T00:00:00Z".into())
        }),
    }
}

pub async fn get_reconciliation(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ReconciliationQuery>,
) -> ApiResult<Json<Reconciliation>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let now = OffsetDateTime::now_utc();
    let from = parse_time(query.from.as_deref(), now - Duration::days(30))?;
    let to = parse_time(query.to.as_deref(), now + Duration::days(1))?;
    if to <= from || to - from > Duration::days(400) {
        return Err(ApiError::BadRequest(
            "the period must be positive and at most 400 days".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let summary = receipts::reconciliation(&mut tx, tenant.tenant_id, from, to).await?;
    tx.commit().await?;
    Ok(Json(summary))
}
