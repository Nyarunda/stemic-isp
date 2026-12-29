//! Pay-later promises: staff note that a customer has promised to pay by a date (at most 14 days away).
//! While the promise stands, the renewal clock does not suspend the customer for non-payment. It does not
//! change speed, invoices or money. A promise is cancelled by hand; once its date passes it simply stops
//! protecting the customer.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_DAYS_AHEAD: i32 = 14;
const TODAY: &str = "((now() AT TIME ZONE 'Africa/Nairobi')::date)";

#[derive(Serialize, sqlx::FromRow)]
pub struct PromiseView {
    pub id: Uuid,
    pub customer_id: Uuid,
    pub customer_name: String,
    pub account_number: String,
    pub promised_on: String,
    pub note: String,
    /// `standing` (protects the customer), `lapsed` (date passed), `cancelled`.
    pub state: String,
    pub created_at: time::OffsetDateTime,
}

const SELECT: &str = "SELECT p.id, p.customer_id, c.name AS customer_name, c.account_number, \
        to_char(p.promised_on, 'YYYY-MM-DD') AS promised_on, p.note, \
        CASE WHEN p.status = 'cancelled' THEN 'cancelled' \
             WHEN p.status = 'lapsed' OR p.promised_on < ((now() AT TIME ZONE 'Africa/Nairobi')::date) THEN 'lapsed' \
             ELSE 'standing' END AS state, p.created_at \
   FROM isp.payment_promises p \
   JOIN isp.customers c ON c.tenant_id = p.tenant_id AND c.id = p.customer_id";

/// Promises still standing or just lapsed, newest date first, for the "Pay later" page.
pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<PromiseView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, PromiseView>(&format!(
        "{SELECT} WHERE p.tenant_id = $1 AND p.status IN ('active', 'lapsed') \
            AND p.promised_on >= {TODAY} - 30 \
          ORDER BY p.promised_on DESC, p.id LIMIT 200"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

/// One customer's last five promises.
pub async fn for_customer(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<PromiseView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let found: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM isp.customers WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    found.ok_or(ApiError::NotFound)?;
    let rows = sqlx::query_as::<_, PromiseView>(&format!(
        "{SELECT} WHERE p.tenant_id = $1 AND p.customer_id = $2 \
          ORDER BY p.created_at DESC, p.id LIMIT 5"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewPromise {
    /// `YYYY-MM-DD`, Nairobi time.
    pub promised_on: String,
    #[serde(default)]
    pub note: String,
}

pub async fn create(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<NewPromise>,
) -> ApiResult<(StatusCode, Json<PromiseView>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let note = request.note.trim();
    if note.chars().count() > 200 {
        return Err(ApiError::BadRequest(
            "the note is at most 200 characters".into(),
        ));
    }
    let date = time::Date::parse(
        request.promised_on.trim(),
        &time::macros::format_description!("[year]-[month]-[day]"),
    )
    .map_err(|_| ApiError::BadRequest("pick a date".into()))?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let customer: Option<String> = sqlx::query_scalar(
        "SELECT status FROM isp.customers WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match customer.as_deref() {
        None => return Err(ApiError::NotFound),
        Some("closed") => {
            return Err(ApiError::Conflict(
                "a closed customer cannot get a promise".into(),
            ))
        }
        Some(_) => {}
    }
    let in_range: bool = sqlx::query_scalar(&format!(
        "SELECT $1::date BETWEEN {TODAY} AND {TODAY} + $2::int"
    ))
    .bind(date)
    .bind(MAX_DAYS_AHEAD)
    .fetch_one(&mut *tx)
    .await?;
    if !in_range {
        return Err(ApiError::BadRequest(format!(
            "pick a date from today to {MAX_DAYS_AHEAD} days ahead"
        )));
    }
    // A promise whose date has passed makes way for the new one.
    sqlx::query(&format!(
        "UPDATE isp.payment_promises SET status = 'lapsed' \
          WHERE tenant_id = $1 AND customer_id = $2 AND status = 'active' AND promised_on < {TODAY}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let promise = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO isp.payment_promises (tenant_id, id, customer_id, promised_on, note, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant.tenant_id)
    .bind(promise)
    .bind(id)
    .bind(date)
    .bind(note)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await;
    if let Err(sqlx::Error::Database(e)) = &inserted {
        if e.code().as_deref() == Some("23505") {
            return Err(ApiError::Conflict(
                "this customer already has a standing promise; cancel it first".into(),
            ));
        }
    }
    inserted?;
    audit::record(
        &mut tx,
        &AuditEvent::new("promises.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "promised_on": request.promised_on.trim() })),
    )
    .await?;
    let row =
        sqlx::query_as::<_, PromiseView>(&format!("{SELECT} WHERE p.tenant_id = $1 AND p.id = $2"))
            .bind(tenant.tenant_id)
            .bind(promise)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn cancel(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<PromiseView>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let customer: Option<Uuid> = sqlx::query_scalar(
        "UPDATE isp.payment_promises SET status = 'cancelled', cancelled_by = isp.current_user_id(), \
                cancelled_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND status = 'active' RETURNING customer_id",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let customer = customer.ok_or_else(|| {
        ApiError::Conflict("this promise is already cancelled or finished".into())
    })?;
    audit::record(
        &mut tx,
        &AuditEvent::new("promises.cancel", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", customer)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    let row =
        sqlx::query_as::<_, PromiseView>(&format!("{SELECT} WHERE p.tenant_id = $1 AND p.id = $2"))
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(Json(row))
}
