//! SMS receipts and notices (Phase 8, slice 1).
//!
//! A notice is queued inside the transaction of the payment, pass or voucher
//! it reports, so it exists if and only if that change committed, and it is
//! never lost or duplicated (one per ISP, kind and event). A worker sends them
//! afterwards through the ISP's own provider account. Queueing can never fail
//! the business change: it runs in a savepoint and any error is swallowed.
//!
//! Message texts are fixed templates filled only with the ISP's short brand,
//! an amount, a date, a plan length and a reference. No names, no codes, no
//! credentials.

use sqlx::PgConnection;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::db::{begin_scoped, Scope};
use crate::secrets_store;
use crate::sms::{self, Outcome, ProviderCredentials};
use crate::state::AppState;

pub const SECRET_NAME: &str = "sms.provider";
const BATCH: i64 = 20;
const MAX_ATTEMPTS: i32 = 3;
const RETENTION_DAYS: i32 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    PaymentReceipt,
    HotspotPass,
    Test,
    InvoiceDue,
    InvoiceOverdue,
    SubscriptionExpiry,
    MpesaAlert,
    TicketEscalation,
    NetworkAlert,
    Campaign,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::PaymentReceipt => "payment_receipt",
            Kind::HotspotPass => "hotspot_pass",
            Kind::Test => "test",
            Kind::InvoiceDue => "invoice_due",
            Kind::InvoiceOverdue => "invoice_overdue",
            Kind::SubscriptionExpiry => "subscription_expiry",
            Kind::MpesaAlert => "mpesa_alert",
            Kind::TicketEscalation => "ticket_escalation",
            Kind::NetworkAlert => "network_alert",
            Kind::Campaign => "campaign",
        }
    }

    pub fn from_key(key: &str) -> Option<Kind> {
        Some(match key {
            "payment_receipt" => Kind::PaymentReceipt,
            "hotspot_pass" => Kind::HotspotPass,
            "test" => Kind::Test,
            "invoice_due" => Kind::InvoiceDue,
            "invoice_overdue" => Kind::InvoiceOverdue,
            "subscription_expiry" => Kind::SubscriptionExpiry,
            "mpesa_alert" => Kind::MpesaAlert,
            "ticket_escalation" => Kind::TicketEscalation,
            "network_alert" => Kind::NetworkAlert,
            "campaign" => Kind::Campaign,
            _ => return None,
        })
    }

    /// Reminders are scheduled, not triggered by a payment: they wait out the
    /// night, stay under part of the daily limit and are re-checked when sent.
    pub fn is_reminder(self) -> bool {
        matches!(
            self,
            Kind::InvoiceDue | Kind::InvoiceOverdue | Kind::SubscriptionExpiry | Kind::Campaign
        )
    }
}

/// One ISP's SMS settings, as the scan and the sender read them.
#[derive(sqlx::FromRow)]
struct Row {
    brand: String,
    enabled: bool,
    sender_id: Option<String>,
    daily_cap: i32,
    receipts_enabled: bool,
    passes_enabled: bool,
    invoice_due_enabled: bool,
    invoice_overdue_enabled: bool,
    expiry_enabled: bool,
    due_days_before: i32,
    overdue_days_after: i32,
    expiry_days_before: i32,
}

const ROW_SQL: &str = "SELECT brand, enabled, sender_id, daily_cap, receipts_enabled, \
    passes_enabled, invoice_due_enabled, invoice_overdue_enabled, expiry_enabled, \
    due_days_before, overdue_days_after, expiry_days_before \
    FROM isp.sms_settings WHERE tenant_id = $1";

impl Row {
    fn allows(&self, kind: Kind) -> bool {
        self.enabled
            && match kind {
                Kind::PaymentReceipt => self.receipts_enabled,
                Kind::HotspotPass => self.passes_enabled,
                // An operational alert to the owner, not a customer message.
                Kind::Test | Kind::MpesaAlert | Kind::TicketEscalation | Kind::NetworkAlert => true,
                Kind::InvoiceDue => self.invoice_due_enabled,
                Kind::InvoiceOverdue => self.invoice_overdue_enabled,
                Kind::SubscriptionExpiry => self.expiry_enabled,
                // Sent only when staff create one; the ISP's SMS switch above still gates it.
                Kind::Campaign => true,
            }
    }
}

/// "KES 1,500.00".
pub fn kes(minor: i64) -> String {
    let whole = (minor / 100).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("KES {grouped}.{:02}", minor % 100)
}

/// "dd/mm" in Nairobi time.
pub fn short_date(at: OffsetDateTime) -> String {
    let local = at.to_offset(UtcOffset::from_hms(3, 0, 0).unwrap_or(UtcOffset::UTC));
    format!("{:02}/{:02}", local.day(), u8::from(local.month()))
}

pub fn duration_words(minutes: i32) -> String {
    if minutes % 1440 == 0 {
        let d = minutes / 1440;
        return if d == 1 {
            "1 day".into()
        } else {
            format!("{d} days")
        };
    }
    if minutes % 60 == 0 {
        let h = minutes / 60;
        return if h == 1 {
            "1 hour".into()
        } else {
            format!("{h} hours")
        };
    }
    format!("{minutes} minutes")
}

pub fn receipt_text(brand: &str, amount_minor: i64, at: OffsetDateTime, reference: &str) -> String {
    let reference: String = reference
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(20)
        .collect();
    let mut text = format!(
        "{brand}: received {} on {}.",
        kes(amount_minor),
        short_date(at)
    );
    if !reference.is_empty() {
        text.push_str(&format!(" Ref {reference}."));
    }
    text.push_str(" Thank you.");
    text
}

pub fn pass_text(brand: &str, minutes: i32, reference: &str, care_phone: &str) -> String {
    let mut text = format!(
        "{brand}: your {} pass is recorded. Ref {}.",
        duration_words(minutes),
        reference
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(12)
            .collect::<String>()
    );
    let phone: String = care_phone
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '+' | ' '))
        .collect();
    if !phone.trim().is_empty() && text.len() + 8 + phone.trim().len() <= sms::MAX_TEXT {
        text.push_str(&format!(" Help {}.", phone.trim()));
    }
    text
}

/// Queues a notice if the platform and the ISP have SMS on for this kind, the
/// number has not opted out, and the text is valid. Never returns an error and
/// never aborts the caller's transaction.
pub async fn enqueue(
    conn: &mut PgConnection,
    state: &AppState,
    tenant: Uuid,
    kind: Kind,
    event_ref: &str,
    phone: &str,
    text: impl FnOnce(&str) -> String,
) {
    if !state.sms.enabled() {
        return;
    }
    if sqlx::query("SAVEPOINT sms_enqueue")
        .execute(&mut *conn)
        .await
        .is_err()
    {
        return;
    }
    let result = enqueue_inner(&mut *conn, tenant, kind, event_ref, phone, text).await;
    let finish = if result.is_ok() {
        "RELEASE SAVEPOINT sms_enqueue"
    } else {
        "ROLLBACK TO SAVEPOINT sms_enqueue"
    };
    let _ = sqlx::query(finish).execute(&mut *conn).await;
    if let Err(error) = result {
        tracing::warn!(%error, "SMS notice was not queued");
    }
}

async fn enqueue_inner(
    conn: &mut PgConnection,
    tenant: Uuid,
    kind: Kind,
    event_ref: &str,
    phone: &str,
    text: impl FnOnce(&str) -> String,
) -> Result<bool, sqlx::Error> {
    let settings: Option<Row> = sqlx::query_as(ROW_SQL)
        .bind(tenant)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(settings) = settings else {
        return Ok(false);
    };
    if !settings.allows(kind) {
        return Ok(false);
    }
    let brand = settings.brand;
    let opted_out: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM isp.sms_opt_outs WHERE tenant_id = $1 AND phone = $2)",
    )
    .bind(tenant)
    .bind(phone)
    .fetch_one(&mut *conn)
    .await?;
    if opted_out && kind != Kind::Test {
        return Ok(false);
    }
    let body = text(&brand);
    if !sms::valid_text(&body) {
        return Ok(false);
    }
    let inserted = sqlx::query(
        "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id, kind, event_ref) DO NOTHING",
    )
    .bind(tenant)
    .bind(kind.key())
    .bind(event_ref)
    .bind(phone)
    .bind(body)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(inserted > 0)
}

/// A receipt for a payment just recorded on `customer_id`.
pub async fn notify_payment(
    conn: &mut PgConnection,
    state: &AppState,
    tenant: Uuid,
    customer_id: Uuid,
    payment_id: Uuid,
    amount_minor: i64,
    external_ref: Option<&str>,
) {
    if !state.sms.enabled() {
        return;
    }
    let phone: Option<Option<String>> =
        sqlx::query_scalar("SELECT phone FROM isp.customers WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(customer_id)
            .fetch_optional(&mut *conn)
            .await
            .unwrap_or(None);
    let Some(phone) = phone
        .flatten()
        .and_then(|p| crate::routes::portal::kenyan_mobile(&p))
    else {
        return;
    };
    let reference = external_ref
        .map(str::to_string)
        .unwrap_or_else(|| payment_id.simple().to_string()[..8].to_string());
    let now = OffsetDateTime::now_utc();
    enqueue(
        conn,
        state,
        tenant,
        Kind::PaymentReceipt,
        &payment_id.to_string(),
        &phone,
        |brand| receipt_text(brand, amount_minor, now, &reference),
    )
    .await;
}

/// A confirmation for a pass just bought (order) or redeemed (voucher).
#[allow(clippy::too_many_arguments)]
pub async fn notify_pass(
    conn: &mut PgConnection,
    state: &AppState,
    tenant: Uuid,
    source: Uuid,
    phone: &str,
    minutes: i32,
) {
    if !state.sms.enabled() {
        return;
    }
    let care: Option<String> =
        sqlx::query_scalar("SELECT care_phone FROM isp.portal_settings WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(&mut *conn)
            .await
            .unwrap_or(None);
    let care = care.unwrap_or_default();
    let reference = source.simple().to_string()[..8].to_string();
    enqueue(
        conn,
        state,
        tenant,
        Kind::HotspotPass,
        &source.to_string(),
        phone,
        |brand| pass_text(brand, minutes, &reference, &care),
    )
    .await;
}

pub async fn load_credentials(
    conn: &mut PgConnection,
    state: &AppState,
    tenant: Uuid,
) -> Option<ProviderCredentials> {
    // An ISP that buys texts from the platform sends through the platform's login.
    let platform: bool = sqlx::query_scalar(
        "SELECT coalesce((SELECT source = 'platform' FROM isp.sms_credit_accounts WHERE tenant_id = $1), false)",
    )
    .bind(tenant)
    .fetch_one(&mut *conn)
    .await
    .unwrap_or(false);
    if platform {
        return state.config.sms_platform.clone();
    }
    let raw = secrets_store::get(conn, &state.config.keyring, tenant, SECRET_NAME)
        .await
        .ok()??;
    let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let credentials = ProviderCredentials {
        username: value.get("username")?.as_str()?.to_string(),
        api_key: value.get("api_key")?.as_str()?.to_string(),
    };
    credentials.valid().then_some(credentials)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub sent: usize,
    pub failed: usize,
    pub skipped: usize,
    pub retried: usize,
}

#[derive(sqlx::FromRow)]
struct Due {
    tenant_id: Uuid,
    id: Uuid,
    kind: String,
    event_ref: String,
    phone: String,
    body: String,
    attempts: i32,
    age_secs: i64,
}

/// One bounded pass: claim due notices (leasing each for five minutes, so a
/// crashed worker's notices are tried again later), send them, record results.
pub async fn run_once(state: &AppState) -> Result<Report, sqlx::Error> {
    run_once_at(state, OffsetDateTime::now_utc()).await
}

/// As `run_once`, with the clock given (the night hold for reminders uses it).
pub async fn run_once_at(state: &AppState, now: OffsetDateTime) -> Result<Report, sqlx::Error> {
    let mut report = Report::default();
    if !state.sms.enabled() {
        return Ok(report);
    }
    let mut tx = begin_scoped(&state.pool, &Scope::system_worker()).await?;
    sqlx::query(
        "UPDATE isp.sms_notices SET body = '' \
          WHERE body <> '' AND created_at < now() - make_interval(days => $1)",
    )
    .bind(RETENTION_DAYS)
    .execute(&mut *tx)
    .await?;
    let due: Vec<Due> = sqlx::query_as(
        "SELECT tenant_id, id, kind, event_ref, phone, body, attempts, \
                extract(epoch from now() - created_at)::bigint AS age_secs FROM isp.sms_notices \
          WHERE state = 'queued' AND next_attempt_at <= now() AND body <> '' \
          ORDER BY next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED",
    )
    .bind(BATCH)
    .fetch_all(&mut *tx)
    .await?;
    for notice in &due {
        sqlx::query(
            "UPDATE isp.sms_notices SET attempts = attempts + 1, \
                 next_attempt_at = now() + interval '5 minutes' \
              WHERE tenant_id = $1 AND id = $2",
        )
        .bind(notice.tenant_id)
        .bind(notice.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    for notice in due {
        let outcome = send_one(state, &notice, now).await;
        record(state, &notice, outcome, &mut report).await?;
    }
    Ok(report)
}

enum Step {
    Sent,
    Skip(&'static str),
    Retry(&'static str),
    /// Not now, and not a failure: try again later without using a try.
    Defer(&'static str, i32),
}

/// Reminders go out 08:00 to 20:00 Nairobi time only.
fn quiet_hours(now: OffsetDateTime) -> bool {
    let hour = now
        .to_offset(UtcOffset::from_hms(3, 0, 0).unwrap_or(UtcOffset::UTC))
        .hour();
    !(8..20).contains(&hour)
}

async fn send_one(state: &AppState, notice: &Due, now: OffsetDateTime) -> Step {
    let scope = Scope {
        tenant_id: Some(notice.tenant_id),
        system_worker: true,
        ..Scope::default()
    };
    let Ok(mut tx) = begin_scoped(&state.pool, &scope).await else {
        return Step::Retry("database");
    };
    let kind = Kind::from_key(&notice.kind);
    let reminder = kind.is_some_and(Kind::is_reminder);
    let settings: Option<Row> = sqlx::query_as(ROW_SQL)
        .bind(notice.tenant_id)
        .fetch_optional(&mut *tx)
        .await
        .unwrap_or(None);
    let Some(settings) = settings else {
        return Step::Skip("no_settings");
    };
    if !settings.enabled {
        return Step::Skip("switched_off");
    }
    if let Some(kind) = kind {
        if !settings.allows(kind) {
            return Step::Skip("switched_off");
        }
        if reminder {
            // A reminder that has waited two days is no longer useful.
            if notice.age_secs > 2 * 86_400 {
                return Step::Skip("stale");
            }
            if quiet_hours(now) {
                return Step::Defer("quiet_hours", 30);
            }
            // Paid, voided, renewed or closed since it was queued: do not send.
            if !reminder_still_needed(&mut tx, notice.tenant_id, kind, &notice.event_ref).await {
                return Step::Skip("not_needed");
            }
        }
        if !matches!(
            kind,
            Kind::Test | Kind::MpesaAlert | Kind::TicketEscalation | Kind::NetworkAlert
        ) {
            let opted_out: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM isp.sms_opt_outs WHERE tenant_id = $1 AND phone = $2)",
            )
            .bind(notice.tenant_id)
            .bind(&notice.phone)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or(true);
            if opted_out {
                return Step::Skip("opted_out");
            }
        }
    }
    let today: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.sms_notices WHERE tenant_id = $1 AND state = 'sent' \
            AND sent_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'",
    )
    .bind(notice.tenant_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(i64::MAX);
    if reminder {
        // Receipts and pass notices keep a fifth of the day's limit to themselves.
        let reminder_cap = i64::from(settings.daily_cap) * 4 / 5;
        if today >= reminder_cap.max(1) {
            return Step::Defer("daily_cap", 60);
        }
    } else if today >= i64::from(settings.daily_cap) {
        return Step::Skip("daily_cap");
    }
    // An ISP on counted credits with none left does not send.
    let out_of_credits: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.sms_credit_accounts \
          WHERE tenant_id = $1 AND enforced AND balance <= 0)",
    )
    .bind(notice.tenant_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(false);
    if out_of_credits {
        return Step::Skip("no_credits");
    }
    let credentials = load_credentials(&mut tx, state, notice.tenant_id).await;
    let _ = tx.rollback().await;
    let Some(credentials) = credentials else {
        return Step::Skip("no_credentials");
    };
    match state
        .sms
        .send_with_credentials(
            &credentials,
            settings.sender_id.as_deref(),
            &notice.phone,
            &notice.body,
        )
        .await
    {
        Outcome::Sent => Step::Sent,
        Outcome::Disabled => Step::Skip("platform_off"),
        Outcome::DailyLimit => Step::Retry("platform_cap"),
        Outcome::Failed => Step::Retry("provider"),
    }
}

async fn record(
    state: &AppState,
    notice: &Due,
    outcome: Step,
    report: &mut Report,
) -> Result<(), sqlx::Error> {
    let (sql_state, error, delay_minutes): (&str, Option<&str>, i32) = match outcome {
        Step::Sent => {
            report.sent += 1;
            ("sent", None, 0)
        }
        Step::Skip(code) => {
            report.skipped += 1;
            ("skipped", Some(code), 0)
        }
        // attempts already counts this try: three tries in all.
        Step::Retry(code) if notice.attempts + 1 >= MAX_ATTEMPTS => {
            report.failed += 1;
            ("failed", Some(code), 0)
        }
        Step::Defer(code, minutes) => {
            report.retried += 1;
            ("deferred", Some(code), minutes)
        }
        Step::Retry(code) => {
            report.retried += 1;
            (
                "queued",
                Some(code),
                if notice.attempts == 0 { 1 } else { 30 },
            )
        }
    };
    let mut tx = begin_scoped(&state.pool, &Scope::system_worker()).await?;
    // A deferral stays queued and gives back the try the claim counted.
    sqlx::query(
        "UPDATE isp.sms_notices SET \
             state = CASE WHEN $3 = 'deferred' THEN 'queued' ELSE $3 END, last_error = $4, \
             attempts = CASE WHEN $3 = 'deferred' THEN greatest(attempts - 1, 0) ELSE attempts END, \
             sent_at = CASE WHEN $3 = 'sent' THEN now() ELSE sent_at END, \
             next_attempt_at = CASE WHEN $3 IN ('queued', 'deferred') \
                                    THEN now() + make_interval(mins => $5) \
                                    ELSE next_attempt_at END \
          WHERE tenant_id = $1 AND id = $2 AND state = 'queued'",
    )
    .bind(notice.tenant_id)
    .bind(notice.id)
    .bind(sql_state)
    .bind(error)
    .bind(delay_minutes)
    .execute(&mut *tx)
    .await?;
    if sql_state == "sent" {
        // One credit per text sent, only for an ISP on counted credits.
        let used = sqlx::query(
            "UPDATE isp.sms_credit_accounts SET balance = greatest(balance - 1, 0), updated_at = now() \
              WHERE tenant_id = $1 AND enforced",
        )
        .bind(notice.tenant_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if used > 0 {
            sqlx::query(
                "INSERT INTO isp.sms_credit_entries (tenant_id, delta, reason) VALUES ($1, -1, 'send')",
            )
            .bind(notice.tenant_id)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await
}

/// Is the thing a reminder is about still true? Checked again when it is sent:
/// an invoice paid or voided, a plan renewed, or a customer closed in between
/// means there is nothing left to remind about.
async fn reminder_still_needed(
    conn: &mut PgConnection,
    tenant: Uuid,
    kind: Kind,
    event_ref: &str,
) -> bool {
    let parts: Vec<&str> = event_ref.split(':').collect();
    let id = parts.get(1).and_then(|p| Uuid::parse_str(p).ok());
    let Some(id) = id else {
        return false;
    };
    let result = match kind {
        Kind::InvoiceDue | Kind::InvoiceOverdue => {
            sqlx::query_scalar::<_, bool>(&format!(
                "SELECT EXISTS(SELECT 1 FROM isp.invoices i \
                   JOIN isp.customers c ON c.tenant_id = i.tenant_id AND c.id = i.customer_id \
                   JOIN isp.subscriptions s ON s.tenant_id = i.tenant_id AND s.id = i.subscription_id \
                  WHERE i.tenant_id = $1 AND i.id = $2 AND i.voided_at IS NULL \
                    AND c.closed_at IS NULL AND s.status = 'active' AND {NOT_SETTLED})"
            ))
            .bind(tenant)
            .bind(id)
            .fetch_one(&mut *conn)
            .await
        }
        Kind::SubscriptionExpiry => {
            let Some(epoch) = parts.get(2).and_then(|p| p.parse::<i64>().ok()) else {
                return false;
            };
            sqlx::query_scalar::<_, bool>(&format!(
                "SELECT EXISTS(SELECT 1 FROM isp.subscriptions s \
                   JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
                   CROSS JOIN LATERAL ({COVER}) cov \
                  WHERE s.tenant_id = $1 AND s.id = $2 AND s.status = 'active' \
                    AND c.closed_at IS NULL AND cov.ends IS NOT NULL \
                    AND extract(epoch from cov.ends)::bigint <= $3)"
            ))
            .bind(tenant)
            .bind(id)
            .bind(epoch)
            .fetch_one(&mut *conn)
            .await
        }
        _ => Ok(true),
    };
    result.unwrap_or(false)
}

/// The invoice has no settlement that is still standing (a reversed one does not count).
const NOT_SETTLED: &str = "NOT EXISTS (SELECT 1 FROM isp.invoice_settlements st \
    WHERE st.tenant_id = i.tenant_id AND st.invoice_id = i.id \
      AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
           WHERE r.tenant_id = st.tenant_id AND r.settlement_id = st.id))";

/// The end of the latest paid period of subscription `s` (reversed ones ignored).
const COVER: &str = "SELECT max(p.ends_at) AS ends FROM isp.subscription_periods p \
    WHERE p.tenant_id = s.tenant_id AND p.subscription_id = s.id \
      AND NOT EXISTS (SELECT 1 FROM isp.settlement_reversals r \
           WHERE r.tenant_id = p.tenant_id AND r.settlement_id = p.settlement_id)";

const KENYAN: &str = "'^\\+254[17][0-9]{8}$'";
const SCAN_LIMIT: i64 = 200;

#[derive(sqlx::FromRow)]
struct TenantRow {
    tenant_id: Uuid,
    #[sqlx(flatten)]
    row: Row,
}

#[derive(sqlx::FromRow)]
struct Candidate {
    id: Uuid,
    number: Option<String>,
    amount_minor: Option<i64>,
    at_epoch: i64,
    phone: String,
}

fn date_at(epoch: i64) -> String {
    OffsetDateTime::from_unix_timestamp(epoch)
        .map(short_date)
        .unwrap_or_default()
}

pub fn invoice_due_text(brand: &str, number: &str, amount_minor: i64, due_epoch: i64) -> String {
    format!(
        "{brand}: invoice {number} for {} is due on {}. Please pay to stay connected.",
        kes(amount_minor),
        date_at(due_epoch)
    )
}

pub fn invoice_overdue_text(
    brand: &str,
    number: &str,
    amount_minor: i64,
    due_epoch: i64,
) -> String {
    format!(
        "{brand}: invoice {number} for {} was due on {}. Please pay to avoid disconnection.",
        kes(amount_minor),
        date_at(due_epoch)
    )
}

pub fn expiry_text(brand: &str, ends_epoch: i64) -> String {
    format!(
        "{brand}: your internet plan ends on {}. Renew to stay connected.",
        date_at(ends_epoch)
    )
}

/// Queues reminders for every ISP that has them on. Safe to run as often as you
/// like: each invoice and each expiry date is queued once (the unique event
/// reference), a number gets at most one reminder in 20 hours, and nothing is
/// queued for a paid or voided invoice, a renewed plan, a closed customer, an
/// opted-out number or a category that is switched off. Returns how many were queued.
pub async fn queue_reminders_at(
    state: &AppState,
    now: OffsetDateTime,
) -> Result<usize, sqlx::Error> {
    if !state.sms.enabled() {
        return Ok(0);
    }
    let mut tx = begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let tenants: Vec<TenantRow> = sqlx::query_as(
        "SELECT tenant_id, brand, enabled, sender_id, daily_cap, receipts_enabled, \
                passes_enabled, invoice_due_enabled, invoice_overdue_enabled, expiry_enabled, \
                due_days_before, overdue_days_after, expiry_days_before \
           FROM isp.sms_settings \
          WHERE enabled AND (invoice_due_enabled OR invoice_overdue_enabled OR expiry_enabled) \
          ORDER BY tenant_id LIMIT 500",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;
    let at = now.unix_timestamp();
    let mut queued = 0;
    for tenant in tenants {
        let mut tx = begin_scoped(
            &state.pool,
            &Scope {
                tenant_id: Some(tenant.tenant_id),
                ..Scope::default()
            },
        )
        .await?;
        let mut phones: std::collections::HashSet<String> = sqlx::query_scalar(
            "SELECT DISTINCT phone FROM isp.sms_notices WHERE tenant_id = $1 \
                AND kind IN ('invoice_due', 'invoice_overdue', 'subscription_expiry') \
                AND created_at > to_timestamp($2::bigint::float8) - interval '20 hours'",
        )
        .bind(tenant.tenant_id)
        .bind(at)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        let row = &tenant.row;
        let invoice_sql = |window: &str| {
            format!(
                "SELECT i.id, i.invoice_number AS number, i.gross_minor AS amount_minor, \
                        extract(epoch from i.due_at)::bigint AS at_epoch, c.phone \
                   FROM isp.invoices i \
                   JOIN isp.customers c ON c.tenant_id = i.tenant_id AND c.id = i.customer_id \
                   JOIN isp.subscriptions s ON s.tenant_id = i.tenant_id AND s.id = i.subscription_id \
                  WHERE i.tenant_id = $1 AND i.voided_at IS NULL AND c.closed_at IS NULL \
                    AND c.phone ~ {KENYAN} AND s.status = 'active' AND {window} AND {NOT_SETTLED} \
                  ORDER BY i.due_at, i.id LIMIT {SCAN_LIMIT}"
            )
        };
        if row.invoice_due_enabled {
            let found: Vec<Candidate> = sqlx::query_as(&invoice_sql(
                "i.due_at > to_timestamp($2::bigint::float8) \
                 AND i.due_at <= to_timestamp($2::bigint::float8) + make_interval(days => $3)",
            ))
            .bind(tenant.tenant_id)
            .bind(at)
            .bind(row.due_days_before)
            .fetch_all(&mut *tx)
            .await?;
            for c in found {
                if !phones.insert(c.phone.clone()) {
                    continue;
                }
                let (number, amount) = (c.number.unwrap_or_default(), c.amount_minor.unwrap_or(0));
                if enqueue_inner(
                    &mut tx,
                    tenant.tenant_id,
                    Kind::InvoiceDue,
                    &format!("inv:{}:due", c.id),
                    &c.phone,
                    |brand| invoice_due_text(brand, &number, amount, c.at_epoch),
                )
                .await?
                {
                    queued += 1;
                }
            }
        }
        if row.invoice_overdue_enabled {
            let found: Vec<Candidate> = sqlx::query_as(&invoice_sql(
                "i.due_at <= to_timestamp($2::bigint::float8) - make_interval(days => $3) \
                 AND i.due_at > to_timestamp($2::bigint::float8) - interval '60 days'",
            ))
            .bind(tenant.tenant_id)
            .bind(at)
            .bind(row.overdue_days_after)
            .fetch_all(&mut *tx)
            .await?;
            for c in found {
                if !phones.insert(c.phone.clone()) {
                    continue;
                }
                let (number, amount) = (c.number.unwrap_or_default(), c.amount_minor.unwrap_or(0));
                if enqueue_inner(
                    &mut tx,
                    tenant.tenant_id,
                    Kind::InvoiceOverdue,
                    &format!("inv:{}:overdue", c.id),
                    &c.phone,
                    |brand| invoice_overdue_text(brand, &number, amount, c.at_epoch),
                )
                .await?
                {
                    queued += 1;
                }
            }
        }
        if row.expiry_enabled {
            let found: Vec<Candidate> = sqlx::query_as(&format!(
                "SELECT s.id, NULL::text AS number, NULL::bigint AS amount_minor, \
                        extract(epoch from cov.ends)::bigint AS at_epoch, c.phone \
                   FROM isp.subscriptions s \
                   JOIN isp.customers c ON c.tenant_id = s.tenant_id AND c.id = s.customer_id \
                   CROSS JOIN LATERAL ({COVER}) cov \
                  WHERE s.tenant_id = $1 AND s.status = 'active' AND c.status = 'active' \
                    AND c.closed_at IS NULL AND c.phone ~ {KENYAN} \
                    AND cov.ends > to_timestamp($2::bigint::float8) \
                    AND cov.ends <= to_timestamp($2::bigint::float8) + make_interval(days => $3) \
                  ORDER BY cov.ends, s.id LIMIT {SCAN_LIMIT}"
            ))
            .bind(tenant.tenant_id)
            .bind(at)
            .bind(row.expiry_days_before)
            .fetch_all(&mut *tx)
            .await?;
            for c in found {
                if !phones.insert(c.phone.clone()) {
                    continue;
                }
                if enqueue_inner(
                    &mut tx,
                    tenant.tenant_id,
                    Kind::SubscriptionExpiry,
                    &format!("sub:{}:{}", c.id, c.at_epoch),
                    &c.phone,
                    |brand| expiry_text(brand, c.at_epoch),
                )
                .await?
                {
                    queued += 1;
                }
            }
        }
        tx.commit().await?;
    }
    Ok(queued)
}

pub async fn queue_reminders(state: &AppState) -> Result<usize, sqlx::Error> {
    queue_reminders_at(state, OffsetDateTime::now_utc()).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn money_and_dates_read_well() {
        assert_eq!(kes(150_000), "KES 1,500.00");
        assert_eq!(kes(5), "KES 0.05");
        assert_eq!(kes(123_456_789), "KES 1,234,567.89");
        let at = OffsetDateTime::from_unix_timestamp(1_796_000_000).unwrap();
        assert_eq!(short_date(at).len(), 5);
    }

    #[test]
    fn templates_are_valid_sms_and_carry_no_surprises() {
        let at = OffsetDateTime::now_utc();
        let text = receipt_text("OxyWiFi", 150_000, at, "MPX-123 \u{e9}");
        assert!(sms::valid_text(&text), "{text}");
        assert!(text.contains("KES 1,500.00") && text.contains("Ref MPX123."));
        let long = receipt_text(&"B".repeat(20), 99_999_999_999, at, &"R".repeat(80));
        assert!(sms::valid_text(&long), "{long}");
        let pass = pass_text("OxyWiFi", 60, "7f3a9c0d-1111", "0700 000 000");
        assert!(sms::valid_text(&pass), "{pass}");
        assert!(pass.contains("1 hour pass") && pass.contains("Help 0700 000 000."));
        assert!(!pass_text("OxyWiFi", 90, "x", "").contains("Help"));
        assert_eq!(duration_words(1440), "1 day");
        assert_eq!(duration_words(90), "90 minutes");
    }
}
