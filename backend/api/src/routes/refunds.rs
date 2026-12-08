//! Prorated wallet-credit refunds for the unused part of a paid period
//! (Phase 6B-2d).
//!
//! A refund never pays money out. It credits the customer's wallet for the
//! unused whole days of the last effective period, rounded down, takes the
//! revenue (and its tax share) back through the journal, and cuts the period
//! short with a compensating adjustment. One refund per period. Owners may
//! refund any amount; others only up to the ISP's finance limit (enforced by
//! the database). Every refund needs a reason and is audited.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::billing::prorate_refund;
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
use crate::journal::{self, NewEntry, NewLine};
use crate::routes::settlement;
use crate::state::AppState;

#[derive(sqlx::FromRow)]
struct PeriodFacts {
    settlement_id: Uuid,
    customer_id: Uuid,
    subscription_id: Uuid,
    gross_minor: i64,
    tax_minor: i64,
    cut_at: OffsetDateTime,
    voided: bool,
    remaining_days: i64,
    period_days: i64,
}

#[derive(Serialize)]
pub struct RefundPreview {
    pub period_id: Uuid,
    pub days_credited: i64,
    pub credit_minor: i64,
    pub revenue_part_minor: i64,
    pub tax_part_minor: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub effective_at: OffsetDateTime,
    /// True when the period has not started, so all of it is refunded.
    pub voids_period: bool,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct RefundView {
    pub id: Uuid,
    pub period_id: Uuid,
    pub settlement_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub effective_at: OffsetDateTime,
    pub days_credited: i32,
    pub credit_minor: i64,
    pub revenue_part_minor: i64,
    pub tax_part_minor: i64,
    pub reason: String,
    pub requested_by: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const REFUND_FIELDS: &str = "id, period_id, settlement_id, effective_at, days_credited, \
    credit_minor, revenue_part_minor, tax_part_minor, reason, requested_by, created_at";

async fn period_facts(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    period_id: Uuid,
) -> ApiResult<PeriodFacts> {
    sqlx::query_as::<_, PeriodFacts>(
        "WITH t AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings \
                                      WHERE tenant_id = $1), 'Africa/Nairobi') AS tz) \
         SELECT p.settlement_id, s.customer_id, p.subscription_id, s.gross_minor, s.tax_minor, \
                CASE WHEN now() <= p.starts_at THEN p.starts_at ELSE now() END AS cut_at, \
                (now() <= p.starts_at) AS voided, \
                greatest(0, least( \
                    ((p.ends_at AT TIME ZONE t.tz)::date - (p.starts_at AT TIME ZONE t.tz)::date), \
                    floor(extract(epoch FROM (p.ends_at - \
                        (CASE WHEN now() <= p.starts_at THEN p.starts_at ELSE now() END))) / 86400) \
                ))::bigint AS remaining_days, \
                ((p.ends_at AT TIME ZONE t.tz)::date - (p.starts_at AT TIME ZONE t.tz)::date)::bigint \
                    AS period_days \
           FROM isp.subscription_periods p \
           JOIN isp.invoice_settlements s ON s.tenant_id = p.tenant_id AND s.id = p.settlement_id \
          CROSS JOIN t \
          WHERE p.tenant_id = $1 AND p.id = $2",
    )
    .bind(tenant_id)
    .bind(period_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)
}

fn explain(error: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &error {
        match db.code().as_deref() {
            Some("42501") => {
                return ApiError::BadRequest("this refund needs an owner".into());
            }
            Some("23514") => return ApiError::BadRequest(db.message().to_string()),
            Some("23505") => {
                return ApiError::Conflict("this period was already refunded".into());
            }
            _ => {}
        }
    }
    ApiError::from(error)
}

fn compute(facts: &PeriodFacts) -> ApiResult<isp_domain::billing::Refund> {
    if facts.remaining_days < 1 {
        return Err(ApiError::BadRequest(
            "this period has no unused whole days to refund".into(),
        ));
    }
    prorate_refund(
        facts.gross_minor,
        facts.tax_minor,
        0,
        facts.remaining_days,
        facts.period_days,
    )
    .map_err(|_| ApiError::BadRequest("the refund could not be computed".into()))
}

/// What a refund of this period would credit right now. Changes nothing.
pub async fn preview(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(period_id): Path<Uuid>,
) -> ApiResult<Json<RefundPreview>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let facts = period_facts(&mut tx, tenant.tenant_id, period_id).await?;
    let refund = compute(&facts)?;
    tx.commit().await?;
    Ok(Json(RefundPreview {
        period_id,
        days_credited: facts.remaining_days,
        credit_minor: refund.credit_minor,
        revenue_part_minor: refund.net_part_minor,
        tax_part_minor: refund.tax_part_minor,
        effective_at: facts.cut_at,
        voids_period: facts.voided,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefundRequest {
    pub reason: String,
    pub idempotency_key: String,
}

pub async fn refund_period(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(period_id): Path<Uuid>,
    Json(request): Json<RefundRequest>,
) -> ApiResult<(StatusCode, Json<RefundView>)> {
    let tenant = ctx.require_tenant(Permission::PaymentsRefund)?;
    let reason = request.reason.trim().to_string();
    let reason_len = reason.chars().count();
    if !(3..=500).contains(&reason_len) || reason.chars().any(|c| c.is_control() && c != '\n') {
        return Err(ApiError::BadRequest(
            "a reason of 3 to 500 characters is required".into(),
        ));
    }
    let key = request.idempotency_key.trim().to_string();
    if key.is_empty() || key.len() > 200 || key.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "idempotency_key must be 1 to 200 printable characters".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::PaymentsRefund,
        false,
    )
    .await?;
    let facts = period_facts(&mut tx, tenant.tenant_id, period_id).await?;

    // Wallet first, like every other money movement of this customer.
    sqlx::query_scalar::<_, i64>(
        "SELECT balance_minor FROM isp.wallets \
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(facts.customer_id)
    .fetch_one(&mut *tx)
    .await?;

    // A repeat of the same request returns the original refund.
    let existing = sqlx::query_as::<_, RefundView>(&format!(
        "SELECT {REFUND_FIELDS} FROM isp.period_refunds \
         WHERE tenant_id = $1 AND (period_id = $2 OR idempotency_key = $3)"
    ))
    .bind(tenant.tenant_id)
    .bind(period_id)
    .bind(&key)
    .fetch_all(&mut *tx)
    .await?;
    if !existing.is_empty() {
        tx.rollback().await?;
        let same = existing.len() == 1
            && existing
                .iter()
                .all(|r| r.period_id == period_id && r.reason == reason);
        if same {
            if let Some(found) = existing.into_iter().next() {
                return Ok((StatusCode::OK, Json(found)));
            }
        }
        return Err(ApiError::Conflict(
            "this period was already refunded, or the key was used for another request".into(),
        ));
    }

    let refund = compute(&facts)?;
    let accounts: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT code, id FROM isp.accounts WHERE tenant_id = $1 \
         AND code IN ('2100', '2200', '4100')",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    let account = |code: &str| {
        accounts
            .iter()
            .find(|(c, _)| c == code)
            .map(|(_, id)| *id)
            .ok_or_else(|| ApiError::Internal("billing account missing".into()))
    };
    let refund_id = Uuid::new_v4();
    // Revenue and its tax share go back out; the wallet is credited.
    let mut lines = vec![NewLine {
        account_id: account("2100")?,
        debit_minor: 0,
        credit_minor: refund.credit_minor,
    }];
    if refund.net_part_minor > 0 {
        lines.push(NewLine {
            account_id: account("4100")?,
            debit_minor: refund.net_part_minor,
            credit_minor: 0,
        });
    }
    if refund.tax_part_minor > 0 {
        lines.push(NewLine {
            account_id: account("2200")?,
            debit_minor: refund.tax_part_minor,
            credit_minor: 0,
        });
    }
    let posted = journal::post(
        &mut tx,
        tenant.tenant_id,
        Some(ctx.user_id),
        &NewEntry {
            idempotency_key: format!("refund:{refund_id}"),
            currency: "KES".into(),
            memo: "Prorated refund to wallet".into(),
            lines,
        },
        None,
    )
    .await?;
    // The database fixes the request fingerprint and enforces the rules: last
    // period only, nothing from an ended period, the finance limit.
    let created = sqlx::query_as::<_, RefundView>(&format!(
        "INSERT INTO isp.period_refunds (tenant_id, id, period_id, settlement_id, customer_id, \
             effective_at, days_credited, credit_minor, revenue_part_minor, tax_part_minor, \
             reason, requested_by, idempotency_key, request_fingerprint, journal_entry_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
             decode(repeat('00', 32), 'hex'), $14) \
         RETURNING {REFUND_FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(refund_id)
    .bind(period_id)
    .bind(facts.settlement_id)
    .bind(facts.customer_id)
    .bind(facts.cut_at)
    .bind(i32::try_from(facts.remaining_days).unwrap_or(i32::MAX))
    .bind(refund.credit_minor)
    .bind(refund.net_part_minor)
    .bind(refund.tax_part_minor)
    .bind(&reason)
    .bind(ctx.user_id)
    .bind(&key)
    .bind(posted.entry_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(explain)?;
    sqlx::query(
        "INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, \
             balance_after_minor, wallet_revision, refund_id) \
         VALUES ($1, $2, 'refund', $3, 0, 1, $4)",
    )
    .bind(tenant.tenant_id)
    .bind(facts.customer_id)
    .bind(refund.credit_minor)
    .bind(refund_id)
    .execute(&mut *tx)
    .await
    .map_err(explain)?;
    // The period is cut at the same moment: voided if it had not started.
    sqlx::query(
        "INSERT INTO isp.period_adjustments (tenant_id, period_id, subscription_id, kind, \
             effective_at, refund_id) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant.tenant_id)
    .bind(period_id)
    .bind(facts.subscription_id)
    .bind(if facts.voided { "voided" } else { "truncated" })
    .bind(facts.cut_at)
    .bind(refund_id)
    .execute(&mut *tx)
    .await
    .map_err(explain)?;
    settlement::settle_customer(
        &mut tx,
        tenant.tenant_id,
        facts.customer_id,
        Some(ctx.user_id),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("payments.refund", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("period_refund", refund_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "period_id": period_id,
                "credit_minor": refund.credit_minor,
                "days_credited": facts.remaining_days,
            })),
    )
    .await?;
    tx.commit().await.map_err(explain)?;
    Ok((StatusCode::CREATED, Json(created)))
}
