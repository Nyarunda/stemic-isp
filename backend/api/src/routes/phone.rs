//! Mobile number verification by SMS code.
//!
//! The code is six digits from the operating system's random source, valid
//! for 10 minutes, stored only as a SHA-256 hash bound to the user and the
//! number, allowed five wrong attempts, and limited to one request a minute
//! and five an hour. The database enforces those limits; the code never
//! appears in logs, audit records or API responses. Nothing is sent unless
//! SMS is enabled by the operator.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use rand_core::{OsRng, RngCore};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::auth::{me_response, MeResponse};
use crate::sms::{self, Outcome as Sent};
use crate::state::AppState;

const CODE_TTL_MINUTES: i32 = 10;

fn new_code() -> String {
    let mut bytes = [0_u8; 4];
    OsRng.fill_bytes(&mut bytes);
    format!("{:06}", u32::from_le_bytes(bytes) % 1_000_000)
}

/// Binds the code to the user and the number it was sent to.
fn code_hash(user: Uuid, phone: &str, code: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(b"stemic-phone-verification-v1\0");
    hasher.update(user.as_bytes());
    hasher.update(phone.as_bytes());
    hasher.update([0]);
    hasher.update(code.as_bytes());
    hasher.finalize().to_vec()
}

fn message(code: &str) -> String {
    format!("Stemic ISP: your verification code is {code}. It expires in {CODE_TTL_MINUTES} minutes. Do not share it.")
}

/// Sends a verification code to the signed-in user's mobile number.
pub async fn send_code(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
) -> ApiResult<StatusCode> {
    ctx.require_signed_in()?;
    if !state.sms.enabled() {
        return Err(ApiError::Conflict(
            "SMS is not enabled on this platform".into(),
        ));
    }
    let phone = ctx
        .phone
        .clone()
        .ok_or_else(|| ApiError::BadRequest("add your mobile number first".into()))?;
    if ctx.phone_verified {
        return Err(ApiError::Conflict(
            "this mobile number is already verified".into(),
        ));
    }
    let code = new_code();
    let hash = code_hash(ctx.user_id, &phone, &code);

    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    let result: String = sqlx::query_scalar("SELECT isp.phone_code_issue($1, $2, $3, $4)")
        .bind(ctx.user_id)
        .bind(ctx.session_id)
        .bind(&hash)
        .bind(CODE_TTL_MINUTES)
        .fetch_one(&mut *tx)
        .await?;
    if result == "ok" {
        audit::record(
            &mut tx,
            &AuditEvent::new("auth.phone_code_requested", Outcome::Success)
                .actor(ctx.user_id)
                .ip(meta.ip.as_deref()),
        )
        .await?;
    }
    tx.commit().await?;
    match result.as_str() {
        "ok" => {}
        "too_soon" => return Err(ApiError::RateLimited),
        "limit" => return Err(ApiError::RateLimited),
        "no_phone" => return Err(ApiError::BadRequest("add your mobile number first".into())),
        "verified" => {
            return Err(ApiError::Conflict(
                "this mobile number is already verified".into(),
            ))
        }
        _ => return Err(ApiError::Unauthenticated),
    }
    match state.sms.send(&phone, &message(&code)).await {
        Sent::Sent => Ok(StatusCode::NO_CONTENT),
        Sent::Disabled => Err(ApiError::Conflict(
            "SMS is not enabled on this platform".into(),
        )),
        Sent::DailyLimit => Err(ApiError::Conflict(
            "the platform's SMS limit for today is used up; try again tomorrow".into(),
        )),
        Sent::Failed => {
            tracing::warn!(phone = %sms::mask(&phone), "verification SMS was not sent");
            Err(ApiError::Conflict(
                "the SMS could not be sent; try again in a minute".into(),
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct VerifyRequest {
    pub code: String,
}

/// Confirms the code and marks the mobile number verified.
pub async fn verify_code(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<VerifyRequest>,
) -> ApiResult<Json<MeResponse>> {
    ctx.require_signed_in()?;
    let code = request.code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::BadRequest("enter the 6-digit code".into()));
    }
    let phone = ctx
        .phone
        .clone()
        .ok_or_else(|| ApiError::BadRequest("add your mobile number first".into()))?;
    let hash = code_hash(ctx.user_id, &phone, code);

    let mut tx = db::begin_scoped(&state.pool, &ctx.user_scope()).await?;
    let result: String = sqlx::query_scalar("SELECT isp.phone_code_verify($1, $2, $3)")
        .bind(ctx.user_id)
        .bind(ctx.session_id)
        .bind(&hash)
        .fetch_one(&mut *tx)
        .await?;
    let outcome = if result == "ok" {
        Outcome::Success
    } else {
        Outcome::Failure
    };
    audit::record(
        &mut tx,
        &AuditEvent::new("auth.phone_verify", outcome)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "result": result })),
    )
    .await?;
    let mut me = me_response(&mut tx, &ctx, state.sms.enabled()).await?;
    // Commit even when the code was wrong: the attempt must be counted.
    tx.commit().await?;
    match result.as_str() {
        "ok" => {
            me.phone_verified = true;
            Ok(Json(me))
        }
        "wrong" => Err(ApiError::BadRequest("that code is not correct".into())),
        "expired" => Err(ApiError::BadRequest(
            "that code has expired; request a new one".into(),
        )),
        "locked" => Err(ApiError::BadRequest(
            "too many wrong attempts; request a new code".into(),
        )),
        "none" => Err(ApiError::BadRequest("request a code first".into())),
        _ => Err(ApiError::Unauthenticated),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_six_digits_and_hashes_are_bound_to_user_and_number() {
        for _ in 0..200 {
            let code = new_code();
            assert_eq!(code.len(), 6);
            assert!(code.bytes().all(|b| b.is_ascii_digit()));
        }
        let user = Uuid::nil();
        let base = code_hash(user, "+254712345678", "123456");
        assert_eq!(base.len(), 32);
        assert_eq!(base, code_hash(user, "+254712345678", "123456"));
        assert_ne!(base, code_hash(user, "+254712345678", "123457"));
        assert_ne!(base, code_hash(user, "+254712345679", "123456"));
        assert_ne!(
            base,
            code_hash(Uuid::from_u128(1), "+254712345678", "123456")
        );
    }

    #[test]
    fn the_message_fits_one_sms_and_passes_the_sender_rules() {
        let text = message("123456");
        assert!(sms::valid_text(&text), "{text}");
        assert!(text.contains("123456"));
    }
}
