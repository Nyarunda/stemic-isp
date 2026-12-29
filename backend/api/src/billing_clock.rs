//! Renewal clock (Phase 6B-2e). Runs under the system-worker scope, one small
//! transaction per subscription: issue the next invoice ahead of the end of paid
//! service, settle it from the wallet, and suspend for non-payment once the
//! configured time after grace has passed. Safe on two instances: rows are taken
//! with `FOR UPDATE SKIP LOCKED` (wallet first, then subscription, like every
//! other money path) and the due test is re-run under the locks.

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::db::{self, Scope};
use crate::error::ApiError;
use crate::routes::{settlement, subscriptions};

const TENANT_PAGE: i32 = 100;
const SUBSCRIPTION_BATCH: i64 = 200;

/// Subscriptions that need a renewal invoice or a payment suspension. `$2` is
/// null for the batch query and a subscription id for the re-check under lock.
const DUE_SQL: &str = "\
SELECT id, customer_id, renew, suspend FROM ( \
  SELECT s.id, s.customer_id, \
         (NOT EXISTS (SELECT 1 FROM isp.invoices i \
                       WHERE i.tenant_id = s.tenant_id AND i.subscription_id = s.id \
                         AND i.voided_at IS NULL \
                         AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements t \
                                          WHERE t.tenant_id = i.tenant_id AND t.invoice_id = i.id \
                                            AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                                                             WHERE r.tenant_id = t.tenant_id \
                                                               AND r.settlement_id = t.id))) \
          AND l.ends_at - make_interval(days => ss.invoice_lead_days::int) <= (now() + $4::bigint * interval '1 second')) AS renew, \
         (ss.auto_suspend_days IS NOT NULL AND c.status = 'active' \
          AND NOT EXISTS (SELECT 1 FROM isp.payment_promises pp \
                           WHERE pp.tenant_id = s.tenant_id AND pp.customer_id = s.customer_id \
                             AND pp.status = 'active' \
                             AND pp.promised_on >= ((now() + $4::bigint * interval '1 second') \
                                                    AT TIME ZONE 'Africa/Nairobi')::date) \
          AND (now() + $4::bigint * interval '1 second') > l.ends_at + make_interval(days => (l.grace_days + ss.auto_suspend_days)::int)) AS suspend \
    FROM isp.subscriptions s \
    JOIN isp.service_settings ss ON ss.tenant_id = s.tenant_id \
    JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
   CROSS JOIN LATERAL (SELECT e.eff_ends_at AS ends_at, e.grace_days \
                         FROM isp.effective_periods e \
                        WHERE e.tenant_id = s.tenant_id AND e.subscription_id = s.id \
                        ORDER BY e.eff_ends_at DESC, e.starts_at DESC LIMIT 1) l \
   WHERE s.tenant_id = $1 AND s.status = 'active' AND ($2::uuid IS NULL OR s.id = $2) \
) due WHERE renew OR suspend ORDER BY id LIMIT $3";

// `$4` is a clock offset in seconds, zero in production; tests move the clock
// forward with it because paid periods cannot be edited.

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ClockReport {
    pub invoiced: u32,
    pub suspended: u32,
    pub skipped: u32,
    pub failed: u32,
}

fn system_scope(tenant_id: Option<Uuid>) -> Scope {
    Scope {
        tenant_id,
        system_worker: true,
        ..Scope::default()
    }
}

/// One pass over every ISP with active subscriptions.
pub async fn run_once(pool: &PgPool) -> Result<ClockReport, sqlx::Error> {
    run_once_at(pool, 0).await
}

/// Same pass with the clock moved forward by `offset_secs` (tests only).
#[doc(hidden)]
pub async fn run_once_at(pool: &PgPool, offset_secs: i64) -> Result<ClockReport, sqlx::Error> {
    let mut report = ClockReport::default();
    let mut after: Option<Uuid> = None;
    loop {
        let mut tx = db::begin_scoped(pool, &system_scope(None)).await?;
        let tenants: Vec<Uuid> =
            sqlx::query_scalar("SELECT tenant_id FROM isp.billing_clock_tenants($1, $2)")
                .bind(after)
                .bind(TENANT_PAGE)
                .fetch_all(&mut *tx)
                .await?;
        tx.rollback().await?;
        let Some(last) = tenants.last().copied() else {
            break;
        };
        for tenant_id in tenants {
            if let Err(error) = run_tenant(pool, tenant_id, offset_secs, &mut report).await {
                report.failed += 1;
                tracing::warn!(%tenant_id, %error, "billing clock tenant pass failed");
            }
        }
        after = Some(last);
    }
    Ok(report)
}

/// One ISP only, with the clock moved forward (tests only: running every ISP
/// at a shifted time would touch other tests' data).
#[doc(hidden)]
pub async fn run_tenant_at(
    pool: &PgPool,
    tenant_id: Uuid,
    offset_secs: i64,
) -> Result<ClockReport, sqlx::Error> {
    let mut report = ClockReport::default();
    run_tenant(pool, tenant_id, offset_secs, &mut report).await?;
    Ok(report)
}

async fn run_tenant(
    pool: &PgPool,
    tenant_id: Uuid,
    offset_secs: i64,
    report: &mut ClockReport,
) -> Result<(), sqlx::Error> {
    let mut tx = db::begin_scoped(pool, &system_scope(Some(tenant_id))).await?;
    let due: Vec<(Uuid, Uuid, bool, bool)> = sqlx::query_as(DUE_SQL)
        .bind(tenant_id)
        .bind(None::<Uuid>)
        .bind(SUBSCRIPTION_BATCH)
        .bind(offset_secs)
        .fetch_all(&mut *tx)
        .await?;
    tx.rollback().await?;
    for (subscription_id, customer_id, _, _) in due {
        match process(pool, tenant_id, subscription_id, customer_id, offset_secs).await {
            Ok(Some((invoiced, suspended))) => {
                report.invoiced += u32::from(invoiced);
                report.suspended += u32::from(suspended);
            }
            Ok(None) => report.skipped += 1,
            Err(error) => {
                report.failed += 1;
                tracing::warn!(%tenant_id, %subscription_id, ?error, "billing clock subscription failed");
            }
        }
    }
    Ok(())
}

/// Returns None when another worker holds the rows or nothing is due any more.
async fn process(
    pool: &PgPool,
    tenant_id: Uuid,
    subscription_id: Uuid,
    customer_id: Uuid,
    offset_secs: i64,
) -> Result<Option<(bool, bool)>, ApiError> {
    let mut tx = db::begin_scoped(pool, &system_scope(Some(tenant_id))).await?;
    let wallet: Option<i64> = sqlx::query_scalar(
        "SELECT balance_minor FROM isp.wallets \
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE SKIP LOCKED",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_optional(&mut *tx)
    .await?;
    if wallet.is_none() {
        return Ok(None);
    }
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.subscriptions \
         WHERE tenant_id = $1 AND id = $2 AND status = 'active' FOR UPDATE SKIP LOCKED",
    )
    .bind(tenant_id)
    .bind(subscription_id)
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(None);
    }
    let first: Option<(Uuid, Uuid, bool, bool)> = sqlx::query_as(DUE_SQL)
        .bind(tenant_id)
        .bind(Some(subscription_id))
        .bind(1_i64)
        .bind(offset_secs)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((_, _, renew, _)) = first else {
        return Ok(None);
    };
    let mut invoiced = false;
    if renew {
        let invoice_id =
            subscriptions::insert_regular_invoice(&mut tx, tenant_id, subscription_id, None)
                .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("invoices.issue", Outcome::Success)
                .tenant(tenant_id)
                .target("invoice", invoice_id)
                .details(json!({ "subscription_id": subscription_id, "by": "system" })),
        )
        .await?;
        settlement::settle_customer(&mut tx, tenant_id, customer_id, None).await?;
        invoiced = true;
    }
    // Decide on suspension after settling: a wallet that covered the renewal
    // extends paid service and removes the reason to suspend.
    let again: Option<(Uuid, Uuid, bool, bool)> = sqlx::query_as(DUE_SQL)
        .bind(tenant_id)
        .bind(Some(subscription_id))
        .bind(1_i64)
        .bind(offset_secs)
        .fetch_optional(&mut *tx)
        .await?;
    let mut suspended = false;
    if matches!(again, Some((_, _, _, true))) {
        let changed = sqlx::query(
            "UPDATE isp.customers SET status = 'suspended', suspension_kind = 'payment', \
                    suspended_at = now(), suspended_by = NULL, \
                    suspension_reason = 'Unpaid renewal' \
              WHERE tenant_id = $1 AND id = $2 AND status = 'active'",
        )
        .bind(tenant_id)
        .bind(customer_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 1 {
            audit::record(
                &mut tx,
                &AuditEvent::new("customers.suspend", Outcome::Success)
                    .tenant(tenant_id)
                    .target("customer", customer_id)
                    .details(json!({ "kind": "payment", "by": "system" })),
            )
            .await?;
            suspended = true;
        }
    }
    tx.commit().await?;
    Ok(Some((invoiced, suspended)))
}
