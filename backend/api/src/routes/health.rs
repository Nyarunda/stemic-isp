use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Serialize;
use std::time::Duration;

use crate::state::AppState;

/// Highest migration this build expects. Readiness fails until it is applied.
pub const EXPECTED_SCHEMA_VERSION: i32 = 30;

#[derive(Serialize)]
pub struct Health {
    status: &'static str,
}

pub async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

pub async fn ready(State(state): State<AppState>) -> impl IntoResponse {
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        sqlx::query_scalar::<_, Option<i32>>("SELECT max(version) FROM isp.schema_version")
            .fetch_one(&state.pool),
    )
    .await;
    match result {
        Ok(Ok(Some(version))) if version >= EXPECTED_SCHEMA_VERSION => {
            (StatusCode::OK, Json(Health { status: "ready" }))
        }
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Health {
                status: "not_ready",
            }),
        ),
    }
}
