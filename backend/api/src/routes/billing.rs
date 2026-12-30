//! Payments and customer wallets (Phase 6B-1).
//!
//! Staff record a payment that has already been received (cash, M-Pesa or
//! bank). Nothing here contacts a payment provider or moves real money. A
//! payment credits the customer's wallet; settling invoices from the wallet
//! comes later. Every write is one transaction: journal entry, payment row
//! and wallet movement commit together, and the database re-checks at COMMIT
//! that they agree. Audit rows carry ids, the amount and the method, never
//! the receipt reference or free-text reasons.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::billing::{
    clean_reference, payment_asset_code, payment_needs_reference, valid_money, MAX_MONEY_MINOR,
};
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

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn clean_key(input: &str) -> ApiResult<String> {
    let key = input.trim();
    if key.is_empty() || key.len() > 200 || key.chars().any(char::is_control) {
        return Err(bad("idempotency_key must be 1 to 200 printable characters"));
    }
    Ok(key.to_string())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PaymentView {
    pub id: Uuid,
    pub customer_id: Uuid,
    pub amount_minor: i64,
    pub currency: String,
    pub method: String,
    pub external_ref: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub received_at: OffsetDateTime,
    pub recorded_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const PAYMENT_FIELDS: &str = "id, customer_id, amount_minor, currency::text AS currency, method, \
    external_ref, received_at, recorded_by, created_at";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordPayment {
    pub amount_minor: i64,
    pub method: String,
    #[serde(default)]
    pub external_ref: Option<String>,
    /// When the money arrived. Defaults to now; the database refuses a time
    /// more than five minutes in the future.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub received_at: Option<OffsetDateTime>,
    pub idempotency_key: String,
}

/// The account ids for `codes` in this ISP's chart.
async fn account_ids(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    codes: &[&str],
) -> ApiResult<Vec<(String, Uuid)>> {
    let wanted: Vec<String> = codes.iter().map(|c| (*c).to_string()).collect();
    let rows: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT code, id FROM isp.accounts WHERE tenant_id = $1 AND code = ANY($2)")
            .bind(tenant_id)
            .bind(&wanted)
            .fetch_all(&mut *conn)
            .await?;
    if rows.len() != codes.len() {
        return Err(ApiError::Internal(
            "the ISP's billing accounts are missing".into(),
        ));
    }
    Ok(rows)
}

fn account(rows: &[(String, Uuid)], code: &str) -> ApiResult<Uuid> {
    rows.iter()
        .find(|(c, _)| c == code)
        .map(|(_, id)| *id)
        .ok_or_else(|| ApiError::Internal("billing account missing".into()))
}

/// The customer must exist in this ISP and not be closed.
async fn require_open_customer(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    customer_id: Uuid,
) -> ApiResult<()> {
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM isp.customers WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(customer_id)
            .fetch_optional(&mut *conn)
            .await?;
    match status.as_deref() {
        None => Err(ApiError::NotFound),
        Some("closed") => Err(bad("a closed customer cannot receive money or adjustments")),
        Some(_) => Ok(()),
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// A payment to post. The single path by which money enters a wallet: staff
/// recording and M-Pesa receipt allocation both come through here, so the
/// journal entry, payment row, wallet movement and settlement are identical.
pub(crate) struct NewPayment<'a> {
    pub tenant_id: Uuid,
    pub customer_id: Uuid,
    pub amount_minor: i64,
    pub method: &'a str,
    pub external_ref: Option<&'a str>,
    pub idempotency_key: &'a str,
    pub received_at: Option<OffsetDateTime>,
    /// The person recording it. `None` for the system worker.
    pub recorded_by: Option<Uuid>,
}

pub(crate) enum PostFailure {
    /// A unique index refused the payment: the key or receipt is already used.
    Duplicate,
    Api(ApiError),
}

impl From<ApiError> for PostFailure {
    fn from(error: ApiError) -> Self {
        PostFailure::Api(error)
    }
}

impl From<sqlx::Error> for PostFailure {
    fn from(error: sqlx::Error) -> Self {
        PostFailure::Api(ApiError::from(error))
    }
}

fn payment_error_conflict() -> ApiError {
    ApiError::Conflict("that idempotency key or receipt reference was already used".into())
}

/// Posts one payment inside the caller's transaction. The caller has already
/// checked for a replay; a unique-index refusal comes back as `Duplicate`.
pub(crate) async fn post_payment(
    conn: &mut PgConnection,
    payment: &NewPayment<'_>,
) -> Result<PaymentView, PostFailure> {
    let asset_code = payment_asset_code(payment.method)
        .ok_or_else(|| bad("method must be cash, mpesa, bank or other"))?;
    require_open_customer(&mut *conn, payment.tenant_id, payment.customer_id).await?;
    let accounts = account_ids(&mut *conn, payment.tenant_id, &["2100", asset_code]).await?;
    let payment_id = Uuid::new_v4();
    journal::post(
        &mut *conn,
        payment.tenant_id,
        payment.recorded_by,
        &NewEntry {
            idempotency_key: format!("payment:{payment_id}"),
            currency: "KES".into(),
            memo: format!("Payment received ({})", payment.method),
            lines: vec![
                NewLine {
                    account_id: account(&accounts, asset_code)?,
                    debit_minor: payment.amount_minor,
                    credit_minor: 0,
                },
                NewLine {
                    account_id: account(&accounts, "2100")?,
                    debit_minor: 0,
                    credit_minor: payment.amount_minor,
                },
            ],
        },
        None,
    )
    .await?;
    let entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM isp.journal_entries WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(payment.tenant_id)
    .bind(format!("payment:{payment_id}"))
    .fetch_one(&mut *conn)
    .await?;

    // The database stamps the request fingerprint and refuses a future
    // received_at or a closed customer.
    let inserted = sqlx::query_as::<_, PaymentView>(&format!(
        "INSERT INTO isp.payments (tenant_id, id, customer_id, amount_minor, method, \
             external_ref, idempotency_key, request_fingerprint, received_at, recorded_by, \
             journal_entry_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, decode(repeat('00', 32), 'hex'), \
             COALESCE($8::timestamptz, now()), $9, $10) \
         RETURNING {PAYMENT_FIELDS}"
    ))
    .bind(payment.tenant_id)
    .bind(payment_id)
    .bind(payment.customer_id)
    .bind(payment.amount_minor)
    .bind(payment.method)
    .bind(payment.external_ref)
    .bind(payment.idempotency_key)
    .bind(payment.received_at)
    .bind(payment.recorded_by)
    .bind(entry_id)
    .fetch_one(&mut *conn)
    .await;
    let view = match inserted {
        Ok(view) => view,
        Err(error) if is_unique_violation(&error) => return Err(PostFailure::Duplicate),
        Err(error) => return Err(PostFailure::Api(payment_error(error))),
    };

    // The movement credits the wallet under the wallet row lock; the balance
    // and revision are set by the database.
    sqlx::query(
        "INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, \
             balance_after_minor, wallet_revision, payment_id) \
         VALUES ($1, $2, 'payment', $3, 0, 1, $4)",
    )
    .bind(payment.tenant_id)
    .bind(payment.customer_id)
    .bind(payment.amount_minor)
    .bind(payment_id)
    .execute(&mut *conn)
    .await?;
    // Money in the wallet pays the oldest open invoices straight away.
    settlement::settle_customer(
        &mut *conn,
        payment.tenant_id,
        payment.customer_id,
        payment.recorded_by,
    )
    .await?;
    Ok(view)
}

pub async fn record_payment(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
    Json(request): Json<RecordPayment>,
) -> ApiResult<(StatusCode, Json<PaymentView>)> {
    let tenant = ctx.require_tenant(Permission::PaymentsRecord)?;
    if !valid_money(request.amount_minor) {
        return Err(ApiError::BadRequest(format!(
            "amount_minor must be between 1 and {MAX_MONEY_MINOR}"
        )));
    }
    let method = request.method.trim().to_string();
    // Validate the method up front; the posting path looks the account up itself.
    payment_asset_code(&method).ok_or_else(|| bad("method must be cash, mpesa, bank or other"))?;
    let external_ref = match request.external_ref.as_deref() {
        None | Some("") => None,
        Some(value) => Some(
            clean_reference(value).ok_or_else(|| bad("reference must be 1 to 100 characters"))?,
        ),
    };
    if payment_needs_reference(&method) && external_ref.is_none() {
        return Err(bad("an M-Pesa or bank payment needs its receipt reference"));
    }
    let key = clean_key(&request.idempotency_key)?;

    // A concurrent request with the same key or receipt can win the race to
    // the unique index. Then this attempt rolls back and looks again.
    for attempt in 0..2 {
        let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
        auth::revalidate_tenant_mutation(
            &mut tx,
            &ctx,
            tenant.tenant_id,
            Permission::PaymentsRecord,
            false,
        )
        .await?;

        let existing = sqlx::query_as::<_, PaymentView>(&format!(
            "SELECT {PAYMENT_FIELDS} FROM isp.payments \
             WHERE tenant_id = $1 AND (idempotency_key = $2 \
                OR ($3::text IS NOT NULL AND method = $4 AND external_ref = $3)) \
             LIMIT 2"
        ))
        .bind(tenant.tenant_id)
        .bind(&key)
        .bind(&external_ref)
        .bind(&method)
        .fetch_all(&mut *tx)
        .await?;
        if !existing.is_empty() {
            // The same payment again is a replay: return the original. Anything
            // else using this key or receipt is refused.
            let same = existing.len() == 1
                && existing.iter().all(|p| {
                    p.customer_id == customer_id
                        && p.amount_minor == request.amount_minor
                        && p.method == method
                        && p.external_ref == external_ref
                        && request
                            .received_at
                            .is_none_or(|t| t.unix_timestamp() == p.received_at.unix_timestamp())
                });
            tx.rollback().await?;
            return match existing.into_iter().next() {
                Some(payment) if same => Ok((StatusCode::OK, Json(payment))),
                _ => Err(ApiError::Conflict(
                    "that idempotency key or receipt reference was used for a different payment"
                        .into(),
                )),
            };
        }

        let payment = match post_payment(
            &mut tx,
            &NewPayment {
                tenant_id: tenant.tenant_id,
                customer_id,
                amount_minor: request.amount_minor,
                method: &method,
                external_ref: external_ref.as_deref(),
                idempotency_key: &key,
                received_at: request.received_at,
                recorded_by: Some(ctx.user_id),
            },
        )
        .await
        {
            Ok(payment) => payment,
            Err(PostFailure::Duplicate) if attempt == 0 => {
                drop(tx);
                continue;
            }
            Err(PostFailure::Duplicate) => {
                return Err(payment_error_conflict());
            }
            Err(PostFailure::Api(error)) => return Err(error),
        };
        let payment_id = payment.id;
        audit::record(
            &mut tx,
            &AuditEvent::new("payments.record", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("payment", payment_id)
                .ip(meta.ip.as_deref())
                .details(json!({
                    "customer_id": customer_id,
                    "amount_minor": request.amount_minor,
                    "method": method,
                })),
        )
        .await?;
        crate::sms_notices::notify_payment(
            &mut tx,
            &state,
            tenant.tenant_id,
            customer_id,
            payment_id,
            request.amount_minor,
            external_ref.as_deref(),
        )
        .await;
        tx.commit().await.map_err(payment_error)?;
        return Ok((StatusCode::CREATED, Json(payment)));
    }
    Err(ApiError::Conflict(
        "that idempotency key or receipt reference is being used by another request".into(),
    ))
}

/// Database refusals a user can cause, with the database's own wording.
fn payment_error(error: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &error {
        if db.code().as_deref() == Some("22023") {
            return ApiError::BadRequest(db.message().to_string());
        }
        if db.code().as_deref() == Some("23505") {
            return ApiError::Conflict(
                "that idempotency key or receipt reference was already used".into(),
            );
        }
    }
    ApiError::from(error)
}

#[derive(Deserialize)]
pub struct PaymentListQuery {
    pub customer_id: Option<Uuid>,
    /// Keyset cursor: the id of the last payment of the previous page.
    pub before: Option<Uuid>,
    pub limit: Option<i64>,
}

pub async fn list_payments(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<PaymentListQuery>,
) -> ApiResult<Json<Vec<PaymentView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, PaymentView>(&format!(
        "SELECT {PAYMENT_FIELDS} FROM isp.payments \
         WHERE tenant_id = $1 AND ($2::uuid IS NULL OR customer_id = $2) \
           AND ($3::uuid IS NULL OR (received_at, id) < \
                (SELECT received_at, id FROM isp.payments WHERE tenant_id = $1 AND id = $3)) \
         ORDER BY received_at DESC, id DESC LIMIT $4"
    ))
    .bind(tenant.tenant_id)
    .bind(query.customer_id)
    .bind(query.before)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct WalletView {
    pub customer_id: Uuid,
    pub balance_minor: i64,
    pub revision: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

pub async fn get_wallet(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
) -> ApiResult<Json<WalletView>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let wallet = sqlx::query_as::<_, WalletView>(
        "SELECT customer_id, balance_minor, revision, updated_at FROM isp.wallets \
         WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(wallet))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct MovementView {
    pub id: Uuid,
    pub kind: String,
    pub amount_minor: i64,
    pub balance_after_minor: i64,
    pub wallet_revision: i64,
    pub payment_id: Option<Uuid>,
    pub settlement_id: Option<Uuid>,
    pub adjustment_id: Option<Uuid>,
    pub payment_reversal_id: Option<Uuid>,
    pub settlement_reversal_id: Option<Uuid>,
    pub refund_id: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Deserialize)]
pub struct MovementQuery {
    /// Keyset cursor: the wallet revision of the last movement of the
    /// previous page; newer movements come first.
    pub before_revision: Option<i64>,
    pub limit: Option<i64>,
}

pub async fn list_movements(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
    Query(query): Query<MovementQuery>,
) -> ApiResult<Json<Vec<MovementView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, MovementView>(
        "SELECT id, kind, amount_minor, balance_after_minor, wallet_revision, payment_id, \
                settlement_id, adjustment_id, payment_reversal_id, settlement_reversal_id, \
                refund_id, created_at \
           FROM isp.wallet_movements \
          WHERE tenant_id = $1 AND customer_id = $2 \
            AND ($3::bigint IS NULL OR wallet_revision < $3) \
          ORDER BY wallet_revision DESC LIMIT $4",
    )
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .bind(query.before_revision)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct AdjustmentView {
    pub id: Uuid,
    pub customer_id: Uuid,
    pub amount_minor: i64,
    pub reason: String,
    pub created_by: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const ADJUSTMENT_FIELDS: &str = "id, customer_id, amount_minor, reason, created_by, created_at";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdjustWallet {
    /// Positive credits the wallet, negative debits it.
    pub amount_minor: i64,
    pub reason: String,
    pub idempotency_key: String,
}

pub async fn adjust_wallet(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
    Json(request): Json<AdjustWallet>,
) -> ApiResult<(StatusCode, Json<AdjustmentView>)> {
    let tenant = ctx.require_tenant(Permission::WalletAdjust)?;
    if request.amount_minor == 0 || !valid_money(request.amount_minor.saturating_abs()) {
        return Err(ApiError::BadRequest(format!(
            "amount_minor must be non-zero and at most {MAX_MONEY_MINOR} in size"
        )));
    }
    let reason = request.reason.trim().to_string();
    let reason_len = reason.chars().count();
    if !(3..=500).contains(&reason_len) || reason.chars().any(|c| c.is_control() && c != '\n') {
        return Err(bad("a reason of 3 to 500 characters is required"));
    }
    let key = clean_key(&request.idempotency_key)?;

    for attempt in 0..2 {
        let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
        auth::revalidate_tenant_mutation(
            &mut tx,
            &ctx,
            tenant.tenant_id,
            Permission::WalletAdjust,
            false,
        )
        .await?;
        let existing = sqlx::query_as::<_, AdjustmentView>(&format!(
            "SELECT {ADJUSTMENT_FIELDS} FROM isp.wallet_adjustments \
             WHERE tenant_id = $1 AND idempotency_key = $2"
        ))
        .bind(tenant.tenant_id)
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(adjustment) = existing {
            tx.rollback().await?;
            return if adjustment.customer_id == customer_id
                && adjustment.amount_minor == request.amount_minor
                && adjustment.reason == reason
            {
                Ok((StatusCode::OK, Json(adjustment)))
            } else {
                Err(ApiError::Conflict(
                    "that idempotency key was used for a different adjustment".into(),
                ))
            };
        }

        let adjustment = match post_adjustment(
            &mut tx,
            tenant.tenant_id,
            ctx.user_id,
            customer_id,
            request.amount_minor,
            &reason,
            &key,
        )
        .await
        {
            Ok(adjustment) => adjustment,
            Err(AdjustFail::DuplicateKey) if attempt == 0 => {
                drop(tx);
                continue;
            }
            Err(AdjustFail::DuplicateKey) => {
                return Err(ApiError::Conflict(
                    "that idempotency key was already used".into(),
                ))
            }
            Err(AdjustFail::Api(error)) => return Err(error),
        };
        let adjustment_id = adjustment.id;
        audit::record(
            &mut tx,
            &AuditEvent::new("wallet.adjust", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("wallet_adjustment", adjustment_id)
                .ip(meta.ip.as_deref())
                .details(json!({
                    "customer_id": customer_id,
                    "amount_minor": request.amount_minor,
                })),
        )
        .await?;
        tx.commit().await.map_err(adjustment_error)?;
        return Ok((StatusCode::CREATED, Json(adjustment)));
    }
    Err(ApiError::Conflict(
        "that idempotency key is being used by another request".into(),
    ))
}

/// Why a wallet adjustment could not be posted. A duplicate key is the one case a caller may retry.
pub(crate) enum AdjustFail {
    DuplicateKey,
    Api(ApiError),
}
impl From<ApiError> for AdjustFail {
    fn from(error: ApiError) -> Self {
        AdjustFail::Api(error)
    }
}
impl From<sqlx::Error> for AdjustFail {
    fn from(error: sqlx::Error) -> Self {
        AdjustFail::Api(ApiError::from(error))
    }
}

/// Posts one wallet adjustment inside the caller's transaction: the journal entry, the adjustment row (where the
/// database applies the finance limit), the wallet movement and, for a credit, settlement of what the customer owes.
/// The single path for adjustments, used by staff adjustments and by outage compensation.
pub(crate) async fn post_adjustment(
    tx: &mut PgConnection,
    tenant_id: Uuid,
    user_id: Uuid,
    customer_id: Uuid,
    amount_minor: i64,
    reason: &str,
    key: &str,
) -> Result<AdjustmentView, AdjustFail> {
    require_open_customer(tx, tenant_id, customer_id).await?;
    let accounts = account_ids(tx, tenant_id, &["2100", "4900"]).await?;
    let wallets = account(&accounts, "2100")?;
    let adjustments = account(&accounts, "4900")?;
    let size = amount_minor.abs();
    let (debit, credit) = if amount_minor > 0 {
        (adjustments, wallets)
    } else {
        (wallets, adjustments)
    };
    let adjustment_id = Uuid::new_v4();
    let journal_key = format!("adjustment:{adjustment_id}");
    journal::post(
        tx,
        tenant_id,
        Some(user_id),
        &NewEntry {
            idempotency_key: journal_key.clone(),
            currency: "KES".into(),
            memo: "Wallet adjustment".into(),
            lines: vec![
                NewLine {
                    account_id: debit,
                    debit_minor: size,
                    credit_minor: 0,
                },
                NewLine {
                    account_id: credit,
                    debit_minor: 0,
                    credit_minor: size,
                },
            ],
        },
        None,
    )
    .await?;
    let entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM isp.journal_entries WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(tenant_id)
    .bind(&journal_key)
    .fetch_one(&mut *tx)
    .await?;

    // The database applies the finance limit: above it, only an owner may adjust.
    let inserted = sqlx::query_as::<_, AdjustmentView>(&format!(
        "INSERT INTO isp.wallet_adjustments (tenant_id, id, customer_id, amount_minor, \
             reason, created_by, idempotency_key, request_fingerprint, journal_entry_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, decode(repeat('00', 32), 'hex'), $8) \
         RETURNING {ADJUSTMENT_FIELDS}"
    ))
    .bind(tenant_id)
    .bind(adjustment_id)
    .bind(customer_id)
    .bind(amount_minor)
    .bind(reason)
    .bind(user_id)
    .bind(key)
    .bind(entry_id)
    .fetch_one(&mut *tx)
    .await;
    let adjustment = match inserted {
        Ok(adjustment) => adjustment,
        Err(error) if is_unique_violation(&error) => return Err(AdjustFail::DuplicateKey),
        Err(error) => return Err(AdjustFail::Api(adjustment_error(error))),
    };
    sqlx::query(
        "INSERT INTO isp.wallet_movements (tenant_id, customer_id, kind, amount_minor, \
             balance_after_minor, wallet_revision, adjustment_id) \
         VALUES ($1, $2, 'adjustment', $3, 0, 1, $4)",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .bind(amount_minor)
    .bind(adjustment_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| AdjustFail::Api(adjustment_error(e)))?;
    if amount_minor > 0 {
        settlement::settle_customer(tx, tenant_id, customer_id, Some(user_id)).await?;
    }
    Ok(adjustment)
}

/// A debit the wallet cannot cover and an adjustment above the finance limit
/// are the two refusals staff can cause; both are explained.
fn adjustment_error(error: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &error {
        if db.code().as_deref() == Some("42501") && db.message().contains("needs an owner") {
            return ApiError::BadRequest(
                "this adjustment is above the finance limit and needs an owner".into(),
            );
        }
        if db.code().as_deref() == Some("23505") {
            return ApiError::Conflict("that idempotency key was already used".into());
        }
    }
    ApiError::from(error)
}
