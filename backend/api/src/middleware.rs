//! Cross-cutting request protection.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;
use crate::state::AppState;

/// State-changing API requests must come from the configured app origin.
/// Together with `SameSite=Strict` session cookies this blocks cross-site
/// request forgery.
pub async fn require_same_origin(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if !safe {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if !origin_allowed(&state, request.headers(), origin).await {
            return ApiError::BadOrigin.into_response();
        }
    }
    next.run(request).await
}

/// The configured app origin always passes. With separate addresses switched on, an origin also
/// passes when it is exactly this request's own host (same scheme as the app origin) and that host
/// is one of ours, so a page on one address cannot act on behalf of another.
async fn origin_allowed(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    origin: Option<&str>,
) -> bool {
    let Some(origin) = origin else {
        return false;
    };
    if origin == state.config.app_origin {
        return true;
    }
    if !state.config.hosts.enforced() {
        return false;
    }
    let scheme = if state.config.app_origin.starts_with("https://") {
        "https://"
    } else {
        "http://"
    };
    let Some(origin_host) = origin.strip_prefix(scheme) else {
        return false;
    };
    let Some(request_host) = crate::host::request_host(headers) else {
        return false;
    };
    if crate::host::normalise(origin_host).as_deref() != Some(request_host.as_str())
        || origin_host != request_host
    {
        return false;
    }
    !matches!(
        crate::host::surface(state, headers).await,
        Ok(crate::host::Surface::Unknown) | Err(_)
    )
}

/// Security headers on every response; API responses are never cached.
pub async fn security_headers(request: Request<Body>, next: Next) -> Response {
    let is_api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // The API returns data, never a page: nothing may load from or into it.
    // The web app's own policy belongs to whatever serves its files
    // (see docs/t3a-public-support.md).
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    if is_api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}
