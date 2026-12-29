//! ISP expenses: a register of what the ISP pays out. Each one is a journal entry (debit the expense
//! category, credit cash, M-Pesa or bank) so it flows into the books; a mistake is voided by reversing
//! the entry, never edited.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::billing::{payment_asset_code, valid_money};
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::{Date, Month};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry, NewLine};
use crate::state::AppState;

const BUSINESS_TZ: &str = "Africa/Nairobi";

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct ExpenseView {
    pub id: Uuid,
    pub entry_id: Uuid,
    pub account_id: Uuid,
    pub category: String,
    pub method: String,
    pub amount_minor: i64,
    pub paid_on: String,
    pub supplier: String,
    pub note: String,
    pub recorded_by: Option<String>,
    pub voided: bool,
}

const SELECT: &str = "SELECT x.id, x.entry_id, x.account_id, a.name AS category, x.method, x.amount_minor, \
        to_char(x.paid_on, 'YYYY-MM-DD') AS paid_on, x.supplier, x.note, \
        coalesce(u.display_name, u.username, u.email) AS recorded_by, \
        EXISTS (SELECT 1 FROM isp.journal_entries r WHERE r.tenant_id = x.tenant_id AND r.reverses_entry_id = x.entry_id) AS voided \
   FROM isp.expenses x \
   JOIN isp.accounts a ON a.tenant_id = x.tenant_id AND a.id = x.account_id \
   LEFT JOIN isp.users u ON u.id = x.recorded_by";

#[derive(Deserialize)]
pub struct ListQuery {
    /// First day, `YYYY-MM-DD`.
    pub from: Option<String>,
    /// Last day, `YYYY-MM-DD`.
    pub to: Option<String>,
    pub limit: Option<i64>,
}

fn parse_day(text: &str) -> ApiResult<Date> {
    let mut parts = text.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("dates look like 2026-01-31"));
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return Err(bad("dates look like 2026-01-31"));
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<i32>(), m.parse::<u8>(), d.parse::<u8>()) else {
        return Err(bad("dates look like 2026-01-31"));
    };
    let month = Month::try_from(m).map_err(|_| bad("that month does not exist"))?;
    Date::from_calendar_date(y, month, d).map_err(|_| bad("that date does not exist"))
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<ExpenseView>>> {
    let tenant = ctx.require_tenant(Permission::JournalRead)?;
    let from = query.from.as_deref().map(parse_day).transpose()?;
    let to = query.to.as_deref().map(parse_day).transpose()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, ExpenseView>(&format!(
        "{SELECT} WHERE x.tenant_id = $1 AND ($2::date IS NULL OR x.paid_on >= $2) \
           AND ($3::date IS NULL OR x.paid_on <= $3) \
         ORDER BY x.paid_on DESC, x.created_at DESC, x.id LIMIT $4"
    ))
    .bind(tenant.tenant_id)
    .bind(from)
    .bind(to)
    .bind(query.limit.unwrap_or(200).clamp(1, 500))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct NewExpense {
    pub account_id: Uuid,
    /// cash, mpesa, bank or other.
    pub method: String,
    pub amount_minor: i64,
    /// `YYYY-MM-DD`, today or earlier (Nairobi).
    pub paid_on: String,
    #[serde(default)]
    pub supplier: String,
    #[serde(default)]
    pub note: String,
    /// Retrying with the same key records the expense once.
    pub idempotency_key: String,
}

pub async fn create(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<NewExpense>,
) -> ApiResult<(StatusCode, Json<ExpenseView>)> {
    let tenant = ctx.require_tenant(Permission::JournalPost)?;
    if !valid_money(request.amount_minor) {
        return Err(bad("enter an amount greater than zero"));
    }
    let asset_code = payment_asset_code(&request.method)
        .ok_or_else(|| bad("method must be cash, mpesa, bank or other"))?;
    let paid_on = parse_day(&request.paid_on)?;
    let supplier = request.supplier.trim();
    let note = request.note.trim();
    if supplier.chars().count() > 120 || note.chars().count() > 500 {
        return Err(bad(
            "supplier is at most 120 characters and the note at most 500",
        ));
    }
    let key = request.idempotency_key.trim();
    if key.is_empty() || key.len() > 120 {
        return Err(bad("idempotency_key must be 1 to 120 characters"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::JournalPost,
        false,
    )
    .await?;
    let in_future: bool = sqlx::query_scalar("SELECT $1::date > (now() AT TIME ZONE $2)::date")
        .bind(paid_on)
        .bind(BUSINESS_TZ)
        .fetch_one(&mut *tx)
        .await?;
    if in_future {
        return Err(bad("the date cannot be in the future"));
    }
    let kind: Option<(String, String)> =
        sqlx::query_as("SELECT kind, name FROM isp.accounts WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(request.account_id)
            .fetch_optional(&mut *tx)
            .await?;
    match kind {
        Some((kind, _)) if kind == "expense" => {}
        Some(_) => return Err(bad("choose an expense category")),
        None => return Err(bad("that category does not exist")),
    }
    let asset: Uuid =
        sqlx::query_scalar("SELECT id FROM isp.accounts WHERE tenant_id = $1 AND code = $2")
            .bind(tenant.tenant_id)
            .bind(asset_code)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::Internal("payment account missing".into()))?;
    let memo = if supplier.is_empty() {
        format!("Expense {}", request.paid_on)
    } else {
        format!("Expense: {supplier}")
    };
    let entry = NewEntry {
        idempotency_key: format!("expense:{key}"),
        currency: "KES".into(),
        memo,
        lines: vec![
            NewLine {
                account_id: request.account_id,
                debit_minor: request.amount_minor,
                credit_minor: 0,
            },
            NewLine {
                account_id: asset,
                debit_minor: 0,
                credit_minor: request.amount_minor,
            },
        ],
    };
    let posted = journal::post(&mut tx, tenant.tenant_id, Some(ctx.user_id), &entry, None).await?;
    let id = if posted.created {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO isp.expenses (tenant_id, id, entry_id, account_id, method, amount_minor, paid_on, supplier, note, recorded_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(tenant.tenant_id)
        .bind(id)
        .bind(posted.entry_id)
        .bind(request.account_id)
        .bind(&request.method)
        .bind(request.amount_minor)
        .bind(paid_on)
        .bind(supplier)
        .bind(note)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("expenses.record", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("expense", id)
                .ip(meta.ip.as_deref())
                .details(json!({ "amount_minor": request.amount_minor, "method": request.method })),
        )
        .await?;
        id
    } else {
        sqlx::query_scalar("SELECT id FROM isp.expenses WHERE tenant_id = $1 AND entry_id = $2")
            .bind(tenant.tenant_id)
            .bind(posted.entry_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| bad("that retry key belongs to another journal entry"))?
    };
    let view =
        sqlx::query_as::<_, ExpenseView>(&format!("{SELECT} WHERE x.tenant_id = $1 AND x.id = $2"))
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    let status = if posted.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(view)))
}

/// Voids an expense by reversing its journal entry.
pub async fn void(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ExpenseView>> {
    let tenant = ctx.require_tenant(Permission::JournalReverse)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::JournalReverse,
        false,
    )
    .await?;
    let entry_id: Uuid =
        sqlx::query_scalar("SELECT entry_id FROM isp.expenses WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ApiError::NotFound)?;
    let posted = journal::reverse(
        &mut tx,
        tenant.tenant_id,
        Some(ctx.user_id),
        entry_id,
        Some("Expense voided".into()),
    )
    .await?;
    if posted.created {
        audit::record(
            &mut tx,
            &AuditEvent::new("expenses.void", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("expense", id)
                .ip(meta.ip.as_deref())
                .details(json!({ "reversal_entry_id": posted.entry_id })),
        )
        .await?;
    }
    let view =
        sqlx::query_as::<_, ExpenseView>(&format!("{SELECT} WHERE x.tenant_id = $1 AND x.id = $2"))
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(Json(view))
}
