//! Read-only summary for the ISP dashboard. Each section is included only when
//! the signed-in role may read that area, so the page never shows (or even
//! receives) numbers the person could not open elsewhere.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde_json::{json, Map, Value};

use crate::auth::AuthContext;
use crate::db;
use crate::error::ApiResult;
use crate::state::AppState;

/// Days of payments shown in the chart, today included.
const PAYMENT_DAYS: i32 = 7;
/// The business day for "today" and the chart buckets.
const BUSINESS_TZ: &str = "Africa/Nairobi";

pub async fn summary(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TenantRead)?;
    let can = |p: Permission| tenant.permissions.contains(p);
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let mut out = Map::new();

    if can(Permission::CustomersRead) {
        let (total, active, suspended, closed, new_week, new_month): (i64, i64, i64, i64, i64, i64) =
            sqlx::query_as(
                "SELECT count(*), \
                        count(*) FILTER (WHERE status = 'active'), \
                        count(*) FILTER (WHERE status = 'suspended'), \
                        count(*) FILTER (WHERE status = 'closed'), \
                        count(*) FILTER (WHERE created_at > now() - interval '7 days'), \
                        count(*) FILTER (WHERE (created_at AT TIME ZONE $2) >= date_trunc('month', now() AT TIME ZONE $2)) \
                   FROM isp.customers WHERE tenant_id = $1",
            )
            .bind(tenant.tenant_id)
            .bind(BUSINESS_TZ)
            .fetch_one(&mut *tx)
            .await?;
        // Active customers whose paid period has ended, or who have never had one.
        let no_pass: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.customers c WHERE c.tenant_id = $1 AND c.status = 'active' \
               AND NOT EXISTS (SELECT 1 FROM isp.subscriptions sub \
                     JOIN isp.subscription_periods sp ON sp.tenant_id = sub.tenant_id AND sp.subscription_id = sub.id \
                    WHERE sub.tenant_id = c.tenant_id AND sub.customer_id = c.id \
                      AND sp.starts_at <= now() AND sp.ends_at > now())",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        // Active customers whose latest paid period ends within the next 5 days.
        let renewals_due: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.customers c \
               JOIN isp.subscriptions sub ON sub.tenant_id = c.tenant_id AND sub.customer_id = c.id AND sub.status = 'active' \
              WHERE c.tenant_id = $1 AND c.status = 'active' \
                AND (SELECT max(sp.ends_at) FROM isp.subscription_periods sp \
                      WHERE sp.tenant_id = sub.tenant_id AND sp.subscription_id = sub.id) \
                    BETWEEN now() AND now() + interval '5 days'",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        out.insert(
            "customers".into(),
            json!({ "total": total, "active": active, "suspended": suspended,
                    "closed": closed, "new_7_days": new_week, "new_this_month": new_month, "no_pass": no_pass,
                    "renewals_due_5_days": renewals_due }),
        );
    }

    if can(Permission::TicketsRead) {
        let (open, in_progress, pending, unassigned, urgent, late): (i64, i64, i64, i64, i64, i64) =
            sqlx::query_as(
                "SELECT count(*) FILTER (WHERE status = 'open'), \
                        count(*) FILTER (WHERE status = 'in_progress'), \
                        count(*) FILTER (WHERE status = 'pending_customer'), \
                        count(*) FILTER (WHERE status IN ('open','in_progress') AND assignee_user_id IS NULL), \
                        count(*) FILTER (WHERE status IN ('open','in_progress') AND priority IN ('high','urgent')), \
                        count(*) FILTER (WHERE status IN ('open','in_progress') \
                            AND ((first_responded_at IS NULL AND first_response_due_at < now()) \
                                 OR resolution_due_at < now())) \
                   FROM isp.tickets WHERE tenant_id = $1",
            )
            .bind(tenant.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
        let attention: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id', t.id, 'number', t.number, 'subject', t.subject, \
                    'status', t.status, 'priority', t.priority, 'created_at', t.created_at, \
                    'sla_state', CASE WHEN (t.first_responded_at IS NULL AND t.first_response_due_at < now()) \
                                       OR t.resolution_due_at < now() THEN 'breached' ELSE 'ok' END) \
               FROM isp.tickets t \
              WHERE t.tenant_id = $1 AND t.status IN ('open','in_progress') \
              ORDER BY ((t.first_responded_at IS NULL AND t.first_response_due_at < now()) \
                        OR t.resolution_due_at < now()) DESC, (t.priority = 'urgent') DESC, (t.priority = 'high') DESC, t.created_at ASC, t.id \
              LIMIT 5",
        )
        .bind(tenant.tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        out.insert(
            "tickets".into(),
            json!({ "open": open, "in_progress": in_progress, "pending_customer": pending,
                    "unassigned": unassigned, "high_priority": urgent, "late": late,
                    "attention": attention }),
        );
    }

    if can(Permission::BillingRead) {
        // One row per business day, zero-filled, oldest first.
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "WITH days AS ( \
                SELECT d::date AS day FROM generate_series( \
                    (now() AT TIME ZONE $2)::date - ($3 - 1), (now() AT TIME ZONE $2)::date, interval '1 day') d) \
             SELECT to_char(days.day, 'YYYY-MM-DD'), \
                    COALESCE(sum(p.amount_minor), 0)::bigint, count(p.id)::bigint \
               FROM days \
               LEFT JOIN isp.payments p ON p.tenant_id = $1 \
                AND (p.received_at AT TIME ZONE $2)::date = days.day \
              GROUP BY days.day ORDER BY days.day",
        )
        .bind(tenant.tenant_id)
        .bind(BUSINESS_TZ)
        .bind(PAYMENT_DAYS)
        .fetch_all(&mut *tx)
        .await?;
        // Everything received this calendar month, business time.
        let month: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(amount_minor), 0)::bigint FROM isp.payments WHERE tenant_id = $1 \
               AND date_trunc('month', received_at AT TIME ZONE $2) = date_trunc('month', now() AT TIME ZONE $2)",
        )
        .bind(tenant.tenant_id)
        .bind(BUSINESS_TZ)
        .fetch_one(&mut *tx)
        .await?;
        // Paid out this calendar month (voided expenses leave the total), shown only to those who can read the books.
        let expenses_month: Option<i64> = if can(Permission::JournalRead) {
            Some(
                sqlx::query_scalar(
                    "SELECT COALESCE(sum(x.amount_minor), 0)::bigint FROM isp.expenses x \
                      WHERE x.tenant_id = $1 \
                        AND date_trunc('month', x.paid_on::timestamp) = date_trunc('month', now() AT TIME ZONE $2) \
                        AND NOT EXISTS (SELECT 1 FROM isp.journal_entries r \
                              WHERE r.tenant_id = x.tenant_id AND r.reverses_entry_id = x.entry_id)",
                )
                .bind(tenant.tenant_id)
                .bind(BUSINESS_TZ)
                .fetch_one(&mut *tx)
                .await?,
            )
        } else {
            None
        };
        // Invoices nobody has settled (same rule as the billing report's "outstanding"): count and gross amount.
        let (unpaid_invoices, unpaid_minor): (i64, i64) = sqlx::query_as(
            "SELECT count(*)::bigint, coalesce(sum(i.gross_minor), 0)::bigint FROM isp.invoices i \
              WHERE i.tenant_id = $1 AND i.voided_at IS NULL \
                AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements t \
                                 WHERE t.tenant_id = i.tenant_id AND t.invoice_id = i.id \
                                   AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                                                    WHERE r.tenant_id = t.tenant_id AND r.settlement_id = t.id))",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        let total: i64 = rows.iter().map(|r| r.1).sum();
        let today = rows.last().map_or(0, |r| r.1);
        let days: Vec<Value> = rows
            .iter()
            .map(|(day, amount, count)| json!({ "day": day, "amount_minor": amount, "count": count }))
            .collect();
        out.insert(
            "payments".into(),
            json!({ "days": days, "today_minor": today, "total_minor": total, "month_minor": month, "expenses_month_minor": expenses_month, "unpaid_invoices": unpaid_invoices, "unpaid_minor": unpaid_minor, "currency": "KES" }),
        );
    }

    if can(Permission::BillingRead) {
        // M-Pesa items that need a person. Counts only; the receipts page has the detail.
        let (unmatched_test, unmatched_live, awaiting_test, awaiting_live): (i64, i64, i64, i64) =
            sqlx::query_as(
                "SELECT count(*) FILTER (WHERE allocation = 'unmatched' AND environment = 'sandbox'), \
                        count(*) FILTER (WHERE allocation = 'unmatched' AND environment = 'production'), \
                        count(*) FILTER (WHERE verification = 'pending' AND environment = 'sandbox'), \
                        count(*) FILTER (WHERE verification = 'pending' AND environment = 'production') \
                   FROM isp.mpesa_receipts WHERE tenant_id = $1",
            )
            .bind(tenant.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
        // Prompts sent to a customer's phone that failed or timed out in the last 7 days.
        let failed_prompts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.mpesa_stk_requests \
              WHERE tenant_id = $1 AND state IN ('failed', 'expired') \
                AND created_at > now() - interval '7 days'",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        out.insert(
            "mpesa".into(),
            json!({ "unmatched_test": unmatched_test, "unmatched_live": unmatched_live,
                    "awaiting_test": awaiting_test, "awaiting_live": awaiting_live,
                    "failed_prompts_7_days": failed_prompts }),
        );
    }

    if can(Permission::RoutersRead) {
        let (active, retired): (i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE retired_at IS NULL), \
                    count(*) FILTER (WHERE retired_at IS NOT NULL) \
               FROM isp.routers WHERE tenant_id = $1",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        let incidents: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT router_id) FROM isp.network_incidents \
              WHERE tenant_id = $1 AND state = 'open'",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        out.insert(
            "routers".into(),
            json!({ "active": active, "retired": retired, "with_incidents": incidents }),
        );
    }

    tx.commit().await?;
    Ok(Json(Value::Object(out)))
}
