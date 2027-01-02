//! Transaction Status verification (Phase 6C, slice 2, part B2).
//!
//! A pending receipt is only a claim. This module asks Safaricom, through a
//! [`DarajaTransport`], whether the transaction really happened, and reads the
//! answer that comes back on `routes::mpesa_callbacks::status_result`. Only an
//! answer that establishes all five facts verifies a receipt
//! (`mpesa_receipts::apply_status_result`).
//!
//! This build has NO outbound HTTP client, so the transport is [`NotWired`]:
//! nothing is ever sent to Safaricom, the worker does nothing, and receipts
//! stay pending until a person with `payments.verify` checks them with
//! evidence. Wiring a real transport (and the dependency it needs) is a
//! separate, reviewed change. Everything Safaricom-specific is in [`contract`]
//! and is UNVERIFIED against the official text: wrong guesses can only make a
//! receipt fail to verify, never verify wrongly, because verification compares
//! the answer with what we hold.

use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::db::{begin_scoped, Scope};
use crate::error::ApiResult;
use crate::mpesa_c2b::ParseError;
use crate::mpesa_receipts::{raise_alert, AlertKind};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One Transaction Status question about one receipt.
#[derive(Clone, Debug)]
pub struct StatusRequest {
    pub tenant_id: Uuid,
    pub environment: String,
    /// Random and single-use. It is part of the address the answer comes back
    /// on, which is how an answer is tied to its receipt.
    pub request_id: Uuid,
    pub receipt_no: String,
    pub shortcode: String,
}

#[derive(Debug)]
pub enum TransportError {
    NotWired,
    Failed(String),
}

/// Tells Safaricom where to send payment confirmations for one shortcode.
#[derive(Clone, Debug)]
pub struct RegisterRequest {
    pub tenant_id: Uuid,
    pub environment: String,
    pub shortcode: String,
    /// The confirmation path including its token, to be put after the public
    /// address of this system. Secret: never log it.
    pub confirmation_path: String,
}

/// The only way this system speaks to Safaricom. It loads the ISP's stored
/// credentials itself; callers never handle them.
pub trait DarajaTransport: Send + Sync {
    /// True only when status questions can really be sent. False keeps the
    /// worker idle, so receipts wait for a person instead of failing noisily.
    fn is_wired(&self) -> bool;
    fn send_status_request<'a>(
        &'a self,
        request: &'a StatusRequest,
    ) -> BoxFuture<'a, Result<(), TransportError>>;
    /// One attempt only. An ambiguous outcome must not be automatically retried.
    fn send_stk_push<'a>(
        &'a self,
        _request: &'a StkRequest,
    ) -> BoxFuture<'a, Result<StkAccepted, TransportError>> {
        Box::pin(async { Err(TransportError::NotWired) })
    }
    /// A one-off owner action: never repeated automatically.
    fn register_urls<'a>(
        &'a self,
        _request: &'a RegisterRequest,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async { Err(TransportError::NotWired) })
    }
}

/// Sandbox STK initiation. Phone is transient and must never be formatted or logged.
pub struct StkRequest {
    pub tenant_id: Uuid,
    pub environment: String,
    pub request_id: Uuid,
    pub shortcode: String,
    /// True when the ISP's number is a till (Buy Goods), false for a paybill.
    pub buy_goods: bool,
    pub phone: String,
    pub amount_minor: i64,
}

pub struct StkAccepted {
    pub checkout_request_id: String,
}

pub struct NotWired;

impl DarajaTransport for NotWired {
    fn is_wired(&self) -> bool {
        false
    }
    fn send_status_request<'a>(
        &'a self,
        _request: &'a StatusRequest,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async { Err(TransportError::NotWired) })
    }
}

/// Safaricom's wire format for this exchange, in one place (UNVERIFIED).
pub mod contract {
    use super::*;

    pub const COMMAND: &str = "TransactionStatusQuery";
    pub const KEY_RECEIPT: &str = "ReceiptNo";
    pub const KEY_AMOUNT: &str = "Amount";
    pub const KEY_SHORTCODE: &str = "ShortCode";

    /// The body of the question, without the initiator name and the sealed
    /// security credential, which only the transport may add.
    pub fn status_request_body(request: &StatusRequest, result_url: &str) -> Value {
        json!({
            "CommandID": COMMAND,
            "TransactionID": request.receipt_no,
            "PartyA": request.shortcode,
            "IdentifierType": "4",
            "ResultURL": result_url,
            "QueueTimeOutURL": result_url,
            "Remarks": "status",
            "Occasion": "status",
        })
    }

    pub struct ParsedStatus {
        pub success: bool,
        pub receipt_no: String,
        pub amount_minor: i64,
        pub shortcode: String,
    }

    fn code_of(value: &Value) -> Option<i64> {
        match value {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    fn parameter(result: &Value, key: &str) -> Option<String> {
        let list = result
            .pointer("/ResultParameters/ResultParameter")?
            .as_array()?;
        let entry = list.iter().find(|p| p["Key"].as_str() == Some(key))?;
        match &entry["Value"] {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    /// A refusal needs only the result code. A success must carry all the facts
    /// or it is unreadable, and an unreadable answer verifies nothing.
    pub fn parse_result(body: &[u8]) -> Result<ParsedStatus, ParseError> {
        let value: Value = serde_json::from_slice(body).map_err(|_| ParseError::NotAnObject)?;
        let result = value.get("Result").ok_or(ParseError::Missing("Result"))?;
        let code = code_of(&result["ResultCode"]).ok_or(ParseError::Missing("ResultCode"))?;
        if code != 0 {
            return Ok(ParsedStatus {
                success: false,
                receipt_no: String::new(),
                amount_minor: 0,
                shortcode: String::new(),
            });
        }
        let receipt_no = parameter(result, KEY_RECEIPT).ok_or(ParseError::Missing(KEY_RECEIPT))?;
        let amount = parameter(result, KEY_AMOUNT).ok_or(ParseError::Missing(KEY_AMOUNT))?;
        let shortcode =
            parameter(result, KEY_SHORTCODE).ok_or(ParseError::Missing(KEY_SHORTCODE))?;
        let amount_minor = crate::mpesa_c2b::contract::amount_minor(&amount)
            .ok_or(ParseError::Invalid(KEY_AMOUNT))?;
        Ok(ParsedStatus {
            success: true,
            receipt_no,
            amount_minor,
            shortcode,
        })
    }
}

/// Questions per receipt before the owner is told it cannot be verified
/// automatically. After this a person can still verify it by hand.
pub const MAX_QUESTIONS: i64 = 5;

fn worker(tenant_id: Uuid) -> Scope {
    Scope {
        tenant_id: Some(tenant_id),
        system_worker: true,
        ..Scope::default()
    }
}

#[derive(sqlx::FromRow)]
struct Candidate {
    tenant_id: Uuid,
    receipt_id: Uuid,
    environment: String,
    receipt_no: String,
    shortcode: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub asked: usize,
    pub failed_to_send: usize,
    pub gave_up: usize,
}

/// Asks about pending receipts that have no open question. Does nothing unless
/// a transport that can really send is supplied.
pub async fn request_statuses(pool: &PgPool, transport: &dyn DarajaTransport) -> ApiResult<Report> {
    let mut report = Report::default();
    if !transport.is_wired() {
        return Ok(report);
    }
    let mut tx = begin_scoped(pool, &Scope::system_worker()).await?;
    // A question nobody answered within the hour is closed so it can be asked again.
    sqlx::query(
        "UPDATE isp.mpesa_status_requests SET state = 'failed' \
          WHERE state = 'sent' AND created_at < now() - interval '1 hour'",
    )
    .execute(&mut *tx)
    .await?;
    // Only receipts that can really be asked about: the ISP has saved its initiator login and
    // Safaricom's certificate for that environment, and the question budget is not used up. Anything else stays out of the batch, so a few stuck
    // receipts can never crowd out newer ones, and a missing setting never burns a question.
    let candidates: Vec<Candidate> = sqlx::query_as(
        "SELECT r.tenant_id, r.id AS receipt_id, r.environment, r.trans_id AS receipt_no, \
                r.shortcode \
           FROM isp.mpesa_receipts r \
           JOIN isp.mpesa_settings s ON s.tenant_id = r.tenant_id \
          WHERE r.verification = 'pending' AND s.enabled AND s.environment = r.environment \
            AND EXISTS (SELECT 1 FROM isp.secrets x WHERE x.tenant_id = r.tenant_id \
                         AND x.name = 'mpesa.initiator.' || r.environment) \
            AND EXISTS (SELECT 1 FROM isp.secrets x WHERE x.tenant_id = r.tenant_id \
                         AND x.name = 'mpesa.certificate.' || r.environment) \
            AND (SELECT count(*) FROM isp.mpesa_status_requests q WHERE q.receipt_id = r.id) < $1 \
            AND NOT EXISTS (SELECT 1 FROM isp.mpesa_status_requests q \
                             WHERE q.receipt_id = r.id \
                               AND (q.state = 'sent' OR q.created_at > now() - interval '5 minutes')) \
          ORDER BY r.created_at, r.id LIMIT 20",
    )
    .bind(MAX_QUESTIONS)
    .fetch_all(&mut *tx)
    .await?;
    // Receipts whose questions are used up are raised once for a person to verify by hand. They
    // are not in the batch above. The alert table is private to each ISP, so the "already
    // raised" check is made inside that ISP's own scope, 20 new ones per ISP per round.
    let spent_tenants: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT r.tenant_id \
           FROM isp.mpesa_receipts r \
           JOIN isp.mpesa_settings s ON s.tenant_id = r.tenant_id \
          WHERE r.verification = 'pending' AND s.enabled AND s.environment = r.environment \
            AND (SELECT count(*) FROM isp.mpesa_status_requests q WHERE q.receipt_id = r.id) >= $1 \
            AND NOT EXISTS (SELECT 1 FROM isp.mpesa_status_requests q \
                             WHERE q.receipt_id = r.id AND q.state = 'sent')",
    )
    .bind(MAX_QUESTIONS)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    for tenant_id in spent_tenants {
        let mut tx = begin_scoped(pool, &worker(tenant_id)).await?;
        let new: Vec<String> = sqlx::query_scalar(
            "SELECT r.trans_id \
               FROM isp.mpesa_receipts r \
              WHERE r.tenant_id = $1 AND r.verification = 'pending' \
                AND (SELECT count(*) FROM isp.mpesa_status_requests q WHERE q.receipt_id = r.id) >= $2 \
                AND NOT EXISTS (SELECT 1 FROM isp.mpesa_status_requests q \
                                 WHERE q.receipt_id = r.id AND q.state = 'sent') \
                AND NOT EXISTS (SELECT 1 FROM isp.mpesa_alerts a WHERE a.tenant_id = r.tenant_id \
                                 AND a.kind = $3 AND a.reference = r.trans_id) \
              ORDER BY r.created_at, r.id LIMIT 20",
        )
        .bind(tenant_id)
        .bind(MAX_QUESTIONS)
        .bind(AlertKind::VerificationFailed.key())
        .fetch_all(&mut *tx)
        .await?;
        for receipt_no in new {
            raise_alert(
                &mut tx,
                tenant_id,
                AlertKind::VerificationFailed,
                &receipt_no,
            )
            .await?;
            report.gave_up += 1;
        }
        tx.commit().await?;
    }

    for Candidate {
        tenant_id,
        receipt_id,
        environment,
        receipt_no,
        shortcode,
    } in candidates
    {
        let mut tx = begin_scoped(pool, &worker(tenant_id)).await?;
        let request_id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO isp.mpesa_status_requests (tenant_id, receipt_id) VALUES ($1, $2) \
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(tenant_id)
        .bind(receipt_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let Some(request_id) = request_id else {
            continue;
        };
        let request = StatusRequest {
            tenant_id,
            environment,
            request_id,
            receipt_no,
            shortcode,
        };
        // The question is recorded before it is sent, so a crash in between
        // leaves an open question that simply expires, never a lost one.
        match transport.send_status_request(&request).await {
            Ok(()) => report.asked += 1,
            Err(_) => {
                let mut tx = begin_scoped(pool, &worker(tenant_id)).await?;
                sqlx::query("UPDATE isp.mpesa_status_requests SET state = 'failed' WHERE id = $1")
                    .bind(request_id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                report.failed_to_send += 1;
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::contract::*;
    use super::*;

    fn answer(code: &str, params: &str) -> Vec<u8> {
        format!(
            r#"{{"Result":{{"ResultCode":{code},"ResultParameters":{{"ResultParameter":[{params}]}}}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn a_complete_success_is_read() {
        let body = answer(
            "0",
            r#"{"Key":"ReceiptNo","Value":"SGL1"},{"Key":"Amount","Value":"1500.50"},{"Key":"ShortCode","Value":"123456"}"#,
        );
        let parsed = parse_result(&body).unwrap();
        assert!(parsed.success);
        assert_eq!(parsed.amount_minor, 150_050);
        assert_eq!(parsed.shortcode, "123456");
    }

    #[test]
    fn a_refusal_needs_only_the_code_and_a_partial_success_is_unreadable() {
        let refused = parse_result(&answer("2001", "")).unwrap();
        assert!(!refused.success);
        let partial = answer("0", r#"{"Key":"ReceiptNo","Value":"SGL1"}"#);
        assert_eq!(
            parse_result(&partial).err().unwrap().code(),
            "missing_amount"
        );
        assert!(parse_result(b"[]").is_err());
        assert!(parse_result(br#"{"Result":{}}"#).is_err());
    }

    #[test]
    fn the_question_carries_no_credential() {
        let request = StatusRequest {
            tenant_id: Uuid::nil(),
            environment: "sandbox".into(),
            request_id: Uuid::nil(),
            receipt_no: "SGL1".into(),
            shortcode: "123456".into(),
        };
        let body = status_request_body(&request, "https://example.invalid/x");
        assert!(body.get("SecurityCredential").is_none());
        assert_eq!(body["TransactionID"], "SGL1");
    }
}
