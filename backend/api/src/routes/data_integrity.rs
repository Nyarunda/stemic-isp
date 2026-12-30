//! Read-only data checks for an ISP: things that are legal in the database but usually a mistake, plus the books
//! check (customer wallets equal the wallet liability, and debits equal credits). Nothing is changed or repaired
//! here; each finding names the records so a person can fix them on their own screens.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde::Serialize;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::db;
use crate::error::ApiResult;
use crate::state::AppState;

const SAMPLE: i64 = 20;

#[derive(Serialize, sqlx::FromRow)]
pub struct Item {
    pub id: Uuid,
    /// Account number or router name, never a phone number or a credential.
    pub label: String,
}

#[derive(Serialize)]
pub struct Check {
    pub key: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    pub count: i64,
    /// Up to 20 records, so the list stays short.
    pub sample: Vec<Item>,
}

#[derive(Serialize)]
pub struct Books {
    pub wallets_minor: i64,
    pub wallet_liability_minor: i64,
    pub debits_minor: i64,
    pub credits_minor: i64,
    pub ok: bool,
}

#[derive(Serialize)]
pub struct Report {
    pub checks: Vec<Check>,
    /// Only for staff who may read the journal.
    pub books: Option<Books>,
}

/// (key, title, help, ids+labels query taking $1 = tenant and $2 = sample size, count query taking $1).
const CHECKS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "no_subscription",
        "Active customers with no subscription",
        "They cannot be billed or get service. Give them a plan or close them.",
        "SELECT c.id, c.account_number AS label FROM isp.customers c \
          WHERE c.tenant_id = $1 AND c.status = 'active' \
            AND NOT EXISTS (SELECT 1 FROM isp.subscriptions s WHERE s.tenant_id = c.tenant_id \
                             AND s.customer_id = c.id AND s.status = 'active') \
          ORDER BY c.created_at DESC LIMIT $2",
        "SELECT count(*) FROM isp.customers c \
          WHERE c.tenant_id = $1 AND c.status = 'active' \
            AND NOT EXISTS (SELECT 1 FROM isp.subscriptions s WHERE s.tenant_id = c.tenant_id \
                             AND s.customer_id = c.id AND s.status = 'active')",
    ),
    (
        "duplicate_phone",
        "Customers sharing a phone number",
        "Two live customers with the same phone usually means a duplicate record.",
        "SELECT c.id, c.account_number AS label FROM isp.customers c \
          WHERE c.tenant_id = $1 AND c.status <> 'closed' AND c.phone IS NOT NULL \
            AND EXISTS (SELECT 1 FROM isp.customers d WHERE d.tenant_id = c.tenant_id AND d.id <> c.id \
                         AND d.status <> 'closed' AND d.phone = c.phone) \
          ORDER BY c.phone, c.account_number LIMIT $2",
        "SELECT count(*) FROM isp.customers c \
          WHERE c.tenant_id = $1 AND c.status <> 'closed' AND c.phone IS NOT NULL \
            AND EXISTS (SELECT 1 FROM isp.customers d WHERE d.tenant_id = c.tenant_id AND d.id <> c.id \
                         AND d.status <> 'closed' AND d.phone = c.phone)",
    ),
    (
        "retired_plan",
        "Subscriptions on a retired plan",
        "The customer still renews on a plan you stopped selling. Move them to a live plan.",
        "SELECT c.id, c.account_number AS label FROM isp.subscriptions s \
           JOIN isp.service_plans p ON p.tenant_id = s.tenant_id AND p.id = s.plan_id \
           JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
          WHERE s.tenant_id = $1 AND s.status = 'active' AND p.retired_at IS NOT NULL \
          ORDER BY c.account_number LIMIT $2",
        "SELECT count(*) FROM isp.subscriptions s \
           JOIN isp.service_plans p ON p.tenant_id = s.tenant_id AND p.id = s.plan_id \
          WHERE s.tenant_id = $1 AND s.status = 'active' AND p.retired_at IS NOT NULL",
    ),
    (
        "closed_with_subscription",
        "Closed customers with a live subscription",
        "A closed customer should not renew. Cancel the subscription.",
        "SELECT c.id, c.account_number AS label FROM isp.subscriptions s \
           JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
          WHERE s.tenant_id = $1 AND s.status = 'active' AND c.status = 'closed' \
          ORDER BY c.account_number LIMIT $2",
        "SELECT count(*) FROM isp.subscriptions s \
           JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
          WHERE s.tenant_id = $1 AND s.status = 'active' AND c.status = 'closed'",
    ),
    (
        "old_unpaid_invoice",
        "Invoices unpaid for more than 60 days",
        "Chase the customer, or void the invoice if it is wrong.",
        "SELECT c.id, c.account_number AS label FROM isp.invoices i \
           JOIN isp.customers c ON c.tenant_id = i.tenant_id AND c.id = i.customer_id \
          WHERE i.tenant_id = $1 AND i.voided_at IS NULL AND i.issued_at < now() - interval '60 days' \
            AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements t WHERE t.tenant_id = i.tenant_id \
                  AND t.invoice_id = i.id AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                        WHERE r.tenant_id = t.tenant_id AND r.settlement_id = t.id)) \
          ORDER BY i.issued_at LIMIT $2",
        "SELECT count(*) FROM isp.invoices i \
          WHERE i.tenant_id = $1 AND i.voided_at IS NULL AND i.issued_at < now() - interval '60 days' \
            AND NOT EXISTS (SELECT 1 FROM isp.invoice_settlements t WHERE t.tenant_id = i.tenant_id \
                  AND t.invoice_id = i.id AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                        WHERE r.tenant_id = t.tenant_id AND r.settlement_id = t.id))",
    ),
    (
        "router_no_tunnel",
        "Routers with no WireGuard tunnel registered",
        "Without a tunnel address the platform has no private way to reach the router.",
        "SELECT r.id, r.name AS label FROM isp.routers r \
          WHERE r.tenant_id = $1 AND r.retired_at IS NULL \
            AND NOT EXISTS (SELECT 1 FROM isp.wireguard_peers w WHERE w.tenant_id = r.tenant_id \
                             AND w.router_id = r.id AND w.revoked_at IS NULL) \
          ORDER BY r.name LIMIT $2",
        "SELECT count(*) FROM isp.routers r \
          WHERE r.tenant_id = $1 AND r.retired_at IS NULL \
            AND NOT EXISTS (SELECT 1 FROM isp.wireguard_peers w WHERE w.tenant_id = r.tenant_id \
                             AND w.router_id = r.id AND w.revoked_at IS NULL)",
    ),
];

pub async fn report(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Report>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let mut checks = Vec::new();
    for (key, title, help, list_sql, count_sql) in CHECKS {
        let count: i64 = sqlx::query_scalar(count_sql)
            .bind(tenant.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
        let sample = if count == 0 {
            Vec::new()
        } else {
            sqlx::query_as::<_, Item>(list_sql)
                .bind(tenant.tenant_id)
                .bind(SAMPLE)
                .fetch_all(&mut *tx)
                .await?
        };
        checks.push(Check {
            key,
            title,
            help,
            count,
            sample,
        });
    }
    let books = if tenant.permissions.contains(Permission::JournalRead) {
        let (wallets, liability, debits, credits): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT coalesce(sum(balance_minor), 0)::bigint FROM isp.wallets WHERE tenant_id = $1), \
                    (SELECT coalesce(sum(l.credit_minor - l.debit_minor), 0)::bigint FROM isp.journal_lines l \
                       JOIN isp.accounts x ON x.tenant_id = l.tenant_id AND x.id = l.account_id \
                      WHERE l.tenant_id = $1 AND x.code = '2100'), \
                    (SELECT coalesce(sum(debit_minor), 0)::bigint FROM isp.journal_lines WHERE tenant_id = $1), \
                    (SELECT coalesce(sum(credit_minor), 0)::bigint FROM isp.journal_lines WHERE tenant_id = $1)",
        )
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        Some(Books {
            wallets_minor: wallets,
            wallet_liability_minor: liability,
            debits_minor: debits,
            credits_minor: credits,
            ok: wallets == liability && debits == credits,
        })
    } else {
        None
    };
    tx.commit().await?;
    Ok(Json(Report { checks, books }))
}
