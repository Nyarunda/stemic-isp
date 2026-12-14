//! API errors. Internal details are logged server-side; clients receive a
//! stable error code and a safe message only.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("authentication required")]
    Unauthenticated,
    #[error("invalid email or password")]
    InvalidCredentials,
    #[error("a second sign-in step is required")]
    MfaRequired,
    #[error("this role requires two-step sign-in to be set up first")]
    MfaSetupRequired,
    #[error("change your temporary password first")]
    PasswordChangeRequired,
    #[error("the code is not valid")]
    InvalidMfaCode,
    #[error("you do not have permission to do this")]
    Forbidden,
    #[error("verify your mobile number to continue")]
    VerificationRequired,
    #[error("choose an ISP first")]
    NoTenantSelected,
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Conflict(String),
    #[error("too many requests; try again later")]
    RateLimited,
    /// Overloaded (for example no database connection free in time); retry.
    #[error("the service is busy; try again shortly")]
    Unavailable,
    #[error("Invitation delivery is not configured.")]
    InvitationDeliveryNotConfigured,
    #[error("request origin not allowed")]
    BadOrigin,
    #[error("internal error")]
    Internal(String),
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
    message: String,
}

impl ApiError {
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            ApiError::InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            ApiError::MfaRequired => (StatusCode::FORBIDDEN, "mfa_required"),
            ApiError::MfaSetupRequired => (StatusCode::FORBIDDEN, "mfa_setup_required"),
            ApiError::PasswordChangeRequired => (StatusCode::FORBIDDEN, "password_change_required"),
            ApiError::InvalidMfaCode => (StatusCode::UNAUTHORIZED, "invalid_mfa_code"),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::VerificationRequired => (StatusCode::FORBIDDEN, "verification_required"),
            ApiError::NoTenantSelected => (StatusCode::CONFLICT, "no_tenant_selected"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            ApiError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            ApiError::BadOrigin => (StatusCode::FORBIDDEN, "bad_origin"),
            ApiError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            ApiError::InvitationDeliveryNotConfigured => (
                StatusCode::SERVICE_UNAVAILABLE,
                "invitation_delivery_not_configured",
            ),
            ApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let message = match &self {
            ApiError::Internal(detail) => {
                tracing::error!(%detail, "internal error");
                "internal error".to_string()
            }
            other => other.to_string(),
        };
        let mut response = (
            status,
            Json(ErrorBody {
                error: code,
                message,
            }),
        )
            .into_response();
        if matches!(self, ApiError::RateLimited | ApiError::Unavailable) {
            let seconds = if matches!(self, ApiError::RateLimited) {
                "60"
            } else {
                "1"
            };
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static(seconds));
        }
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        if matches!(error, sqlx::Error::PoolTimedOut) {
            tracing::warn!("database pool exhausted; request shed with 503");
            return ApiError::Unavailable;
        }
        if let sqlx::Error::Database(db) = &error {
            match db.code().as_deref() {
                // unique_violation
                Some("23505") => return ApiError::Conflict("that already exists".into()),
                // foreign_key_violation: e.g. an account id from another ISP
                Some("23503") => {
                    return ApiError::BadRequest("a referenced record does not exist".into())
                }
                // check_violation, including unbalanced journal entries
                Some("23514") => return ApiError::BadRequest(db.message().to_string()),
                // insufficient_privilege, including RLS and append-only triggers
                Some("42501") => return ApiError::Forbidden,
                _ => {}
            }
        }
        ApiError::Internal(error.to_string())
    }
}

impl From<isp_secrets::SecretsError> for ApiError {
    fn from(error: isp_secrets::SecretsError) -> Self {
        ApiError::Internal(format!("secrets: {error}"))
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausted_pool_is_shed_with_503_and_retry_after() {
        let response = ApiError::from(sqlx::Error::PoolTimedOut).into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    }

    #[tokio::test]
    async fn missing_invitation_delivery_is_distinct_from_pool_exhaustion() {
        let response = ApiError::InvitationDeliveryNotConfigured.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!response.headers().contains_key(header::RETRY_AFTER));
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "invitation_delivery_not_configured");
        assert_eq!(body["message"], "Invitation delivery is not configured.");
        let busy = ApiError::from(sqlx::Error::PoolTimedOut).into_response();
        let bytes = axum::body::to_bytes(busy.into_body(), 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "unavailable");
    }

    #[test]
    fn rate_limited_responses_say_when_to_retry() {
        let response = ApiError::RateLimited.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "60");
    }
}
