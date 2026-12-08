//! Reversing a payment (Phase 6B-2c).
//!
//! A reversal never edits history. It adds compensating records: the payment
//! entry is mirrored in the journal, the wallet is debited by a reversal
//! movement, and if the wallet cannot cover the payment, later settlements
//! are unwound newest first until it can. An unwound settlement is reversed
//! for what it still holds (its gross less any refund), its access period is
//! voided or truncated, and the invoice becomes open again, so it can be
//! settled once more under a new settlement id. Separation of duties (nobody
//! reverses a payment they recorded unless they are an active owner) is
//! enforced by the database from the stored recorder.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::billing::plan_reversal;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReversePayment {
    pub reason: String,
    pub idempotency_key: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct ReversalView {
    pub id: Uuid,
    pub payment_id: Uuid,
    pub reason: String,
    pub reversed_by: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// How many later settlements had to be unwound to cover the debit.
    #[sqlx(default)]
    pub unwound_settlements: i64,
}

#[derive(sqlx::FromRow)]
struct PaymentRow {
    customer_id: Uuid,
    amount_minor: i64,
    journal_entry_id: Uuid,
}

#[derive(sqlx::FromRow)]
struct LaterSettlement {
    id: Uuid,
    journal_entry_id: Uuid,
    movement_id: Uuid,
    remaining_gross: i64,
    remaining_net: i64,
    remaining_tax: i64,
}

fn explain(error: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &error {
        match db.code().as_deref() {
            Some("42501") => {
                return ApiError::BadRequest(
                    "only an owner may reverse a payment they recorded".into(),
                )
            }
            Some("23514") => return ApiError::BadRequest(db.message().to_string()),
            Some("23505") => return ApiError::Conflict("that payment is already reversed".into()),
            _ => {}
        }
    }
    ApiError::from(error)
}

pub async fn reverse_payment(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(payment_id): Path<Uuid>,
    Json(request): Json<ReversePayment>,
) -> ApiResult<(StatusCode, Json<ReversalView>)> {
    let tenant = ctx.require_tenant(Permission::PaymentsReverse)?;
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
        Permission::PaymentsReverse,
        false,
    )
    .await?;
    let payment = sqlx::query_as::<_, PaymentRow>(
        "SELECT customer_id, amount_minor, journal_entry_id FROM isp.payments \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(payment_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;

    // Every money movement of the customer serialises on the wallet row.
    let balance: i64 = sqlx::query_scalar(
        "SELECT balance_minor FROM isp.wallets \
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(payment.customer_id)
    .fetch_one(&mut *tx)
    .await?;

    // A repeat of the same request returns the original; anything else that
    // uses this payment or key is refused.
    let existing = sqlx::query_as::<_, ReversalView>(
        "SELECT id, payment_id, reason, reversed_by, created_at, \
                (SELECT count(*) FROM isp.settlement_reversals s \
                  WHERE s.tenant_id = r.tenant_id AND s.payment_reversal_id = r.id) \
                  AS unwound_settlements \
           FROM isp.payment_reversals r \
          WHERE tenant_id = $1 AND (payment_id = $2 OR idempotency_key = $3)",
    )
    .bind(tenant.tenant_id)
    .bind(payment_id)
    .bind(&key)
    .fetch_all(&mut *tx)
    .await?;
    if !existing.is_empty() {
        tx.rollback().await?;
        let same = existing.len() == 1
            && existing
                .iter()
                .all(|r| r.payment_id == payment_id && r.reason == reason);
        if same {
            if let Some(found) = existing.into_iter().next() {
                return Ok((StatusCode::OK, Json(found)));
            }
        }
        return Err(ApiError::Conflict(
            "that payment is already reversed, or the key was used for another request".into(),
        ));
    }

    let payment_movement: (Uuid, i64) = sqlx::query_as(
        "SELECT id, wallet_revision FROM isp.wallet_movements \
         WHERE tenant_id = $1 AND payment_id = $2 AND kind = 'payment'",
    )
    .bind(tenant.tenant_id)
    .bind(payment_id)
    .fetch_one(&mut *tx)
    .await?;

    // Settlements made after this payment arrived, newest first, with what
    // each still holds after any refund of its period.
    let later = sqlx::query_as::<_, LaterSettlement>(
        "SELECT s.id, s.journal_entry_id, m.id AS movement_id, \
                s.gross_minor - coalesce(f.credit_minor, 0) AS remaining_gross, \
                s.net_minor - coalesce(f.revenue_part_minor, 0) AS remaining_net, \
                s.tax_minor - coalesce(f.tax_part_minor, 0) AS remaining_tax \
           FROM isp.invoice_settlements s \
           JOIN isp.wallet_movements m ON m.tenant_id = s.tenant_id \
                AND m.settlement_id = s.id AND m.kind = 'invoice_settlement' \
           LEFT JOIN isp.period_refunds f ON f.tenant_id = s.tenant_id AND f.settlement_id = s.id \
          WHERE s.tenant_id = $1 AND s.customer_id = $2 AND m.wallet_revision > $3 \
            AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                             WHERE r.tenant_id = s.tenant_id AND r.settlement_id = s.id) \
          ORDER BY m.wallet_revision DESC",
    )
    .bind(tenant.tenant_id)
    .bind(payment.customer_id)
    .bind(payment_movement.1)
    .fetch_all(&mut *tx)
    .await?;
    let remaining: Vec<i64> = later.iter().map(|s| s.remaining_gross).collect();
    let unwind_count = plan_reversal(balance, payment.amount_minor, &remaining).map_err(|_| {
        ApiError::Conflict(
            "the wallet cannot cover this reversal even after unwinding later settlements; \
             adjust or refund first"
                .into(),
        )
    })?;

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
    let (wallets, tax_payable, revenue) = (account("2100")?, account("2200")?, account("4100")?);

    // The reversal row comes first: unwound settlements point at it. The
    // journal mirror of the payment is posted before it, and the wallet debit
    // is last, after the unwinding has put enough money back.
    let payment_reversal = journal::reverse(
        &mut tx,
        tenant.tenant_id,
        Some(ctx.user_id),
        payment.journal_entry_id,
        Some("Payment reversed".into()),
    )
    .await?;
    let reversal_id = Uuid::new_v4();
    let created_at: OffsetDateTime = sqlx::query_scalar(
        "INSERT INTO isp.payment_reversals (tenant_id, id, payment_id, customer_id, reason, \
             reversed_by, idempotency_key, request_fingerprint, journal_entry_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, decode(repeat('00', 32), 'hex'), $8) \
         RETURNING created_at",
    )
    .bind(tenant.tenant_id)
    .bind(reversal_id)
    .bind(payment_id)
    .bind(payment.customer_id)
    .bind(&reason)
    .bind(ctx.user_id)
    .bind(&key)
    .bind(payment_reversal.entry_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(explain)?;

    for settlement in later.iter().take(unwind_count) {
        let settlement_reversal_id = Uuid::new_v4();
        // Nothing to unwind in money when a refund already returned it all.
        let journal_entry = if settlement.remaining_gross > 0 {
            let mut lines = vec![NewLine {
                account_id: wallets,
                debit_minor: 0,
                credit_minor: settlement.remaining_gross,
            }];
            if settlement.remaining_net > 0 {
                lines.push(NewLine {
                    account_id: revenue,
                    debit_minor: settlement.remaining_net,
                    credit_minor: 0,
                });
            }
            if settlement.remaining_tax > 0 {
                lines.push(NewLine {
                    account_id: tax_payable,
                    debit_minor: settlement.remaining_tax,
                    credit_minor: 0,
                });
            }
            let posted = journal::post(
                &mut tx,
                tenant.tenant_id,
                Some(ctx.user_id),
                &NewEntry {
                    idempotency_key: format!("reversal:settlement:{settlement_reversal_id}"),
                    currency: "KES".into(),
                    memo: "Settlement unwound by payment reversal".into(),
                    lines,
                },
                Some(settlement.journal_entry_id),
            )
            .await?;
            Some(posted.entry_id)
        } else {
            None
        };
        sqlx::query(
            "INSERT INTO isp.settlement_reversals (tenant_id, id, settlement_id, \
                 payment_reversal_id, customer_id, unwound_gross_minor, unwound_net_minor, \
                 unwound_tax_minor, journal_entry_id) \
             VALUES ($1, $2, $3, $4, $5, 0, 0, 0, $6)",
        )
        .bind(tenant.tenant_id)
        .bind(settlement_reversal_id)
        .bind(settlement.id)
        .bind(reversal_id)
        .bind(payment.customer_id)
        .bind(journal_entry)
        .execute(&mut *tx)
        .await
        .map_err(explain)?;
        if settlement.remaining_gross > 0 {
            sqlx::query(
                "INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, \
                     balance_after_minor, wallet_revision, settlement_reversal_id, \
                     compensates_movement_id) \
                 VALUES ($1, $2, 'reversal', $3, 0, 1, $4, $5)",
            )
            .bind(tenant.tenant_id)
            .bind(payment.customer_id)
            .bind(settlement.remaining_gross)
            .bind(settlement_reversal_id)
            .bind(settlement.movement_id)
            .execute(&mut *tx)
            .await
            .map_err(explain)?;
        }
        adjust_period(
            &mut tx,
            tenant.tenant_id,
            settlement.id,
            settlement_reversal_id,
        )
        .await?;
    }

    sqlx::query(
        "INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, \
             balance_after_minor, wallet_revision, payment_reversal_id, compensates_movement_id) \
         VALUES ($1, $2, 'reversal', $3, 0, 1, $4, $5)",
    )
    .bind(tenant.tenant_id)
    .bind(payment.customer_id)
    .bind(-payment.amount_minor)
    .bind(reversal_id)
    .bind(payment_movement.0)
    .execute(&mut *tx)
    .await
    .map_err(explain)?;

    // Any money left may pay the reopened invoices again, as a new attempt.
    settlement::settle_customer(
        &mut tx,
        tenant.tenant_id,
        payment.customer_id,
        Some(ctx.user_id),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("payments.reverse", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("payment", payment_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "customer_id": payment.customer_id,
                "amount_minor": payment.amount_minor,
                "unwound_settlements": unwind_count,
            })),
    )
    .await?;
    tx.commit().await.map_err(explain)?;
    Ok((
        StatusCode::CREATED,
        Json(ReversalView {
            id: reversal_id,
            payment_id,
            reason,
            reversed_by: ctx.user_id,
            created_at,
            unwound_settlements: i64::try_from(unwind_count).unwrap_or(0),
        }),
    ))
}

/// Takes back the access a reversed settlement paid for: a period that has
/// not started is voided, one in progress is cut at this moment, one that has
/// already ended stays as it was (the time was used).
async fn adjust_period(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    settlement_id: Uuid,
    settlement_reversal_id: Uuid,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO isp.period_adjustments (tenant_id, period_id, subscription_id, kind, \
             effective_at, settlement_reversal_id) \
         SELECT p.tenant_id, p.id, p.subscription_id, \
                CASE WHEN now() <= p.starts_at THEN 'voided' ELSE 'truncated' END, \
                CASE WHEN now() <= p.starts_at THEN p.starts_at ELSE now() END, $3 \
           FROM isp.subscription_periods p \
          WHERE p.tenant_id = $1 AND p.settlement_id = $2 AND now() < p.ends_at \
            AND NOT EXISTS (SELECT 1 FROM isp.period_adjustments a \
                             WHERE a.tenant_id = p.tenant_id AND a.period_id = p.id)",
    )
    .bind(tenant_id)
    .bind(settlement_id)
    .bind(settlement_reversal_id)
    .execute(&mut *conn)
    .await
    .map_err(explain)?;
    Ok(())
}
