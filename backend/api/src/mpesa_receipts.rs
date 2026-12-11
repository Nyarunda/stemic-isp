//! M-Pesa receipt processing (Phase 6C, slice 2, part A).
//!
//! Everything here is independent of Safaricom's wire format: it stores a
//! receipt that something else has authenticated and parsed, decides whether it
//! is verified, and turns a verified production receipt into one payment, once.
//! No Daraja payload is parsed and no Safaricom call is made in this module.
//!
//! Two rules, enforced here and again by database constraints (migration 0037):
//! * a stored receipt is never overwritten or deleted; and
//! * money moves only from a verified production receipt, through the same
//!   payment path staff use, in one transaction that either commits whole or
//!   not at all.

use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::db::{begin_scoped, Scope};
use crate::error::{ApiError, ApiResult};
use crate::routes::billing::{post_payment, NewPayment, PostFailure};
use crate::secrets_store;
use crate::sms_notices;
use crate::state::AppState;

/// Allocation attempts before a receipt is parked for staff.
pub const MAX_ATTEMPTS: i32 = 8;
const WORK_BATCH: i64 = 50;
const MAX_MONEY_MINOR: i64 = 1_000_000_000_000;

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn conflict(message: &str) -> ApiError {
    ApiError::Conflict(message.into())
}

/// Who is acting. `user_id` is `None` for the system worker.
#[derive(Clone, Copy, Default)]
pub struct Actor<'a> {
    pub user_id: Option<Uuid>,
    pub ip: Option<&'a str>,
}

async fn audit_event(
    conn: &mut PgConnection,
    action: &str,
    tenant_id: Uuid,
    actor: Actor<'_>,
    receipt_id: Uuid,
    details: Value,
) -> ApiResult<()> {
    let mut event = AuditEvent::new(action, Outcome::Success)
        .tenant(tenant_id)
        .target("mpesa_receipt", receipt_id)
        .ip(actor.ip)
        .details(details);
    if let Some(user_id) = actor.user_id {
        event = event.actor(user_id);
    }
    audit::record(conn, &event).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    ReceiptConflict,
    VerificationFailed,
    RetriesExhausted,
    ReceiptStuck,
}

impl AlertKind {
    pub fn key(self) -> &'static str {
        match self {
            AlertKind::ReceiptConflict => "receipt_conflict",
            AlertKind::VerificationFailed => "verification_failed",
            AlertKind::RetriesExhausted => "retries_exhausted",
            AlertKind::ReceiptStuck => "receipt_stuck",
        }
    }
}

/// Counts a fault against its (kind, reference) row. Only the first sighting
/// writes an audit event, so a fault that repeats every pass is one alert with
/// a growing count, not a flood. Returns whether this was the first sighting.
pub async fn raise_alert(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    kind: AlertKind,
    reference: &str,
) -> ApiResult<bool> {
    let (occurrences, fresh): (i32, bool) = sqlx::query_as(
        "INSERT INTO isp.mpesa_alerts (tenant_id, kind, reference) VALUES ($1, $2, $3) \
         ON CONFLICT (tenant_id, kind, reference) DO UPDATE \
            SET occurrences = mpesa_alerts.occurrences + 1, last_seen_at = now() \
         RETURNING occurrences, (xmax = 0) AS fresh",
    )
    .bind(tenant_id)
    .bind(kind.key())
    .bind(reference)
    .fetch_one(&mut *conn)
    .await?;
    // Text the owner, at most once an hour per kind and reference: the notice
    // key carries the hour, and the notice table's unique key drops repeats.
    let wording = match kind {
        AlertKind::ReceiptConflict => "has a conflicting copy",
        AlertKind::VerificationFailed => "failed verification",
        AlertKind::RetriesExhausted => "could not be allocated",
        AlertKind::ReceiptStuck => "is still unverified",
    };
    sqlx::query(
        "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body) \
         SELECT $1::uuid, 'mpesa_alert', $2::text || ':' || $3::text || ':' || floor(extract(epoch from now()) / 3600)::bigint::text, \
                s.alert_phone, 'Stemic: M-Pesa receipt ' || $3::text || ' ' || $4::text || '. Open Payments to review.' \
           FROM isp.mpesa_settings s \
          WHERE s.tenant_id = $1 AND s.alert_phone IS NOT NULL \
         ON CONFLICT (tenant_id, kind, event_ref) DO NOTHING",
    )
    .bind(tenant_id)
    .bind(kind.key())
    .bind(reference)
    .bind(wording)
    .execute(&mut *conn)
    .await?;
    if fresh {
        audit::record(
            conn,
            &AuditEvent::new("mpesa.alert", Outcome::Failure)
                .tenant(tenant_id)
                .details(json!({
                    "kind": kind.key(), "reference": reference, "occurrences": occurrences
                })),
        )
        .await?;
    }
    Ok(fresh)
}

// ---------------------------------------------------------------------------
// Storing a receipt
// ---------------------------------------------------------------------------

/// A receipt that something else has already authenticated and parsed.
#[derive(Clone, Debug)]
pub struct NewReceipt {
    pub environment: String,
    pub shortcode: String,
    pub trans_id: String,
    pub trans_time: OffsetDateTime,
    pub amount_minor: i64,
    pub bill_ref: Option<String>,
    pub msisdn_hint: Option<String>,
    pub payload_sha256: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ingested {
    /// A new row, pending verification.
    Stored(Uuid),
    /// The same receipt again: nothing changed.
    Duplicate(Uuid),
    /// The same TransID with different facts: quarantined, original untouched.
    Conflict { receipt_id: Uuid, conflict_id: Uuid },
}

fn valid_trans_id(value: &str) -> bool {
    (8..=20).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

fn valid_shortcode(value: &str) -> bool {
    (5..=7).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit())
}

/// Stores a receipt idempotently. Needs a system-worker scope for the ISP; the
/// caller commits. An existing receipt is never changed.
pub async fn ingest(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt: &NewReceipt,
) -> ApiResult<Ingested> {
    if !["sandbox", "production"].contains(&receipt.environment.as_str()) {
        return Err(bad("environment must be sandbox or production"));
    }
    if !valid_shortcode(&receipt.shortcode) || !valid_trans_id(&receipt.trans_id) {
        return Err(bad("invalid shortcode or transaction id"));
    }
    if !(1..=MAX_MONEY_MINOR).contains(&receipt.amount_minor) {
        return Err(bad("amount out of range"));
    }
    if receipt.trans_time > OffsetDateTime::now_utc() + Duration::minutes(5) {
        return Err(bad("transaction time is in the future"));
    }
    let hash = &receipt.payload_sha256[..];
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO isp.mpesa_receipts (tenant_id, environment, source, shortcode, trans_id, \
             trans_time, amount_minor, bill_ref, msisdn_hint, payload_sha256) \
         VALUES ($1, $2, 'c2b', $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (tenant_id, environment, trans_id) DO NOTHING RETURNING id",
    )
    .bind(tenant_id)
    .bind(&receipt.environment)
    .bind(&receipt.shortcode)
    .bind(&receipt.trans_id)
    .bind(receipt.trans_time)
    .bind(receipt.amount_minor)
    .bind(&receipt.bill_ref)
    .bind(&receipt.msisdn_hint)
    .bind(hash)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = inserted {
        return Ok(Ingested::Stored(id));
    }

    let (id, shortcode, amount, bill_ref): (Uuid, String, i64, Option<String>) = sqlx::query_as(
        "SELECT id, shortcode, amount_minor, bill_ref FROM isp.mpesa_receipts \
          WHERE tenant_id = $1 AND environment = $2 AND trans_id = $3",
    )
    .bind(tenant_id)
    .bind(&receipt.environment)
    .bind(&receipt.trans_id)
    .fetch_one(&mut *conn)
    .await?;
    if shortcode == receipt.shortcode
        && amount == receipt.amount_minor
        && bill_ref == receipt.bill_ref
    {
        return Ok(Ingested::Duplicate(id));
    }

    let (conflict_id, fresh): (Uuid, bool) = sqlx::query_as(
        "INSERT INTO isp.mpesa_receipt_conflicts (tenant_id, environment, trans_id, receipt_id, \
             incoming_shortcode, incoming_amount_minor, incoming_bill_ref, payload_sha256) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (tenant_id, environment, trans_id, payload_sha256) DO UPDATE \
            SET seen_count = mpesa_receipt_conflicts.seen_count + 1, last_seen_at = now() \
         RETURNING id, (xmax = 0) AS fresh",
    )
    .bind(tenant_id)
    .bind(&receipt.environment)
    .bind(&receipt.trans_id)
    .bind(id)
    .bind(&receipt.shortcode)
    .bind(receipt.amount_minor)
    .bind(&receipt.bill_ref)
    .bind(hash)
    .fetch_one(&mut *conn)
    .await?;
    if fresh {
        audit_event(
            conn,
            "mpesa.receipt_conflict",
            tenant_id,
            Actor::default(),
            id,
            json!({ "conflict_id": conflict_id, "environment": receipt.environment }),
        )
        .await?;
        raise_alert(
            conn,
            tenant_id,
            AlertKind::ReceiptConflict,
            &receipt.trans_id,
        )
        .await?;
    }
    Ok(Ingested::Conflict {
        receipt_id: id,
        conflict_id,
    })
}

// ---------------------------------------------------------------------------
// Reading and locking a receipt
// ---------------------------------------------------------------------------

#[derive(sqlx::FromRow, Clone, Debug)]
pub struct ReceiptRow {
    pub id: Uuid,
    pub environment: String,
    pub shortcode: String,
    pub trans_id: String,
    pub trans_time: OffsetDateTime,
    pub amount_minor: i64,
    pub bill_ref: Option<String>,
    pub verification: String,
    pub verified_via: Option<String>,
    pub verified_by: Option<Uuid>,
    pub allocation: String,
    pub customer_id: Option<Uuid>,
    pub payment_id: Option<Uuid>,
}

const ROW_FIELDS: &str =
    "id, environment, shortcode, trans_id, trans_time, amount_minor, bill_ref, \
    verification, verified_via, verified_by, allocation, customer_id, payment_id";

async fn lock_receipt(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
) -> ApiResult<ReceiptRow> {
    sqlx::query_as::<_, ReceiptRow>(&format!(
        "SELECT {ROW_FIELDS} FROM isp.mpesa_receipts WHERE tenant_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(tenant_id)
    .bind(receipt_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)
}

// ---------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------

/// Safaricom's own answer about a transaction, already parsed by whatever
/// authenticated it. `tenant_id` and `environment` say which ISP and
/// environment the answer was authenticated for.
#[derive(Clone, Debug)]
pub struct StatusResult {
    pub tenant_id: Uuid,
    pub environment: String,
    pub receipt_no: String,
    pub amount_minor: i64,
    pub shortcode: String,
    pub success: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StatusOutcome {
    Verified,
    /// The answer did not establish all five facts; the receipt is parked.
    Failed,
    /// Already verified: nothing changed.
    AlreadyVerified,
}

/// Applies a transaction-status answer to a pending receipt. The receipt is
/// verified only if the answer establishes all five facts: the reference, a
/// success status, the amount, the receiving shortcode, and the right ISP and
/// environment. Anything else parks the receipt for staff and raises an alert.
pub async fn apply_status_result(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
    result: &StatusResult,
) -> ApiResult<StatusOutcome> {
    let row = lock_receipt(&mut *conn, tenant_id, receipt_id).await?;
    if row.verification == "verified" {
        return Ok(StatusOutcome::AlreadyVerified);
    }
    if row.verification != "pending" {
        return Err(conflict("only a pending receipt takes a status result"));
    }
    let agrees = result.success
        && result.tenant_id == tenant_id
        && result.environment == row.environment
        && result.receipt_no == row.trans_id
        && result.amount_minor == row.amount_minor
        && result.shortcode == row.shortcode;
    // A refusal carries no facts worth checking; it fails the receipt either way.
    if result.success
        && (!(1..=MAX_MONEY_MINOR).contains(&result.amount_minor)
            || !valid_shortcode(&result.shortcode))
    {
        return Err(bad("the status result is not valid"));
    }
    if agrees {
        sqlx::query(
            "UPDATE isp.mpesa_receipts SET verification = 'verified', verified_via = \
                 'transaction_status', verified_at = now(), ts_receipt_no = $3, \
                 ts_amount_minor = $4, ts_shortcode = $5, ts_success = true, \
                 ts_checked_at = now(), last_error = NULL, next_attempt_at = now() \
              WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(receipt_id)
        .bind(&result.receipt_no)
        .bind(result.amount_minor)
        .bind(&result.shortcode)
        .execute(&mut *conn)
        .await?;
        audit_event(
            conn,
            "mpesa.receipt.verify",
            tenant_id,
            Actor::default(),
            receipt_id,
            json!({ "via": "transaction_status" }),
        )
        .await?;
        return Ok(StatusOutcome::Verified);
    }

    // Not established: keep what Safaricom said for the investigation, park the
    // receipt, and tell the owner. Nothing is credited.
    let code = if !result.success {
        "status_unsuccessful"
    } else {
        "status_mismatch"
    };
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET verification = 'failed', ts_receipt_no = $3, \
             ts_amount_minor = $4, ts_shortcode = $5, ts_success = $6, ts_checked_at = now(), \
             last_error = $7, \
             allocation = CASE WHEN allocation = 'unmatched' THEN 'held' ELSE allocation END, \
             hold_reason = CASE WHEN allocation = 'unmatched' THEN 'verification_failed' \
                                ELSE hold_reason END \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(&result.receipt_no)
    .bind(result.amount_minor)
    .bind(&result.shortcode)
    .bind(result.success)
    .bind(code)
    .execute(&mut *conn)
    .await?;
    audit_event(
        conn,
        "mpesa.receipt.status_failed",
        tenant_id,
        Actor::default(),
        receipt_id,
        json!({ "reason": code }),
    )
    .await?;
    raise_alert(
        conn,
        tenant_id,
        AlertKind::VerificationFailed,
        &row.trans_id,
    )
    .await?;
    Ok(StatusOutcome::Failed)
}

/// Staff verification: a fallback when Safaricom's answer cannot be had. Needs
/// the caller to hold `payments.verify` (checked by the route). Evidence and a
/// reason are mandatory, the person must never have set this ISP's M-Pesa
/// credentials, and a sandbox receipt cannot be verified by hand.
pub async fn staff_verify(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
    verifier: Uuid,
    evidence: &str,
    reason: &str,
    ip: Option<&str>,
) -> ApiResult<()> {
    let evidence = evidence.trim();
    let reason = reason.trim();
    if !(3..=200).contains(&evidence.chars().count()) {
        return Err(bad("evidence must be 3 to 200 characters"));
    }
    if !(3..=500).contains(&reason.chars().count()) {
        return Err(bad("a reason of 3 to 500 characters is required"));
    }
    let row = lock_receipt(&mut *conn, tenant_id, receipt_id).await?;
    if row.environment != "production" {
        return Err(bad(
            "sandbox receipts are dry-run only and are not verified by hand",
        ));
    }
    if row.verification == "verified" {
        return Err(conflict("this receipt is already verified"));
    }
    let set_credentials: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.audit_log WHERE tenant_id = $1 \
            AND action = 'mpesa.credentials.put' AND outcome = 'success' \
            AND actor_user_id = $2)",
    )
    .bind(tenant_id)
    .bind(verifier)
    .fetch_one(&mut *conn)
    .await?;
    if set_credentials {
        return Err(conflict(
            "someone who has set this ISP's M-Pesa credentials cannot verify receipts",
        ));
    }
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET verification = 'verified', verified_via = 'staff', \
             verified_by = $3, verification_reason = $4, evidence_ref = $5, verified_at = now(), \
             last_error = NULL, next_attempt_at = now() \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(verifier)
    .bind(reason)
    .bind(evidence)
    .execute(&mut *conn)
    .await?;
    audit_event(
        conn,
        "mpesa.receipt.verify",
        tenant_id,
        Actor {
            user_id: Some(verifier),
            ip,
        },
        receipt_id,
        json!({ "via": "staff" }),
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Allocation
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub enum Allocated {
    Matched {
        payment_id: Uuid,
        customer_id: Uuid,
    },
    /// Already matched to this customer: nothing changed.
    AlreadyMatched {
        payment_id: Uuid,
        customer_id: Uuid,
    },
}

struct Shortcodes {
    environment: String,
    enabled: bool,
    paybill: Option<String>,
    till: Option<String>,
}

async fn load_settings(conn: &mut PgConnection, tenant_id: Uuid) -> ApiResult<Option<Shortcodes>> {
    let row: Option<(String, bool, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT environment, enabled, paybill_shortcode, till_number \
           FROM isp.mpesa_settings WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|(environment, enabled, paybill, till)| Shortcodes {
        environment,
        enabled,
        paybill,
        till,
    }))
}

/// Production processing is possible only when the owner has switched M-Pesa on
/// for production, the receipt's shortcode is this ISP's own, and production
/// credentials are stored. Missing configuration never enables it.
async fn production_ready(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    shortcode: &str,
) -> ApiResult<bool> {
    let Some(settings) = load_settings(&mut *conn, tenant_id).await? else {
        return Ok(false);
    };
    if settings.environment != "production" || !settings.enabled {
        return Ok(false);
    }
    if settings.paybill.as_deref() != Some(shortcode) && settings.till.as_deref() != Some(shortcode)
    {
        return Ok(false);
    }
    let names = secrets_store::list(&mut *conn, tenant_id).await?;
    let wanted = crate::routes::mpesa::secret_name("production");
    Ok(names.iter().any(|secret| secret.name == wanted))
}

/// Turns a verified production receipt into one payment for `customer_id`, and
/// marks it matched, in the caller's transaction. Replay-safe: matching an
/// already matched receipt to the same customer changes nothing. `assigned_by`
/// is the staff member, or `None` for the worker.
pub async fn allocate(
    conn: &mut PgConnection,
    state: &AppState,
    tenant_id: Uuid,
    receipt_id: Uuid,
    customer_id: Uuid,
    actor: Actor<'_>,
    reason: Option<&str>,
) -> ApiResult<Allocated> {
    let row = lock_receipt(&mut *conn, tenant_id, receipt_id).await?;
    if row.allocation == "matched" {
        return match (row.customer_id, row.payment_id) {
            (Some(existing), Some(payment_id)) if existing == customer_id => {
                Ok(Allocated::AlreadyMatched {
                    payment_id,
                    customer_id,
                })
            }
            _ => Err(conflict(
                "this receipt is already allocated to another customer",
            )),
        };
    }
    if row.environment != "production" {
        return Err(bad(
            "sandbox receipts are dry-run only and never create payments",
        ));
    }
    if row.verification != "verified" {
        return Err(conflict(
            "a receipt must be verified before it is allocated",
        ));
    }
    if row.allocation != "unmatched" {
        return Err(conflict("release a held receipt before allocating it"));
    }
    if let (Some(user), Some(verifier), Some("staff")) =
        (actor.user_id, row.verified_by, row.verified_via.as_deref())
    {
        if user == verifier {
            return Err(conflict(
                "the person who verified a receipt cannot also allocate it",
            ));
        }
    }
    if !production_ready(&mut *conn, tenant_id, &row.shortcode).await? {
        return Err(conflict(
            "M-Pesa is not enabled for production for this ISP",
        ));
    }
    let reason = match reason.map(str::trim) {
        Some(text) if !(3..=500).contains(&text.chars().count()) => {
            return Err(bad("a reason of 3 to 500 characters is required"))
        }
        other => other,
    };

    let key = format!("mpesa:{receipt_id}");
    let existing: Option<(Uuid, Uuid, i64, String)> = sqlx::query_as(
        "SELECT id, customer_id, amount_minor, idempotency_key FROM isp.payments \
          WHERE tenant_id = $1 AND method = 'mpesa' AND (external_ref = $2 OR idempotency_key = $3)",
    )
    .bind(tenant_id)
    .bind(&row.trans_id)
    .bind(&key)
    .fetch_optional(&mut *conn)
    .await?;
    let payment_id = match existing {
        Some((payment_id, payment_customer, amount, payment_key)) => {
            // A payment with this key already exists (an earlier attempt that
            // was cut short): link it. Any other payment with this receipt
            // number was recorded by hand, and crediting again would double it.
            if payment_key != key || payment_customer != customer_id || amount != row.amount_minor {
                return Err(conflict(
                    "a payment with this M-Pesa receipt number already exists",
                ));
            }
            payment_id
        }
        None => {
            let posted = post_payment(
                &mut *conn,
                &NewPayment {
                    tenant_id,
                    customer_id,
                    amount_minor: row.amount_minor,
                    method: "mpesa",
                    external_ref: Some(row.trans_id.as_str()),
                    idempotency_key: &key,
                    received_at: Some(row.trans_time),
                    recorded_by: actor.user_id,
                },
            )
            .await
            .map_err(|failure| match failure {
                PostFailure::Duplicate => {
                    conflict("a payment with this M-Pesa receipt number already exists")
                }
                PostFailure::Api(error) => error,
            })?;
            posted.id
        }
    };

    let updated = sqlx::query(
        "UPDATE isp.mpesa_receipts SET allocation = 'matched', customer_id = $3, \
             payment_id = $4, matched_at = now(), assigned_by = $5, allocation_reason = $6, \
             hold_reason = NULL, last_error = NULL \
          WHERE tenant_id = $1 AND id = $2 AND allocation = 'unmatched'",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(customer_id)
    .bind(payment_id)
    .bind(actor.user_id)
    .bind(reason)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(conflict("the receipt changed while it was being allocated"));
    }
    audit_event(
        conn,
        "mpesa.receipt.allocate",
        tenant_id,
        actor,
        receipt_id,
        json!({
            "customer_id": customer_id,
            "payment_id": payment_id,
            "amount_minor": row.amount_minor,
            "automatic": actor.user_id.is_none(),
        }),
    )
    .await?;
    sms_notices::notify_payment(
        &mut *conn,
        state,
        tenant_id,
        customer_id,
        payment_id,
        row.amount_minor,
        Some(row.trans_id.as_str()),
    )
    .await;
    Ok(Allocated::Matched {
        payment_id,
        customer_id,
    })
}

// ---------------------------------------------------------------------------
// Staff queue actions that never touch money
// ---------------------------------------------------------------------------

fn clean_reason(reason: &str) -> ApiResult<&str> {
    let reason = reason.trim();
    if (3..=500).contains(&reason.chars().count()) {
        Ok(reason)
    } else {
        Err(bad("a reason of 3 to 500 characters is required"))
    }
}

/// Parks an unmatched receipt with a reason.
pub async fn hold(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
    actor: Actor<'_>,
    reason: &str,
) -> ApiResult<()> {
    let reason = clean_reason(reason)?;
    let row = lock_receipt(&mut *conn, tenant_id, receipt_id).await?;
    if row.allocation != "unmatched" {
        return Err(conflict("only an unmatched receipt can be held"));
    }
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET allocation = 'held', hold_reason = $3 \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(reason)
    .execute(&mut *conn)
    .await?;
    audit_event(
        conn,
        "mpesa.receipt.hold",
        tenant_id,
        actor,
        receipt_id,
        json!({}),
    )
    .await
}

/// Returns a held receipt to matching. A receipt whose verification failed
/// stays held until a person verifies it with evidence.
pub async fn release(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
    actor: Actor<'_>,
    reason: &str,
) -> ApiResult<()> {
    let reason = clean_reason(reason)?;
    let row = lock_receipt(&mut *conn, tenant_id, receipt_id).await?;
    if row.allocation != "held" {
        return Err(conflict("only a held receipt can be released"));
    }
    if row.verification == "failed" {
        return Err(conflict(
            "a receipt whose verification failed must be verified with evidence first",
        ));
    }
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET allocation = 'unmatched', hold_reason = NULL, \
             allocation_reason = $3, attempts = 0, last_error = NULL, next_attempt_at = now() \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(reason)
    .execute(&mut *conn)
    .await?;
    audit_event(
        conn,
        "mpesa.receipt.release",
        tenant_id,
        actor,
        receipt_id,
        json!({}),
    )
    .await
}

/// Marks a receipt "not ours". No financial effect; the row is kept.
pub async fn dismiss(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
    actor: Actor<'_>,
    reason: &str,
) -> ApiResult<()> {
    let reason = clean_reason(reason)?;
    let row = lock_receipt(&mut *conn, tenant_id, receipt_id).await?;
    if row.allocation != "unmatched" && row.allocation != "held" {
        return Err(conflict(
            "only an unmatched or held receipt can be dismissed",
        ));
    }
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET allocation = 'dismissed', hold_reason = NULL, \
             allocation_reason = $3, assigned_by = $4 \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(reason)
    .bind(actor.user_id)
    .execute(&mut *conn)
    .await?;
    audit_event(
        conn,
        "mpesa.receipt.dismiss",
        tenant_id,
        actor,
        receipt_id,
        json!({ "amount_minor": row.amount_minor }),
    )
    .await
}

/// Resolves a quarantined conflict. It changes no receipt: it records that a
/// person looked and what they decided.
pub async fn resolve_conflict(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    conflict_id: Uuid,
    resolver: Uuid,
    reason: &str,
    ip: Option<&str>,
) -> ApiResult<()> {
    let reason = clean_reason(reason)?;
    let receipt_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE isp.mpesa_receipt_conflicts SET state = 'resolved', resolved_by = $3, \
             resolution_reason = $4, resolved_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND state = 'open' RETURNING receipt_id",
    )
    .bind(tenant_id)
    .bind(conflict_id)
    .bind(resolver)
    .bind(reason)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(receipt_id) = receipt_id else {
        return Err(ApiError::NotFound);
    };
    audit_event(
        conn,
        "mpesa.conflict.resolve",
        tenant_id,
        Actor {
            user_id: Some(resolver),
            ip,
        },
        receipt_id,
        json!({ "conflict_id": conflict_id }),
    )
    .await
}

// ---------------------------------------------------------------------------
// Matching and the background worker
// ---------------------------------------------------------------------------

/// A customer-typed account reference: spaces and hyphens removed, then it must
/// be exactly the seven digits of an account number.
pub fn normalize_account_ref(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (cleaned.len() == 7 && cleaned.bytes().all(|b| b.is_ascii_digit())).then_some(cleaned)
}

async fn customer_by_account(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    account: &str,
) -> ApiResult<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM isp.customers WHERE tenant_id = $1 AND account_number = $2 \
            AND status <> 'closed' AND erased_at IS NULL",
    )
    .bind(tenant_id)
    .bind(account)
    .fetch_optional(&mut *conn)
    .await?)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub allocated: usize,
    pub held: usize,
    pub waiting: usize,
    pub skipped: usize,
    pub failed: usize,
}

enum Step {
    Skipped,
    Allocated,
    Held,
    Waiting,
}

fn worker_scope(tenant_id: Uuid) -> Scope {
    Scope {
        tenant_id: Some(tenant_id),
        system_worker: true,
        ..Scope::default()
    }
}

/// One bounded pass over receipts that need work. Safe to run often and from
/// several instances at once: each receipt is taken with `FOR UPDATE SKIP
/// LOCKED`, so two workers never handle the same receipt, and allocation is
/// idempotent anyway.
pub async fn run_once(state: &AppState) -> ApiResult<Report> {
    let mut tx = begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT tenant_id, id FROM isp.mpesa_receipts \
          WHERE allocation = 'unmatched' AND verification IN ('pending', 'verified') \
            AND next_attempt_at <= now() ORDER BY next_attempt_at, id LIMIT $1",
    )
    .bind(WORK_BATCH)
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;

    let mut report = Report::default();
    for (tenant_id, receipt_id) in due {
        match process_one(state, tenant_id, receipt_id).await {
            Ok(Step::Skipped) => report.skipped += 1,
            Ok(Step::Allocated) => report.allocated += 1,
            Ok(Step::Held) => report.held += 1,
            Ok(Step::Waiting) => report.waiting += 1,
            Err(error) => {
                tracing::warn!(%error, %receipt_id, "M-Pesa receipt pass failed");
                report.failed += 1;
                if let Err(error) = record_failure(state, tenant_id, receipt_id).await {
                    tracing::warn!(%error, %receipt_id, "M-Pesa failure was not recorded");
                }
            }
        }
    }
    Ok(report)
}

async fn reschedule(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    receipt_id: Uuid,
    minutes: i32,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE isp.mpesa_receipts SET next_attempt_at = now() + make_interval(mins => $3) \
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .bind(minutes)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn process_one(state: &AppState, tenant_id: Uuid, receipt_id: Uuid) -> ApiResult<Step> {
    let mut tx = begin_scoped(&state.pool, &worker_scope(tenant_id)).await?;
    let row = sqlx::query_as::<_, ReceiptRow>(&format!(
        "SELECT {ROW_FIELDS} FROM isp.mpesa_receipts \
          WHERE tenant_id = $1 AND id = $2 AND allocation = 'unmatched' \
            AND verification IN ('pending', 'verified') AND next_attempt_at <= now() \
          FOR UPDATE SKIP LOCKED"
    ))
    .bind(tenant_id)
    .bind(receipt_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(Step::Skipped);
    };
    let settings = load_settings(&mut tx, tenant_id).await?;
    let paybill = settings.as_ref().and_then(|s| s.paybill.clone());
    let till = settings.as_ref().and_then(|s| s.till.clone());

    // Sandbox is a dry run: note which customer a real receipt would have gone
    // to, and never create a payment, a journal entry or a wallet credit.
    if row.environment == "sandbox" {
        // Receipt is already locked. Match only an exact checkout-linked receipt
        // or the unique stored account reference, with the same order price.
        // Late receipts remain eligible even after the request has expired.
        if row.verification == "verified" {
            let matched: Option<(Uuid, Uuid)> = sqlx::query_as(
                "SELECT s.id,s.order_id FROM isp.mpesa_stk_requests s
                 JOIN isp.hotspot_orders o ON (o.tenant_id,o.id)=(s.tenant_id,s.order_id)
                 WHERE s.tenant_id=$1 AND s.amount_minor=$3 AND s.shortcode=$4
                   AND o.gross_minor=$3 AND o.status='pending'
                   AND (s.receipt_id=$2 OR (s.receipt_id IS NULL AND s.account_reference=$5
                     AND s.state IN ('created','sent','expired')))
                   AND NOT EXISTS (SELECT 1 FROM isp.mpesa_simulated_fulfilments f
                     WHERE f.tenant_id=s.tenant_id AND (f.order_id=s.order_id OR f.receipt_id=$2))
                 ORDER BY (s.receipt_id IS NOT NULL) DESC,s.id LIMIT 1 FOR UPDATE OF s",
            )
            .bind(tenant_id)
            .bind(receipt_id)
            .bind(row.amount_minor)
            .bind(&row.shortcode)
            .bind(&row.bill_ref)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((request_id, order_id)) = matched {
                sqlx::query("UPDATE isp.mpesa_stk_requests SET receipt_id=$3,state='answered',updated_at=now()
                             WHERE tenant_id=$1 AND id=$2")
                    .bind(tenant_id).bind(request_id).bind(receipt_id).execute(&mut *tx).await?;
                let inserted = sqlx::query(
                    "INSERT INTO isp.mpesa_simulated_fulfilments (tenant_id,order_id,request_id,receipt_id)
                     VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
                    .bind(tenant_id).bind(order_id).bind(request_id).bind(receipt_id)
                    .execute(&mut *tx).await?;
                if inserted.rows_affected() == 1 {
                    audit_event(
                        &mut tx,
                        "mpesa.stk.simulated",
                        tenant_id,
                        Actor::default(),
                        receipt_id,
                        json!({"order_id":order_id}),
                    )
                    .await?;
                }
                reschedule(&mut tx, tenant_id, receipt_id, 1440).await?;
                tx.commit().await?;
                return Ok(Step::Waiting);
            }
        }
        if paybill.as_deref() == Some(row.shortcode.as_str()) {
            if let Some(account) = row.bill_ref.as_deref().and_then(normalize_account_ref) {
                if let Some(customer) = customer_by_account(&mut tx, tenant_id, &account).await? {
                    sqlx::query(
                        "UPDATE isp.mpesa_receipts SET simulated_customer_id = $3 \
                          WHERE tenant_id = $1 AND id = $2 AND simulated_customer_id IS NULL",
                    )
                    .bind(tenant_id)
                    .bind(receipt_id)
                    .bind(customer)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        reschedule(&mut tx, tenant_id, receipt_id, 1440).await?;
        tx.commit().await?;
        return Ok(Step::Waiting);
    }

    // Production, not yet verified: wait, and say so if it waits too long.
    if row.verification != "verified" {
        let stuck: bool = sqlx::query_scalar(
            "SELECT created_at < now() - interval '1 hour' FROM isp.mpesa_receipts \
              WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(receipt_id)
        .fetch_one(&mut *tx)
        .await?;
        if stuck {
            raise_alert(&mut tx, tenant_id, AlertKind::ReceiptStuck, &row.trans_id).await?;
        }
        reschedule(&mut tx, tenant_id, receipt_id, 5).await?;
        tx.commit().await?;
        return Ok(Step::Waiting);
    }

    // Verified production receipt. The integration must be on for production.
    if !production_ready(&mut tx, tenant_id, &row.shortcode).await? {
        sqlx::query(
            "UPDATE isp.mpesa_receipts SET allocation = 'held', hold_reason = \
                 'integration_disabled' WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(receipt_id)
        .execute(&mut *tx)
        .await?;
        audit_event(
            &mut tx,
            "mpesa.receipt.hold",
            tenant_id,
            Actor::default(),
            receipt_id,
            json!({ "reason": "integration_disabled" }),
        )
        .await?;
        tx.commit().await?;
        return Ok(Step::Held);
    }

    // Only a Paybill receipt has an account number. A Till receipt is matched
    // by a person, never by phone number alone.
    let is_paybill = paybill.as_deref() == Some(row.shortcode.as_str());
    let is_till = till.as_deref() == Some(row.shortcode.as_str()) && !is_paybill;
    if is_till || !is_paybill {
        reschedule(&mut tx, tenant_id, receipt_id, 1440).await?;
        tx.commit().await?;
        return Ok(Step::Waiting);
    }
    let customer = match row.bill_ref.as_deref().and_then(normalize_account_ref) {
        Some(account) => customer_by_account(&mut tx, tenant_id, &account).await?,
        None => None,
    };
    let Some(customer) = customer else {
        // Nobody to match yet: it stays in the staff queue, and is looked at
        // again in an hour in case the customer is created in the meantime.
        reschedule(&mut tx, tenant_id, receipt_id, 60).await?;
        tx.commit().await?;
        return Ok(Step::Waiting);
    };
    allocate(
        &mut tx,
        state,
        tenant_id,
        receipt_id,
        customer,
        Actor::default(),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(Step::Allocated)
}

/// After a failed pass (already rolled back): count the attempt, back off, and
/// after too many, park the receipt for staff and alert. The receipt keeps its
/// state, so the next pass resumes from the beginning safely.
async fn record_failure(state: &AppState, tenant_id: Uuid, receipt_id: Uuid) -> ApiResult<()> {
    let mut tx = begin_scoped(&state.pool, &worker_scope(tenant_id)).await?;
    let updated: Option<(i32, String)> = sqlx::query_as(
        "UPDATE isp.mpesa_receipts SET attempts = LEAST(attempts + 1, 20), \
             last_error = 'allocation_failed', \
             next_attempt_at = now() + make_interval(mins => LEAST(power(2, attempts + 1)::int, 240)) \
          WHERE tenant_id = $1 AND id = $2 AND allocation = 'unmatched' \
          RETURNING attempts, trans_id",
    )
    .bind(tenant_id)
    .bind(receipt_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((attempts, trans_id)) = updated {
        if attempts >= MAX_ATTEMPTS {
            sqlx::query(
                "UPDATE isp.mpesa_receipts SET allocation = 'held', hold_reason = \
                     'retries_exhausted' WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant_id)
            .bind(receipt_id)
            .execute(&mut *tx)
            .await?;
            audit_event(
                &mut tx,
                "mpesa.receipt.hold",
                tenant_id,
                Actor::default(),
                receipt_id,
                json!({ "reason": "retries_exhausted" }),
            )
            .await?;
            raise_alert(&mut tx, tenant_id, AlertKind::RetriesExhausted, &trans_id).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Reconciliation
// ---------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
pub struct StateTotal {
    pub environment: String,
    pub verification: String,
    pub allocation: String,
    pub receipts: i64,
    pub amount_minor: i64,
}

#[derive(Serialize)]
pub struct Reconciliation {
    pub by_state: Vec<StateTotal>,
    /// Receipts matched in the period, the payments created from them, and the
    /// net debit those payments made on journal account 1020. All three agree
    /// unless something is wrong.
    pub matched_minor: i64,
    pub payments_minor: i64,
    pub journal_1020_minor: i64,
    /// Verified production receipts not yet matched to anyone.
    pub verified_unallocated: i64,
    pub verified_unallocated_minor: i64,
    pub open_conflicts: i64,
    /// Short codes for anything that does not add up.
    pub exceptions: Vec<String>,
}

pub async fn reconciliation(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> ApiResult<Reconciliation> {
    let by_state = sqlx::query_as::<_, StateTotal>(
        "SELECT environment, verification, allocation, count(*)::bigint AS receipts, \
                COALESCE(sum(amount_minor), 0)::bigint AS amount_minor \
           FROM isp.mpesa_receipts \
          WHERE tenant_id = $1 AND created_at >= $2 AND created_at < $3 \
          GROUP BY environment, verification, allocation ORDER BY 1, 2, 3",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_all(&mut *conn)
    .await?;
    let (matched_minor, payments_minor): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(sum(r.amount_minor), 0)::bigint, COALESCE(sum(p.amount_minor), 0)::bigint \
           FROM isp.mpesa_receipts r \
           JOIN isp.payments p ON p.tenant_id = r.tenant_id AND p.id = r.payment_id \
          WHERE r.tenant_id = $1 AND r.allocation = 'matched' \
            AND r.matched_at >= $2 AND r.matched_at < $3",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_one(&mut *conn)
    .await?;
    let journal_1020_minor: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(l.debit_minor - l.credit_minor), 0)::bigint \
           FROM isp.mpesa_receipts r \
           JOIN isp.payments p ON p.tenant_id = r.tenant_id AND p.id = r.payment_id \
           JOIN isp.journal_lines l ON l.tenant_id = p.tenant_id AND l.entry_id = p.journal_entry_id \
           JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id \
                AND a.code = '1020' \
          WHERE r.tenant_id = $1 AND r.allocation = 'matched' \
            AND r.matched_at >= $2 AND r.matched_at < $3",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_one(&mut *conn)
    .await?;
    let (verified_unallocated, verified_unallocated_minor): (i64, i64) = sqlx::query_as(
        "SELECT count(*)::bigint, COALESCE(sum(amount_minor), 0)::bigint \
           FROM isp.mpesa_receipts \
          WHERE tenant_id = $1 AND environment = 'production' AND verification = 'verified' \
            AND allocation IN ('unmatched', 'held')",
    )
    .bind(tenant_id)
    .fetch_one(&mut *conn)
    .await?;
    let open_conflicts: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM isp.mpesa_receipt_conflicts \
          WHERE tenant_id = $1 AND state = 'open'",
    )
    .bind(tenant_id)
    .fetch_one(&mut *conn)
    .await?;

    let mut exceptions = Vec::new();
    if matched_minor != payments_minor || matched_minor != journal_1020_minor {
        exceptions.push("matched_totals_differ".to_string());
    }
    if verified_unallocated > 0 {
        exceptions.push("verified_receipts_unallocated".to_string());
    }
    if open_conflicts > 0 {
        exceptions.push("open_conflicts".to_string());
    }
    Ok(Reconciliation {
        by_state,
        matched_minor,
        payments_minor,
        journal_1020_minor,
        verified_unallocated,
        verified_unallocated_minor,
        open_conflicts,
        exceptions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_references_are_cleaned_and_strict() {
        assert_eq!(
            normalize_account_ref("1234 567").as_deref(),
            Some("1234567")
        );
        assert_eq!(
            normalize_account_ref("123-45-67").as_deref(),
            Some("1234567")
        );
        assert_eq!(normalize_account_ref("123456"), None);
        assert_eq!(normalize_account_ref("12345678"), None);
        assert_eq!(normalize_account_ref("12345a7"), None);
        assert_eq!(normalize_account_ref(""), None);
    }

    #[test]
    fn transaction_ids_are_uppercase_alphanumerics() {
        assert!(valid_trans_id("RGH7K2LMNP"));
        assert!(!valid_trans_id("rgh7k2lmnp"));
        assert!(!valid_trans_id("SHORT1"));
        assert!(!valid_trans_id("RGH7K2LMNP-1"));
    }
}
