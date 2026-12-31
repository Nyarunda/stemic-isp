//! Billing report (Phase 6B). Read-only and computed from the journal, the book
//! of record, so it always agrees with the accounts. Cash basis: revenue and tax
//! are counted when an invoice is settled from the wallet, and refunds and
//! payment reversals are netted out in the period they happen. A day is the ISP's
//! own day in its configured time zone. The date range is inclusive.

use axum::extract::{Query, State};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};

use crate::auth::AuthContext;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct ReportQuery {
    pub from: String,
    pub to: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct BillingReport {
    /// Revenue recognised in the range, net of refunds and reversals.
    pub revenue_minor: i64,
    /// Tax collected in the range, net of refunds and reversals.
    pub tax_minor: i64,
    /// Money received in the range, net of payment reversals, by where it went.
    pub cash_minor: i64,
    pub mpesa_minor: i64,
    pub bank_minor: i64,
    /// Credited back to customer wallets by refunds in the range.
    pub refunds_minor: i64,
    pub invoices_issued: i64,
    /// As of now, not the range: money held for customers, and what is unpaid.
    pub wallet_liability_minor: i64,
    pub outstanding_invoices: i64,
    pub outstanding_minor: i64,
}

/// `YYYY-MM-DD`, a real calendar date, checked here so the database never sees
/// anything else.
fn valid_date(text: &str) -> Option<(i32, u32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    if !(2000..=2100).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (day <= longest).then_some((year, month, day))
}

pub(crate) const REPORT_SQL: &str = "\
WITH tz AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings WHERE tenant_id = $1), \
                            'Africa/Nairobi') AS z), \
     w AS (SELECT ($2::text::date)::timestamp AT TIME ZONE z AS s, \
                  (($3::text::date) + 1)::timestamp AT TIME ZONE z AS e FROM tz), \
     net AS (SELECT x.code, sum(l.credit_minor - l.debit_minor)::bigint AS credit_net \
               FROM isp.journal_lines l \
               JOIN isp.journal_entries j ON j.tenant_id = l.tenant_id AND j.id = l.entry_id \
               JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
              CROSS JOIN w \
              WHERE l.tenant_id = $1 AND j.posted_at >= w.s AND j.posted_at < w.e \
              GROUP BY x.code) \
SELECT coalesce((SELECT credit_net FROM net WHERE code = '4100'), 0)::bigint AS revenue_minor, \
       coalesce((SELECT credit_net FROM net WHERE code = '2200'), 0)::bigint AS tax_minor, \
       coalesce(-(SELECT credit_net FROM net WHERE code = '1010'), 0)::bigint AS cash_minor, \
       coalesce(-(SELECT credit_net FROM net WHERE code = '1020'), 0)::bigint AS mpesa_minor, \
       coalesce(-(SELECT credit_net FROM net WHERE code = '1030'), 0)::bigint AS bank_minor, \
       (SELECT coalesce(sum(r.credit_minor), 0)::bigint FROM isp.period_refunds r, w \
         WHERE r.tenant_id = $1 AND r.created_at >= w.s AND r.created_at < w.e) AS refunds_minor, \
       (SELECT count(*) FROM isp.invoices i, w \
         WHERE i.tenant_id = $1 AND i.issued_at >= w.s AND i.issued_at < w.e) AS invoices_issued, \
       (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
          JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
         WHERE l.tenant_id = $1 AND x.code = '2100') AS wallet_liability_minor, \
       o.n AS outstanding_invoices, o.gross AS outstanding_minor \
  FROM (SELECT count(*)::bigint AS n, coalesce(sum(i.gross_minor), 0)::bigint AS gross \
          FROM isp.invoices i \
         WHERE i.tenant_id = $1 AND i.voided_at IS NULL \
           AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements t \
                            WHERE t.tenant_id = i.tenant_id AND t.invoice_id = i.id \
                              AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                                               WHERE r.tenant_id = t.tenant_id \
                                                 AND r.settlement_id = t.id))) o";

/// The range rules shared by the report endpoints: real dates, in order, and
/// about a year at most so one request stays cheap.
pub(crate) fn check_range(query: &ReportQuery) -> ApiResult<()> {
    let bad = |message: &str| ApiError::BadRequest(message.into());
    let from = valid_date(&query.from).ok_or_else(|| bad("from must be a date like 2026-01-31"))?;
    let to = valid_date(&query.to).ok_or_else(|| bad("to must be a date like 2026-01-31"))?;
    if from > to {
        return Err(bad("from must not be after to"));
    }
    if to.0 - from.0 > 1 || (to.0 - from.0 == 1 && (to.1, to.2) > (from.1, from.2)) {
        return Err(bad("the range can be at most one year"));
    }
    Ok(())
}

pub async fn billing_report(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<BillingReport>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    check_range(&query)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let report = sqlx::query_as::<_, BillingReport>(REPORT_SQL)
        .bind(tenant.tenant_id)
        .bind(&query.from)
        .bind(&query.to)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(report))
}

/// Money received on one day (the ISP's own day), by where it went, net of reversals.
#[derive(Serialize, sqlx::FromRow)]
pub struct DailyCollection {
    pub day: String,
    pub cash_minor: i64,
    pub mpesa_minor: i64,
    pub bank_minor: i64,
}

const DAILY_SQL: &str = "\
WITH tz AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings WHERE tenant_id = $1), \
                            'Africa/Nairobi') AS z), \
     days AS (SELECT d::date AS day FROM tz, \
                generate_series($2::text::date, $3::text::date, interval '1 day') AS d), \
     got AS (SELECT (j.posted_at AT TIME ZONE tz.z)::date AS day, x.code, \
                    sum(l.debit_minor - l.credit_minor)::bigint AS net \
               FROM isp.journal_lines l \
               JOIN isp.journal_entries j ON j.tenant_id = l.tenant_id AND j.id = l.entry_id \
               JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
              CROSS JOIN tz \
              WHERE l.tenant_id = $1 AND x.code IN ('1010', '1020', '1030') \
                AND (j.posted_at AT TIME ZONE tz.z)::date BETWEEN $2::text::date AND $3::text::date \
              GROUP BY 1, 2) \
SELECT to_char(days.day, 'YYYY-MM-DD') AS day, \
       coalesce((SELECT net FROM got WHERE got.day = days.day AND code = '1010'), 0)::bigint AS cash_minor, \
       coalesce((SELECT net FROM got WHERE got.day = days.day AND code = '1020'), 0)::bigint AS mpesa_minor, \
       coalesce((SELECT net FROM got WHERE got.day = days.day AND code = '1030'), 0)::bigint AS bank_minor \
  FROM days ORDER BY days.day";

pub async fn daily_collections(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<Vec<DailyCollection>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    check_range(&query)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, DailyCollection>(DAILY_SQL)
        .bind(tenant.tenant_id)
        .bind(&query.from)
        .bind(&query.to)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct HotspotPlanSales {
    pub plan_id: uuid::Uuid,
    /// The plan's name on its most recent sale in the range.
    pub plan_name: String,
    pub passes: i64,
    pub gross_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
}

/// Hotspot passes sold per plan, by the day the payment arrived (the ISP's own
/// days, range inclusive), as booked at payment. Reversals and refunds appear
/// in the main report, not here. Biggest seller first.
pub(crate) const HOTSPOT_BY_PLAN_SQL: &str = "\
WITH tz AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings WHERE tenant_id = $1), \
                            'Africa/Nairobi') AS z), \
     w AS (SELECT ($2::text::date)::timestamp AT TIME ZONE z AS s, \
                  (($3::text::date) + 1)::timestamp AT TIME ZONE z AS e FROM tz) \
SELECT o.plan_id, \
       (array_agg(o.plan_name ORDER BY o.paid_at DESC))[1] AS plan_name, \
       count(*)::bigint AS passes, \
       sum(o.gross_minor)::bigint AS gross_minor, \
       sum(o.net_minor)::bigint AS net_minor, \
       sum(o.tax_minor)::bigint AS tax_minor \
  FROM isp.hotspot_orders o, w \
 WHERE o.tenant_id = $1 AND o.status = 'paid' AND o.paid_at >= w.s AND o.paid_at < w.e \
 GROUP BY o.plan_id \
 ORDER BY sum(o.gross_minor) DESC, o.plan_id \
 LIMIT 500";

pub async fn hotspot_by_plan(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<Vec<HotspotPlanSales>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    check_range(&query)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, HotspotPlanSales>(HOTSPOT_BY_PLAN_SQL)
        .bind(tenant.tenant_id)
        .bind(&query.from)
        .bind(&query.to)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

/// Agent voucher money in the range, each stream on its own so nothing is
/// counted twice. Revenue recognised at redemption (`redeemed_net_minor`) is
/// already part of `revenue_minor` in the main report; breakage is not, so
/// `recognised_minor` here is the two added together and the main figure must
/// not be added to it. The `expected_*` figures are recomputed from the voucher
/// tables and must equal what the journal says, or `reconciled` is false.
#[derive(Serialize, sqlx::FromRow)]
pub struct VoucherReport {
    /// Batches issued: float paid in, held as deferred revenue (face value).
    pub sold_vouchers: i64,
    pub sales_minor: i64,
    /// Redemptions: revenue (net of tax), tax, deferred revenue released, and
    /// the commission credited to the agent's float.
    pub redeemed_vouchers: i64,
    pub redeemed_net_minor: i64,
    pub redeemed_tax_minor: i64,
    pub released_minor: i64,
    pub commission_minor: i64,
    /// Expired and never redeemed: kept by the ISP, no tax.
    pub expired_vouchers: i64,
    pub breakage_minor: i64,
    /// Unused vouchers voided and their face value refunded to agent float. Not
    /// revenue and not breakage: it only moves deferred revenue back to the agent.
    pub voided_vouchers: i64,
    pub voided_minor: i64,
    /// Revenue recognised from vouchers in the range: redemption plus breakage.
    pub recognised_minor: i64,
    /// As of now: deferred revenue in the books and from the voucher tables.
    pub deferred_minor: i64,
    pub deferred_expected_minor: i64,
    pub expected_sales_minor: i64,
    pub expected_redeemed_net_minor: i64,
    pub expected_breakage_minor: i64,
    pub expected_voided_minor: i64,
}

#[derive(Serialize)]
pub struct VoucherReportView {
    #[serde(flatten)]
    pub report: VoucherReport,
    pub reconciled: bool,
}

pub(crate) const VOUCHER_REPORT_SQL: &str = "\
WITH tz AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings WHERE tenant_id = $1), \
                            'Africa/Nairobi') AS z), \
     w AS (SELECT ($2::text::date)::timestamp AT TIME ZONE z AS s, \
                  (($3::text::date) + 1)::timestamp AT TIME ZONE z AS e FROM tz), \
     ln AS (SELECT j.idempotency_key AS k, x.code, l.debit_minor AS d, l.credit_minor AS c \
              FROM isp.journal_lines l \
              JOIN isp.journal_entries j ON j.tenant_id = l.tenant_id AND j.id = l.entry_id \
              JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
             CROSS JOIN w \
             WHERE l.tenant_id = $1 AND j.posted_at >= w.s AND j.posted_at < w.e \
               AND (j.idempotency_key LIKE 'voucher-batch:%' OR j.idempotency_key LIKE 'voucher:%' \
                    OR j.idempotency_key LIKE 'voucher-expiry:%' \
                    OR j.idempotency_key LIKE 'voucher-void:%')), \
     ent AS (SELECT DISTINCT k FROM ln) \
SELECT \
  (SELECT coalesce(sum(b.quantity), 0)::bigint FROM isp.voucher_batches b \
     JOIN ent ON ent.k = 'voucher-batch:' || b.id::text WHERE b.tenant_id = $1) AS sold_vouchers, \
  coalesce((SELECT sum(c - d) FROM ln WHERE k LIKE 'voucher-batch:%' AND code = '2400'), 0)::bigint AS sales_minor, \
  (SELECT count(*) FROM ent WHERE k LIKE 'voucher:%')::bigint AS redeemed_vouchers, \
  coalesce((SELECT sum(c - d) FROM ln WHERE k LIKE 'voucher:%' AND code = '4100'), 0)::bigint AS redeemed_net_minor, \
  coalesce((SELECT sum(c - d) FROM ln WHERE k LIKE 'voucher:%' AND code = '2200'), 0)::bigint AS redeemed_tax_minor, \
  coalesce((SELECT sum(d - c) FROM ln WHERE k LIKE 'voucher:%' AND code = '2400'), 0)::bigint AS released_minor, \
  coalesce((SELECT sum(d - c) FROM ln WHERE k LIKE 'voucher:%' AND code = '5200'), 0)::bigint AS commission_minor, \
  (SELECT count(*) FROM isp.vouchers v JOIN ent ON ent.k = 'voucher-expiry:' || v.batch_id::text \
    WHERE v.tenant_id = $1 AND v.state = 'expired')::bigint AS expired_vouchers, \
  coalesce((SELECT sum(c - d) FROM ln WHERE k LIKE 'voucher-expiry:%' AND code = '4950'), 0)::bigint AS breakage_minor, \
  (SELECT coalesce(sum(d.voided_count), 0)::bigint FROM isp.voucher_voids d \
     JOIN ent ON ent.k = 'voucher-void:' || d.id::text \
    WHERE d.tenant_id = $1 AND d.state = 'executed') AS voided_vouchers, \
  coalesce((SELECT sum(d - c) FROM ln WHERE k LIKE 'voucher-void:%' AND code = '2400'), 0)::bigint AS voided_minor, \
  coalesce((SELECT sum(c - d) FROM ln WHERE (k LIKE 'voucher:%' AND code = '4100') \
                                         OR (k LIKE 'voucher-expiry:%' AND code = '4950')), 0)::bigint AS recognised_minor, \
  (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
     JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
    WHERE l.tenant_id = $1 AND x.code = '2400') AS deferred_minor, \
  (SELECT coalesce(sum(b.face_minor), 0)::bigint FROM isp.vouchers v \
     JOIN isp.voucher_batches b ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
    WHERE v.tenant_id = $1 AND v.state = 'issued') AS deferred_expected_minor, \
  (SELECT coalesce(sum(b.face_minor * b.quantity), 0)::bigint FROM isp.voucher_batches b \
     JOIN ent ON ent.k = 'voucher-batch:' || b.id::text WHERE b.tenant_id = $1) AS expected_sales_minor, \
  (SELECT coalesce(sum(b.net_minor), 0)::bigint FROM isp.vouchers v \
     JOIN isp.voucher_batches b ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
     JOIN ent ON ent.k = 'voucher:' || v.id::text \
    WHERE v.tenant_id = $1 AND v.state = 'redeemed') AS expected_redeemed_net_minor, \
  (SELECT coalesce(sum(b.face_minor), 0)::bigint FROM isp.vouchers v \
     JOIN isp.voucher_batches b ON b.tenant_id = v.tenant_id AND b.id = v.batch_id \
     JOIN ent ON ent.k = 'voucher-expiry:' || v.batch_id::text \
    WHERE v.tenant_id = $1 AND v.state = 'expired') AS expected_breakage_minor, \
  (SELECT coalesce(sum(d.refund_minor), 0)::bigint FROM isp.voucher_voids d \
     JOIN ent ON ent.k = 'voucher-void:' || d.id::text \
    WHERE d.tenant_id = $1 AND d.state = 'executed') AS expected_voided_minor";

pub async fn voucher_report(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<VoucherReportView>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    check_range(&query)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let report = sqlx::query_as::<_, VoucherReport>(VOUCHER_REPORT_SQL)
        .bind(tenant.tenant_id)
        .bind(&query.from)
        .bind(&query.to)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let reconciled = report.sales_minor == report.expected_sales_minor
        && report.redeemed_net_minor == report.expected_redeemed_net_minor
        && report.breakage_minor == report.expected_breakage_minor
        && report.voided_minor == report.expected_voided_minor
        && report.deferred_minor == report.deferred_expected_minor;
    Ok(Json(VoucherReportView { report, reconciled }))
}

#[cfg(test)]
mod tests {
    use super::valid_date;

    #[test]
    fn dates_are_real_calendar_dates() {
        assert_eq!(valid_date("2026-02-28"), Some((2026, 2, 28)));
        assert_eq!(valid_date("2028-02-29"), Some((2028, 2, 29)));
        for bad in [
            "2026-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-04-31",
            "26-01-01",
            "2026/01/01",
            "2026-1-01",
            "",
            "1999-01-01",
        ] {
            assert_eq!(valid_date(bad), None, "{bad}");
        }
    }
}
