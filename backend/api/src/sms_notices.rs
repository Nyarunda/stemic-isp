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
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::PaymentReceipt => "payment_receipt",
            Kind::HotspotPass => "hotspot_pass",
            Kind::Test => "test",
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
) -> Result<(), sqlx::Error> {
    let settings: Option<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT brand, enabled, receipts_enabled, passes_enabled \
           FROM isp.sms_settings WHERE tenant_id = $1",
    )
    .bind(tenant)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((brand, enabled, receipts, passes)) = settings else {
        return Ok(());
    };
    let wanted = match kind {
        Kind::PaymentReceipt => receipts,
        Kind::HotspotPass => passes,
        Kind::Test => true,
    };
    if !enabled || !wanted {
        return Ok(());
    }
    let opted_out: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM isp.sms_opt_outs WHERE tenant_id = $1 AND phone = $2)",
    )
    .bind(tenant)
    .bind(phone)
    .fetch_one(&mut *conn)
    .await?;
    if opted_out && kind != Kind::Test {
        return Ok(());
    }
    let body = text(&brand);
    if !sms::valid_text(&body) {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id, kind, event_ref) DO NOTHING",
    )
    .bind(tenant)
    .bind(kind.key())
    .bind(event_ref)
    .bind(phone)
    .bind(body)
    .execute(&mut *conn)
    .await?;
    Ok(())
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
    phone: String,
    body: String,
    attempts: i32,
}

/// One bounded pass: claim due notices (leasing each for five minutes, so a
/// crashed worker's notices are tried again later), send them, record results.
pub async fn run_once(state: &AppState) -> Result<Report, sqlx::Error> {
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
        "SELECT tenant_id, id, phone, body, attempts FROM isp.sms_notices \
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
        let outcome = send_one(state, &notice).await;
        record(state, &notice, outcome, &mut report).await?;
    }
    Ok(report)
}

enum Step {
    Sent,
    Skip(&'static str),
    Retry(&'static str),
}

async fn send_one(state: &AppState, notice: &Due) -> Step {
    let scope = Scope {
        tenant_id: Some(notice.tenant_id),
        system_worker: true,
        ..Scope::default()
    };
    let Ok(mut tx) = begin_scoped(&state.pool, &scope).await else {
        return Step::Retry("database");
    };
    let settings: Option<(bool, Option<String>, i32)> = sqlx::query_as(
        "SELECT enabled, sender_id, daily_cap FROM isp.sms_settings WHERE tenant_id = $1",
    )
    .bind(notice.tenant_id)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None);
    let Some((enabled, sender_id, cap)) = settings else {
        return Step::Skip("no_settings");
    };
    if !enabled {
        return Step::Skip("switched_off");
    }
    let today: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.sms_notices WHERE tenant_id = $1 AND state = 'sent' \
            AND sent_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'",
    )
    .bind(notice.tenant_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(i64::MAX);
    if today >= i64::from(cap) {
        return Step::Skip("daily_cap");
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
            sender_id.as_deref(),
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
    sqlx::query(
        "UPDATE isp.sms_notices SET state = $3, last_error = $4, \
             sent_at = CASE WHEN $3 = 'sent' THEN now() ELSE sent_at END, \
             next_attempt_at = CASE WHEN $3 = 'queued' THEN now() + make_interval(mins => $5) \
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
    tx.commit().await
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
