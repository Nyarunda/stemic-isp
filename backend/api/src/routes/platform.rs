//! Platform administration (our own staff): ISP organisations.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::password::validate_new_password;
use crate::auth::{AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::validate::{normalise_email, validate_display_name, validate_slug};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct TenantSummary {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub members: i64,
}

pub async fn list_tenants(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<TenantSummary>>> {
    ctx.require_platform()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let rows = sqlx::query_as::<_, TenantSummary>(
        "SELECT t.id, t.slug, t.display_name, t.status, t.created_at, \
                (SELECT count(*) FROM isp.memberships m WHERE m.tenant_id = t.id) AS members \
         FROM isp.tenants t ORDER BY t.created_at DESC LIMIT 500",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct CreateTenantRequest {
    pub slug: String,
    pub display_name: String,
    pub owner_email: String,
    pub owner_name: String,
    pub owner_password: String,
}

/// Creates an ISP and its first owner account in one transaction.
pub async fn create_tenant(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<CreateTenantRequest>,
) -> ApiResult<(StatusCode, Json<TenantSummary>)> {
    ctx.require_platform()?;
    let slug = validate_slug(&request.slug)?;
    let display_name = validate_display_name(&request.display_name)?;
    let owner_email = normalise_email(&request.owner_email)?;
    let owner_name = validate_display_name(&request.owner_name)?;
    validate_new_password(&request.owner_password)?;
    // Refuse before the expensive hash if the owner email already has an
    // account: linking existing accounts needs the owner's consent
    // (invitation workflow), not a platform-side shortcut.
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let owner_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM isp.users WHERE email = $1)")
            .bind(&owner_email)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    if owner_exists {
        return Err(ApiError::Conflict(
            "owner must accept an invitation before account linking".into(),
        ));
    }
    // Hash outside any transaction so no connection is held during the slow step.
    let hash = state.hasher.hash(request.owner_password).await?;

    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let tenant_id = Uuid::new_v4();
    sqlx::query("INSERT INTO isp.tenants (id, slug, display_name) VALUES ($1, $2, $3)")
        .bind(tenant_id)
        .bind(&slug)
        .bind(&display_name)
        .execute(&mut *tx)
        .await?;

    // A concurrent request can still create the same email between the check
    // and here; the unique constraint then fails this transaction (409).
    let owner_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.users (id, email, display_name, password_hash) VALUES ($1, $2, $3, $4)",
    )
    .bind(owner_id)
    .bind(&owner_email)
    .bind(&owner_name)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;

    sqlx::query("INSERT INTO isp.memberships (tenant_id, user_id, role_key, created_by) VALUES ($1, $2, 'owner', $3)")
        .bind(tenant_id)
        .bind(owner_id)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;

    audit::record(
        &mut tx,
        &AuditEvent::new("platform.tenant_create", Outcome::Success)
            .tenant(tenant_id)
            .actor(ctx.user_id)
            .platform()
            .target("tenant", tenant_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "slug": slug, "owner_user_id": owner_id })),
    )
    .await?;

    let summary = sqlx::query_as::<_, TenantSummary>(
        "SELECT t.id, t.slug, t.display_name, t.status, t.created_at, 1::bigint AS members FROM isp.tenants t WHERE t.id = $1",
    )
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(summary)))
}
