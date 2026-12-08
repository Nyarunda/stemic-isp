//! Subscriptions and invoices (Phase 6B-2a).
//!
//! A customer has at most one active subscription to a live PPPoE plan.
//! Invoices snapshot the plan terms and the ISP's tax settings when they are
//! issued, so later changes never alter an invoice. Paying an invoice from
//! the wallet (settlement) is a separate step. Nothing here touches the
//! network or a payment provider.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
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
use crate::routes::settlement;
use crate::state::AppState;

/// Refusals the schema raises for rules a user can break, with its wording.
fn rule_error(error: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &error {
        match db.code().as_deref() {
            Some("23514") => return ApiError::BadRequest(db.message().to_string()),
            Some("23503") => return ApiError::NotFound,
            Some("23505") => {
                return ApiError::Conflict(
                    "that record already exists or was changed by another request".into(),
                )
            }
            _ => {}
        }
    }
    ApiError::from(error)
}

#[derive(Serialize, sqlx::FromRow)]
pub struct SubscriptionView {
    pub id: Uuid,
    pub customer_id: Uuid,
    pub plan_id: Uuid,
    pub next_plan_id: Option<Uuid>,
    pub status: String,
    pub revision: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub cancelled_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const SUBSCRIPTION_FIELDS: &str =
    "id, customer_id, plan_id, next_plan_id, status, revision, cancelled_at, created_at";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanChoice {
    pub plan_id: Uuid,
}

pub async fn create_subscription(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
    Json(request): Json<PlanChoice>,
) -> ApiResult<(StatusCode, Json<SubscriptionView>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    let customer_exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM isp.customers WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(customer_id)
            .fetch_optional(&mut *tx)
            .await?;
    customer_exists.ok_or(ApiError::NotFound)?;
    let plan_exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM isp.service_plans WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(request.plan_id)
            .fetch_optional(&mut *tx)
            .await?;
    plan_exists.ok_or(ApiError::NotFound)?;
    let created = sqlx::query_as::<_, SubscriptionView>(&format!(
        "INSERT INTO isp.subscriptions (tenant_id, customer_id, plan_id, created_by) \
         VALUES ($1, $2, $3, $4) RETURNING {SUBSCRIPTION_FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .bind(request.plan_id)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.code().as_deref() == Some("23505") => {
            ApiError::Conflict("this customer already has an active subscription".into())
        }
        _ => rule_error(error),
    })?;
    audit::record(
        &mut tx,
        &AuditEvent::new("subscriptions.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("subscription", created.id)
            .ip(meta.ip.as_deref())
            .details(json!({"customer_id": customer_id, "plan_id": request.plan_id})),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn get_subscription(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
) -> ApiResult<Json<SubscriptionView>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    // The active subscription, or the most recent one if it was cancelled.
    let found = sqlx::query_as::<_, SubscriptionView>(&format!(
        "SELECT {SUBSCRIPTION_FIELDS} FROM isp.subscriptions \
         WHERE tenant_id = $1 AND customer_id = $2 \
         ORDER BY (status = 'active') DESC, created_at DESC LIMIT 1"
    ))
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(found))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NextPlan {
    /// The plan that takes over at the next renewal; null clears it.
    pub plan_id: Option<Uuid>,
}

pub async fn set_next_plan(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(subscription_id): Path<Uuid>,
    Json(request): Json<NextPlan>,
) -> ApiResult<Json<SubscriptionView>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    let updated = sqlx::query_as::<_, SubscriptionView>(&format!(
        "UPDATE isp.subscriptions SET next_plan_id = $3, revision = revision + 1, \
                updated_at = now() \
         WHERE tenant_id = $1 AND id = $2 AND status = 'active' \
         RETURNING {SUBSCRIPTION_FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(subscription_id)
    .bind(request.plan_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(rule_error)?
    .ok_or(ApiError::NotFound)?;
    audit::record(
        &mut tx,
        &AuditEvent::new("subscriptions.next_plan", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("subscription", subscription_id)
            .ip(meta.ip.as_deref())
            .details(json!({"next_plan_id": request.plan_id})),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(updated))
}

/// Cancelling stops renewals. Time the customer has already paid for stays.
pub async fn cancel_subscription(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(subscription_id): Path<Uuid>,
) -> ApiResult<Json<SubscriptionView>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        false,
    )
    .await?;
    let updated = sqlx::query_as::<_, SubscriptionView>(&format!(
        "UPDATE isp.subscriptions SET status = 'cancelled', cancelled_at = now(), \
                next_plan_id = NULL, revision = revision + 1, updated_at = now() \
         WHERE tenant_id = $1 AND id = $2 AND status = 'active' \
         RETURNING {SUBSCRIPTION_FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(subscription_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(rule_error)?
    .ok_or(ApiError::NotFound)?;
    audit::record(
        &mut tx,
        &AuditEvent::new("subscriptions.cancel", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("subscription", subscription_id)
            .ip(meta.ip.as_deref())
            .details(json!({})),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(updated))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct InvoiceView {
    pub id: Uuid,
    pub invoice_number: String,
    pub customer_id: Uuid,
    pub subscription_id: Uuid,
    pub sequence_no: i32,
    pub kind: String,
    pub period_months: i16,
    pub plan_name: String,
    pub price_minor: i64,
    pub down_kbps: i32,
    pub up_kbps: i32,
    pub tax_mode: String,
    pub tax_rate_bp: i32,
    pub tax_name: String,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub gross_minor: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub due_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub voided_at: Option<OffsetDateTime>,
    pub void_reason: Option<String>,
    /// True while a settlement of this invoice has not been reversed.
    pub settled: bool,
}

const INVOICE_FIELDS: &str = "i.id, i.invoice_number, i.customer_id, i.subscription_id, \
    i.sequence_no, i.kind, i.period_months, i.plan_name, i.price_minor, i.down_kbps, i.up_kbps, \
    i.tax_mode, i.tax_rate_bp, i.tax_name, i.net_minor, i.tax_minor, i.gross_minor, i.due_at, \
    i.issued_at, i.voided_at, i.void_reason, \
    EXISTS (SELECT 1 FROM isp.invoice_settlements s \
             WHERE s.tenant_id = i.tenant_id AND s.invoice_id = i.id \
               AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
                                WHERE r.tenant_id = s.tenant_id AND r.settlement_id = s.id)) \
        AS settled";

/// Issues the next regular invoice of a subscription, due now, from the plan
/// and tax settings in force at this moment.
pub async fn issue_invoice(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(subscription_id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<InvoiceView>)> {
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
    // Lock order everywhere is wallet, then subscription, so issuing cannot
    // deadlock with a payment or a settlement of the same customer.
    let customer_id: Uuid = sqlx::query_scalar(
        "SELECT customer_id FROM isp.subscriptions \
         WHERE tenant_id = $1 AND id = $2 AND status = 'active'",
    )
    .bind(tenant.tenant_id)
    .bind(subscription_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    sqlx::query_scalar::<_, i64>(
        "SELECT balance_minor FROM isp.wallets \
         WHERE tenant_id = $1 AND customer_id = $2 FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .fetch_one(&mut *tx)
    .await?;
    // Serialise issuing for this subscription so sequence numbers continue.
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.subscriptions \
         WHERE tenant_id = $1 AND id = $2 AND status = 'active' FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(subscription_id)
    .fetch_optional(&mut *tx)
    .await?;
    locked.ok_or(ApiError::NotFound)?;
    let invoice_id = insert_regular_invoice(
        &mut tx,
        tenant.tenant_id,
        subscription_id,
        Some(ctx.user_id),
    )
    .await?;
    // A customer with credit in the wallet pays the new invoice at once.
    settlement::settle_customer(&mut tx, tenant.tenant_id, customer_id, Some(ctx.user_id)).await?;
    let invoice = fetch_invoice(&mut tx, tenant.tenant_id, invoice_id).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("invoices.issue", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("invoice", invoice_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "subscription_id": subscription_id,
                "gross_minor": invoice.gross_minor,
            })),
    )
    .await?;
    tx.commit().await.map_err(rule_error)?;
    Ok((StatusCode::CREATED, Json(invoice)))
}

pub(crate) async fn insert_regular_invoice(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    subscription_id: Uuid,
    user_id: Option<Uuid>,
) -> ApiResult<Uuid> {
    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO isp.invoices (tenant_id, id, invoice_number, customer_id, subscription_id, \
             sequence_no, kind, period_months, plan_id, plan_revision, plan_name, price_minor, \
             down_kbps, up_kbps, data_cap_mb, fup_down_kbps, fup_up_kbps, grace_days, \
             grace_down_kbps, grace_up_kbps, tax_mode, tax_rate_bp, tax_name, tax_registration, \
             net_minor, tax_minor, gross_minor, due_at, created_by) \
         SELECT s.tenant_id, $3, isp.next_invoice_number(s.tenant_id), s.customer_id, s.id, \
                coalesce((SELECT max(i.sequence_no) FROM isp.invoices i \
                           WHERE i.tenant_id = s.tenant_id AND i.subscription_id = s.id), 0) + 1, \
                'regular', p.period_months, p.id, p.revision, p.name, p.price_minor, \
                p.down_kbps, p.up_kbps, p.data_cap_mb, p.fup_down_kbps, p.fup_up_kbps, \
                p.grace_days, p.grace_down_kbps, p.grace_up_kbps, \
                ss.tax_mode, ss.tax_rate_bp, ss.tax_name, ss.tax_registration, \
                a.net_minor, a.tax_minor, a.gross_minor, now(), $4 \
           FROM isp.subscriptions s \
           JOIN isp.service_plans p ON p.tenant_id = s.tenant_id AND p.id = s.plan_id \
           JOIN isp.service_settings ss ON ss.tenant_id = s.tenant_id \
          CROSS JOIN LATERAL isp.invoice_amounts(p.price_minor, ss.tax_mode, ss.tax_rate_bp) a \
          WHERE s.tenant_id = $1 AND s.id = $2",
    )
    .bind(tenant_id)
    .bind(subscription_id)
    .bind(id)
    .bind(user_id)
    .execute(&mut *conn)
    .await
    .map_err(rule_error)?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::NotFound);
    }
    Ok(id)
}

async fn fetch_invoice(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    invoice_id: Uuid,
) -> ApiResult<InvoiceView> {
    sqlx::query_as::<_, InvoiceView>(&format!(
        "SELECT {INVOICE_FIELDS} FROM isp.invoices i WHERE i.tenant_id = $1 AND i.id = $2"
    ))
    .bind(tenant_id)
    .bind(invoice_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)
}

pub async fn get_invoice(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(invoice_id): Path<Uuid>,
) -> ApiResult<Json<InvoiceView>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let invoice = fetch_invoice(&mut tx, tenant.tenant_id, invoice_id).await?;
    tx.commit().await?;
    Ok(Json(invoice))
}

#[derive(Deserialize)]
pub struct InvoiceListQuery {
    pub customer_id: Option<Uuid>,
    /// Keyset cursor: the invoice number of the last row of the previous page.
    pub before_number: Option<String>,
    pub limit: Option<i64>,
}

pub async fn list_invoices(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<InvoiceListQuery>,
) -> ApiResult<Json<Vec<InvoiceView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    // Numbers are zero-padded to at least six digits, so compare by length
    // first and then text to keep the order right past INV-999999.
    let rows = sqlx::query_as::<_, InvoiceView>(&format!(
        "SELECT {INVOICE_FIELDS} FROM isp.invoices i \
         WHERE i.tenant_id = $1 AND ($2::uuid IS NULL OR i.customer_id = $2) \
           AND ($3::text IS NULL OR (length(i.invoice_number), i.invoice_number) < \
                                    (length($3::text), $3::text)) \
         ORDER BY length(i.invoice_number) DESC, i.invoice_number DESC LIMIT $4"
    ))
    .bind(tenant.tenant_id)
    .bind(query.customer_id)
    .bind(query.before_number)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoidInvoice {
    pub reason: String,
}

/// Voids an unpaid invoice. A settled invoice must be unwound by reversing
/// its payment instead; the database refuses to void it.
pub async fn void_invoice(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(invoice_id): Path<Uuid>,
    Json(request): Json<VoidInvoice>,
) -> ApiResult<Json<InvoiceView>> {
    let tenant = ctx.require_tenant(Permission::PaymentsReverse)?;
    let reason = request.reason.trim().to_string();
    let length = reason.chars().count();
    if !(3..=200).contains(&length) || reason.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "a reason of 3 to 200 characters is required".into(),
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
    let updated = sqlx::query(
        "UPDATE isp.invoices SET voided_at = now(), voided_by = $3, void_reason = $4 \
         WHERE tenant_id = $1 AND id = $2 AND voided_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(invoice_id)
    .bind(ctx.user_id)
    .bind(&reason)
    .execute(&mut *tx)
    .await
    .map_err(rule_error)?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::NotFound);
    }
    let invoice = fetch_invoice(&mut tx, tenant.tenant_id, invoice_id).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("invoices.void", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("invoice", invoice_id)
            .ip(meta.ip.as_deref())
            .details(json!({})),
    )
    .await?;
    tx.commit().await.map_err(rule_error)?;
    Ok(Json(invoice))
}
