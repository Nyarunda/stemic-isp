//! Outage compensation: credit the wallets of the customers an outage affected, in one reviewed step.
//!
//! Staff choose who (a site, a plan, or a hand-picked list), how much each gets and why, look at the preview
//! (how many people, the total, a sample), then confirm with the number they saw. Every credit is an ordinary
//! wallet adjustment posted through the same path as a staff adjustment (journal entry, finance limit,
//! settlement), and a customer can be credited at most once per compensation. At most 500 customers and
//! KES 100,000 in total per compensation, so a typing slip cannot empty the books; split larger outages.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use isp_domain::billing::valid_money;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::billing::{post_adjustment, AdjustFail};
use crate::state::AppState;

const MAX_CUSTOMERS: i64 = 500;
const MAX_TOTAL_MINOR: i64 = 10_000_000; // KES 100,000

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::BadRequest(message.into())
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    /// `site`, `plan` or `customers`.
    pub kind: String,
    pub site: Option<String>,
    pub plan_id: Option<Uuid>,
    pub customer_ids: Option<Vec<Uuid>>,
}

struct Resolved {
    kind: &'static str,
    value: String,
    customers: Vec<(Uuid, String, String)>,
}

/// The customers a scope covers right now: active ones only, newest rules first, oldest account number first.
async fn resolve(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    scope: &Scope,
) -> ApiResult<Resolved> {
    let (kind, value, rows): (&'static str, String, Vec<(Uuid, String, String)>) = match scope
        .kind
        .as_str()
    {
        "site" => {
            let site = scope.site.as_deref().unwrap_or("").trim().to_string();
            if site.is_empty() || site.chars().count() > 200 {
                return Err(bad("enter the site name"));
            }
            let rows = sqlx::query_as(
                    "SELECT id, name, account_number FROM isp.customers \
                      WHERE tenant_id = $1 AND status = 'active' AND lower(btrim(site)) = lower($2) \
                      ORDER BY account_number, id LIMIT $3",
                )
                .bind(tenant_id)
                .bind(&site)
                .bind(MAX_CUSTOMERS + 1)
                .fetch_all(&mut *conn)
                .await?;
            ("site", site, rows)
        }
        "plan" => {
            let plan = scope.plan_id.ok_or_else(|| bad("pick a plan"))?;
            let rows = sqlx::query_as(
                    "SELECT c.id, c.name, c.account_number FROM isp.customers c \
                      WHERE c.tenant_id = $1 AND c.status = 'active' \
                        AND EXISTS (SELECT 1 FROM isp.subscriptions s WHERE s.tenant_id = c.tenant_id \
                                     AND s.customer_id = c.id AND s.status = 'active' AND s.plan_id = $2) \
                      ORDER BY c.account_number, c.id LIMIT $3",
                )
                .bind(tenant_id)
                .bind(plan)
                .bind(MAX_CUSTOMERS + 1)
                .fetch_all(&mut *conn)
                .await?;
            ("plan", plan.to_string(), rows)
        }
        "customers" => {
            let mut ids = scope.customer_ids.clone().unwrap_or_default();
            ids.sort();
            ids.dedup();
            if ids.is_empty() {
                return Err(bad("pick at least one customer"));
            }
            if ids.len() as i64 > MAX_CUSTOMERS {
                return Err(bad(format!(
                    "that is more than {MAX_CUSTOMERS} customers; split it into smaller groups"
                )));
            }
            let rows = sqlx::query_as(
                "SELECT id, name, account_number FROM isp.customers \
                      WHERE tenant_id = $1 AND status = 'active' AND id = ANY($2) \
                      ORDER BY account_number, id",
            )
            .bind(tenant_id)
            .bind(&ids)
            .fetch_all(&mut *conn)
            .await?;
            ("customers", String::new(), rows)
        }
        _ => return Err(bad("pick who the compensation is for")),
    };
    if rows.len() as i64 > MAX_CUSTOMERS {
        return Err(bad(format!(
            "that covers more than {MAX_CUSTOMERS} customers; narrow it by site or plan and do it in parts"
        )));
    }
    Ok(Resolved {
        kind,
        value,
        customers: rows,
    })
}

fn check_amount(amount_minor: i64, count: usize) -> ApiResult<()> {
    if !valid_money(amount_minor) {
        return Err(bad("enter an amount greater than zero"));
    }
    let total = amount_minor.saturating_mul(count as i64);
    if total > MAX_TOTAL_MINOR {
        return Err(bad(
            "the total is above KES 100,000; check the amount per customer or split it into parts",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub scope: Scope,
    pub amount_minor: i64,
}

#[derive(Serialize)]
pub struct SampleCustomer {
    pub id: Uuid,
    pub name: String,
    pub account_number: String,
}

#[derive(Serialize)]
pub struct Preview {
    pub count: i64,
    pub amount_minor: i64,
    pub total_minor: i64,
    pub sample: Vec<SampleCustomer>,
}

/// What the compensation would do, without doing it.
pub async fn preview(
    State(state): State<AppState>,
    ctx: AuthContext,
    Json(request): Json<PreviewRequest>,
) -> ApiResult<Json<Preview>> {
    let tenant = ctx.require_tenant(Permission::WalletAdjust)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let resolved = resolve(&mut tx, tenant.tenant_id, &request.scope).await?;
    tx.commit().await?;
    if resolved.customers.is_empty() {
        return Err(bad("no active customers match that"));
    }
    check_amount(request.amount_minor, resolved.customers.len())?;
    let count = resolved.customers.len() as i64;
    Ok(Json(Preview {
        count,
        amount_minor: request.amount_minor,
        total_minor: request.amount_minor * count,
        sample: resolved
            .customers
            .into_iter()
            .take(10)
            .map(|(id, name, account_number)| SampleCustomer {
                id,
                name,
                account_number,
            })
            .collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRequest {
    pub scope: Scope,
    pub amount_minor: i64,
    pub reason: String,
    /// The count shown in the preview; the credit is refused if the group changed since.
    pub expected_count: i64,
    pub idempotency_key: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct CompensationView {
    pub id: Uuid,
    pub reason: String,
    pub scope_kind: String,
    pub scope_value: String,
    pub amount_minor: i64,
    pub customers_count: i32,
    pub total_minor: i64,
    pub created_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
}

const SELECT: &str = "SELECT c.id, c.reason, c.scope_kind, \
    CASE WHEN c.scope_kind = 'plan' THEN coalesce((SELECT p.name FROM isp.service_plans p \
        WHERE p.tenant_id = c.tenant_id AND p.id::text = c.scope_value), c.scope_value) ELSE c.scope_value END AS scope_value, \
    c.amount_minor, c.customers_count, c.total_minor, \
    coalesce(u.display_name, u.username, u.email) AS created_by, c.created_at \
    FROM isp.compensations c LEFT JOIN isp.users u ON u.id = c.created_by";

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<CompensationView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, CompensationView>(&format!(
        "{SELECT} WHERE c.tenant_id = $1 ORDER BY c.created_at DESC, c.id LIMIT 100"
    ))
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn apply(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<ApplyRequest>,
) -> ApiResult<(StatusCode, Json<CompensationView>)> {
    let tenant = ctx.require_tenant(Permission::WalletAdjust)?;
    let reason = request.reason.trim().to_string();
    if !(3..=200).contains(&reason.chars().count()) || reason.chars().any(char::is_control) {
        return Err(bad("a reason of 3 to 200 characters is required"));
    }
    let key = request.idempotency_key.trim().to_string();
    if !(8..=80).contains(&key.len()) || key.chars().any(char::is_control) {
        return Err(bad("idempotency_key must be 8 to 80 printable characters"));
    }

    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::WalletAdjust,
        false,
    )
    .await?;
    // The same key again returns what was done, if it was the same request.
    let existing = sqlx::query_as::<_, (Uuid, String, i64, String, String)>(
        "SELECT id, reason, amount_minor, scope_kind, scope_value FROM isp.compensations \
          WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(tenant.tenant_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((id, old_reason, old_amount, old_kind, _)) = existing {
        let view = sqlx::query_as::<_, CompensationView>(&format!(
            "{SELECT} WHERE c.tenant_id = $1 AND c.id = $2"
        ))
        .bind(tenant.tenant_id)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        tx.rollback().await?;
        return if old_reason == reason
            && old_amount == request.amount_minor
            && old_kind == request.scope.kind
        {
            Ok((StatusCode::OK, Json(view)))
        } else {
            Err(ApiError::Conflict(
                "that key was used for a different compensation".into(),
            ))
        };
    }

    let resolved = resolve(&mut tx, tenant.tenant_id, &request.scope).await?;
    let count = resolved.customers.len();
    if count == 0 {
        return Err(bad("no active customers match that"));
    }
    if request.expected_count != count as i64 {
        return Err(ApiError::Conflict(format!(
            "the group changed: it now covers {count} customers, not {}; preview it again",
            request.expected_count
        )));
    }
    check_amount(request.amount_minor, count)?;
    let total = request.amount_minor * count as i64;

    let compensation_id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO isp.compensations (tenant_id, id, reason, scope_kind, scope_value, amount_minor, \
             customers_count, total_minor, idempotency_key, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(tenant.tenant_id)
    .bind(compensation_id)
    .bind(&reason)
    .bind(resolved.kind)
    .bind(&resolved.value)
    .bind(request.amount_minor)
    .bind(count as i32)
    .bind(total)
    .bind(&key)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await;
    if let Err(sqlx::Error::Database(e)) = &inserted {
        if e.code().as_deref() == Some("23505") {
            return Err(ApiError::Conflict(
                "that key is being used by another request".into(),
            ));
        }
    }
    inserted?;

    // Every customer or nobody: one failure (for example the finance limit) undoes the whole compensation.
    for (customer_id, _, _) in &resolved.customers {
        let adjustment = match post_adjustment(
            &mut tx,
            tenant.tenant_id,
            ctx.user_id,
            *customer_id,
            request.amount_minor,
            &format!("Outage compensation: {reason}"),
            &format!("comp:{compensation_id}:{customer_id}"),
        )
        .await
        {
            Ok(adjustment) => adjustment,
            Err(AdjustFail::DuplicateKey) => {
                return Err(ApiError::Conflict(
                    "that compensation is already being applied".into(),
                ))
            }
            Err(AdjustFail::Api(error)) => return Err(error),
        };
        sqlx::query(
            "INSERT INTO isp.compensation_credits (tenant_id, compensation_id, customer_id, adjustment_id) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(tenant.tenant_id)
        .bind(compensation_id)
        .bind(customer_id)
        .bind(adjustment.id)
        .execute(&mut *tx)
        .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("compensation.apply", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("compensation", compensation_id)
            .ip(meta.ip.as_deref())
            .details(json!({
                "scope": resolved.kind,
                "customers": count,
                "amount_minor": request.amount_minor,
                "total_minor": total,
            })),
    )
    .await?;
    let view = sqlx::query_as::<_, CompensationView>(&format!(
        "{SELECT} WHERE c.tenant_id = $1 AND c.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(compensation_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view)))
}
