//! Paying invoices from the wallet and the access periods that follow
//! (Phase 6B-2b).
//!
//! Money flows payment -> wallet -> invoices. Settlement takes the oldest open
//! invoices of the customer's active subscription that the wallet can cover
//! in full (never part-paid, never skipping an older one), and for each one
//! writes the journal entry, the settlement, the access period and the wallet
//! movement in the caller's transaction. The database re-checks at COMMIT that
//! they agree and that effective periods of a subscription never overlap.

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::billing::{period_end, plan_settlements, Date};
use isp_domain::Permission;
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry, NewLine};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct SettlementView {
    pub id: Uuid,
    pub invoice_id: Uuid,
    pub subscription_id: Uuid,
    pub attempt_no: i32,
    pub gross_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub settled_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub period_starts_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub period_ends_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct OpenInvoice {
    id: Uuid,
    subscription_id: Uuid,
    period_months: i16,
    gross_minor: i64,
    net_minor: i64,
    tax_minor: i64,
}

#[derive(sqlx::FromRow)]
struct PeriodStart {
    starts_at: OffsetDateTime,
    local_year: i32,
    local_month: i32,
    local_day: i32,
    time_zone: String,
    local_time: String,
}

/// Settles every open invoice of the customer's active subscription that the
/// wallet can cover, oldest first. The caller owns the transaction and has
/// checked permissions. Returns the settlements made (possibly none).
pub async fn settle_customer(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
    actor: Option<Uuid>,
) -> ApiResult<Vec<SettlementView>> {
    // The wallet row lock serialises every money movement of this customer.
    let balance: i64 = sqlx::query_scalar(
        "SELECT balance_minor FROM isp.wallets \
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    if balance <= 0 {
        return Ok(Vec::new());
    }
    let open = sqlx::query_as::<_, OpenInvoice>(
        "SELECT i.id, i.subscription_id, i.period_months, i.gross_minor, i.net_minor, i.tax_minor \
           FROM isp.invoices i \
           JOIN isp.subscriptions s ON s.tenant_id = i.tenant_id AND s.id = i.subscription_id \
          WHERE i.tenant_id = $1 AND i.customer_id = $2 AND s.status = 'active' \
            AND i.voided_at IS NULL \
            AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements t \
                             WHERE t.tenant_id = i.tenant_id AND t.invoice_id = i.id \
                               AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                                                WHERE r.tenant_id = t.tenant_id \
                                                  AND r.settlement_id = t.id)) \
          ORDER BY i.sequence_no ASC LIMIT 24",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_all(&mut *conn)
    .await?;
    let grosses: Vec<i64> = open.iter().map(|i| i.gross_minor).collect();
    let (count, _left) = plan_settlements(balance, &grosses)
        .map_err(|_| ApiError::Internal("settlement planning failed".into()))?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let accounts: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT code, id FROM isp.accounts WHERE tenant_id = $1 \
         AND code IN ('2100', '2200', '4100')",
    )
    .bind(tenant_id)
    .fetch_all(&mut *conn)
    .await?;
    let account = |code: &str| {
        accounts
            .iter()
            .find(|(c, _)| c == code)
            .map(|(_, id)| *id)
            .ok_or_else(|| ApiError::Internal("billing account missing".into()))
    };
    let (wallets, tax_payable, revenue) = (account("2100")?, account("2200")?, account("4100")?);

    let mut made = Vec::new();
    for invoice in open.iter().take(count) {
        // Serialise renewals of this subscription; fixes the renewal day once.
        let anchor: Option<i16> = sqlx::query_scalar(
            "SELECT anchor_day FROM isp.subscriptions \
             WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(invoice.subscription_id)
        .fetch_one(&mut *conn)
        .await?;

        // A renewal before expiry continues from the end of the paid time; one
        // after it starts now. Calendar maths happens in the ISP's time zone.
        let start = sqlx::query_as::<_, PeriodStart>(
            "WITH begin AS ( \
                 SELECT greatest(now(), coalesce((SELECT max(eff_ends_at) \
                          FROM isp.effective_periods \
                          WHERE tenant_id = $1 AND subscription_id = $2), now())) AS at, \
                        (SELECT time_zone FROM isp.service_settings WHERE tenant_id = $1) AS tz) \
             SELECT at AS starts_at, \
                    extract(year FROM at AT TIME ZONE tz)::int AS local_year, \
                    extract(month FROM at AT TIME ZONE tz)::int AS local_month, \
                    extract(day FROM at AT TIME ZONE tz)::int AS local_day, \
                    tz AS time_zone, \
                    ((at AT TIME ZONE tz)::time)::text AS local_time \
               FROM begin",
        )
        .bind(tenant_id)
        .bind(invoice.subscription_id)
        .fetch_one(&mut *conn)
        .await?;
        let start_date = date_of(&start)?;
        let anchor_day = match anchor {
            Some(day) => u8::try_from(day).map_err(|_| internal("bad anchor day"))?,
            None => start_date.day(),
        };
        let months = u8::try_from(invoice.period_months).map_err(|_| internal("bad period"))?;
        let end_date = period_end(start_date, months, anchor_day)
            .map_err(|_| internal("period end could not be computed"))?;
        let ends_at: OffsetDateTime =
            sqlx::query_scalar("SELECT (make_date($1, $2, $3) + $4::time) AT TIME ZONE $5")
                .bind(end_date.year())
                .bind(i32::from(end_date.month()))
                .bind(i32::from(end_date.day()))
                .bind(&start.local_time)
                .bind(&start.time_zone)
                .fetch_one(&mut *conn)
                .await?;

        let settlement_id = Uuid::new_v4();
        let journal_key = format!("settle:{settlement_id}");
        let mut lines = vec![NewLine {
            account_id: wallets,
            debit_minor: invoice.gross_minor,
            credit_minor: 0,
        }];
        if invoice.net_minor > 0 {
            lines.push(NewLine {
                account_id: revenue,
                debit_minor: 0,
                credit_minor: invoice.net_minor,
            });
        }
        if invoice.tax_minor > 0 {
            lines.push(NewLine {
                account_id: tax_payable,
                debit_minor: 0,
                credit_minor: invoice.tax_minor,
            });
        }
        let posted = journal::post(
            &mut *conn,
            tenant_id,
            actor,
            &NewEntry {
                idempotency_key: journal_key,
                currency: "KES".into(),
                memo: "Invoice settled from wallet".into(),
                lines,
            },
            None,
        )
        .await?;
        let prior: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.invoice_settlements WHERE tenant_id = $1 AND invoice_id = $2",
        )
        .bind(tenant_id)
        .bind(invoice.id)
        .fetch_one(&mut *conn)
        .await?;
        let attempt_no = i32::try_from(prior + 1).map_err(|_| internal("attempt overflow"))?;
        let settled_at: OffsetDateTime = sqlx::query_scalar(
            "INSERT INTO isp.invoice_settlements (tenant_id, id, invoice_id, customer_id, \
                 subscription_id, attempt_no, gross_minor, net_minor, tax_minor, journal_entry_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING settled_at",
        )
        .bind(tenant_id)
        .bind(settlement_id)
        .bind(invoice.id)
        .bind(customer_id)
        .bind(invoice.subscription_id)
        .bind(attempt_no)
        .bind(invoice.gross_minor)
        .bind(invoice.net_minor)
        .bind(invoice.tax_minor)
        .bind(posted.entry_id)
        .fetch_one(&mut *conn)
        .await?;
        // The plan terms on the period are stamped from the invoice by the
        // database; only the dates and links are given here.
        sqlx::query(
            "INSERT INTO isp.subscription_periods (tenant_id, subscription_id, invoice_id, \
                 settlement_id, starts_at, ends_at, plan_id, plan_revision, price_minor, \
                 down_kbps, up_kbps, grace_days) \
             VALUES ($1, $2, $3, $4, $5, $6, \
                 '00000000-0000-0000-0000-000000000000', 1, 1, 1, 1, 0)",
        )
        .bind(tenant_id)
        .bind(invoice.subscription_id)
        .bind(invoice.id)
        .bind(settlement_id)
        .bind(start.starts_at)
        .bind(ends_at)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, \
                 balance_after_minor, wallet_revision, settlement_id) \
             VALUES ($1, $2, 'invoice_settlement', $3, 0, 1, $4)",
        )
        .bind(tenant_id)
        .bind(customer_id)
        .bind(-invoice.gross_minor)
        .bind(settlement_id)
        .execute(&mut *conn)
        .await?;
        if anchor.is_none() {
            sqlx::query(
                "UPDATE isp.subscriptions SET anchor_day = $3, updated_at = now() \
                 WHERE tenant_id = $1 AND id = $2 AND anchor_day IS NULL",
            )
            .bind(tenant_id)
            .bind(invoice.subscription_id)
            .bind(i16::from(anchor_day))
            .execute(&mut *conn)
            .await?;
        }
        let mut event = AuditEvent::new("invoices.settle", Outcome::Success)
            .tenant(tenant_id)
            .target("settlement", settlement_id)
            .details(json!({
                "invoice_id": invoice.id,
                "gross_minor": invoice.gross_minor,
                "attempt_no": attempt_no,
            }));
        if let Some(user_id) = actor {
            event = event.actor(user_id);
        }
        audit::record(&mut *conn, &event).await?;
        made.push(SettlementView {
            id: settlement_id,
            invoice_id: invoice.id,
            subscription_id: invoice.subscription_id,
            attempt_no,
            gross_minor: invoice.gross_minor,
            net_minor: invoice.net_minor,
            tax_minor: invoice.tax_minor,
            settled_at,
            period_starts_at: start.starts_at,
            period_ends_at: ends_at,
        });
    }
    if !made.is_empty() {
        lift_payment_suspension(conn, tenant_id, customer_id).await?;
    }
    Ok(made)
}

/// Lifts a suspension for non-payment once paid service covers this moment.
/// Administrative and security suspensions are never touched here.
pub async fn lift_payment_suspension(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> ApiResult<bool> {
    let lifted = sqlx::query(
        "UPDATE isp.customers c SET status = 'active', suspension_kind = NULL, \
                suspended_at = NULL, suspended_by = NULL, suspension_reason = NULL \
          WHERE c.tenant_id = $1 AND c.id = $2 AND c.status = 'suspended' \
            AND c.suspension_kind = 'payment' \
            AND now() < (SELECT max(e.eff_ends_at) FROM isp.effective_periods e \
                           JOIN isp.subscriptions s ON s.tenant_id = e.tenant_id \
                            AND s.id = e.subscription_id \
                          WHERE s.tenant_id = c.tenant_id AND s.customer_id = c.id \
                            AND s.status = 'active')",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if lifted == 1 {
        audit::record(
            &mut *conn,
            &AuditEvent::new("customers.unsuspend", Outcome::Success)
                .tenant(tenant_id)
                .target("customer", customer_id)
                .details(json!({ "kind": "payment", "by": "system" })),
        )
        .await?;
    }
    Ok(lifted == 1)
}

fn internal(message: &str) -> ApiError {
    ApiError::Internal(message.into())
}

fn date_of(start: &PeriodStart) -> ApiResult<Date> {
    let year = start.local_year;
    let month = u8::try_from(start.local_month).map_err(|_| internal("bad month"))?;
    let day = u8::try_from(start.local_day).map_err(|_| internal("bad day"))?;
    Date::new(year, month, day).map_err(|_| internal("bad local date"))
}

/// Pays whatever open invoices the wallet can now cover. Safe to repeat.
pub async fn settle(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
) -> ApiResult<Json<Vec<SettlementView>>> {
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
    let made = settle_customer(&mut tx, tenant.tenant_id, customer_id, Some(ctx.user_id)).await?;
    tx.commit().await?;
    Ok(Json(made))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PeriodView {
    pub period_id: Uuid,
    pub settlement_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub starts_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub planned_ends_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub ends_at: OffsetDateTime,
    pub grace_days: i16,
}

pub async fn list_periods(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(subscription_id): Path<Uuid>,
) -> ApiResult<Json<Vec<PeriodView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, PeriodView>(
        "SELECT period_id, settlement_id, starts_at, planned_ends_at, \
                eff_ends_at AS ends_at, grace_days \
           FROM isp.effective_periods \
          WHERE tenant_id = $1 AND subscription_id = $2 ORDER BY starts_at DESC LIMIT 100",
    )
    .bind(tenant.tenant_id)
    .bind(subscription_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}
