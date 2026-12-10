//! Ledger accounts, journal entries, reversals and encrypted secrets.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry, Posted};
use crate::secrets_store::{self, SecretSummary};
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct AccountView {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub kind: String,
}

pub async fn list_accounts(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<AccountView>>> {
    let tenant = ctx.require_tenant(Permission::JournalRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, AccountView>(
        "SELECT id, code, name, kind FROM isp.accounts WHERE tenant_id = $1 ORDER BY code",
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct CreateAccountRequest {
    pub code: String,
    pub name: String,
    pub kind: String,
}

pub async fn create_account(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<CreateAccountRequest>,
) -> ApiResult<(StatusCode, Json<AccountView>)> {
    let tenant = ctx.require_tenant(Permission::AccountsManage)?;
    if !matches!(
        request.kind.as_str(),
        "asset" | "liability" | "equity" | "income" | "expense"
    ) {
        return Err(ApiError::BadRequest(
            "kind must be asset, liability, equity, income or expense".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::AccountsManage,
        false,
    )
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.accounts (tenant_id, id, code, name, kind) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(request.code.trim())
    .bind(request.name.trim())
    .bind(&request.kind)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("accounts.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("account", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "code": request.code.trim(), "kind": request.kind })),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(AccountView {
            id,
            code: request.code.trim().into(),
            name: request.name.trim().into(),
            kind: request.kind,
        }),
    ))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct LineView {
    pub entry_id: Uuid,
    pub line_no: i16,
    pub account_id: Uuid,
    pub account_code: String,
    pub debit_minor: i64,
    pub credit_minor: i64,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct EntryRow {
    pub id: Uuid,
    pub idempotency_key: String,
    pub currency: String,
    pub memo: String,
    pub reverses_entry_id: Option<Uuid>,
    pub reversed_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub posted_at: OffsetDateTime,
    pub posted_by_email: Option<String>,
}

#[derive(Serialize)]
pub struct EntryView {
    #[serde(flatten)]
    pub entry: EntryRow,
    pub lines: Vec<LineView>,
}

#[derive(Deserialize)]
pub struct ListQuery {
    pub limit: Option<i64>,
}

pub(crate) async fn load_entries(
    conn: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    ids: Option<&[Uuid]>,
    limit: i64,
) -> ApiResult<Vec<EntryView>> {
    let entries = sqlx::query_as::<_, EntryRow>(
        "SELECT e.id, e.idempotency_key, e.currency, e.memo, e.reverses_entry_id, \
                r.id AS reversed_by, e.posted_at, coalesce(u.email, u.username, u.phone) AS posted_by_email \
         FROM isp.journal_entries e \
         LEFT JOIN isp.journal_entries r ON r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id \
         LEFT JOIN isp.users u ON u.id = e.posted_by \
         WHERE e.tenant_id = $1 AND ($2::uuid[] IS NULL OR e.id = ANY($2)) \
         ORDER BY e.posted_at DESC LIMIT $3",
    )
    .bind(tenant_id)
    .bind(ids)
    .bind(limit)
    .fetch_all(&mut *conn)
    .await?;
    let entry_ids: Vec<Uuid> = entries.iter().map(|e| e.id).collect();
    let lines = sqlx::query_as::<_, LineView>(
        "SELECT l.entry_id, l.line_no, l.account_id, a.code AS account_code, l.debit_minor, l.credit_minor \
         FROM isp.journal_lines l JOIN isp.accounts a ON a.tenant_id = l.tenant_id AND a.id = l.account_id \
         WHERE l.tenant_id = $1 AND l.entry_id = ANY($2) ORDER BY l.entry_id, l.line_no",
    )
    .bind(tenant_id)
    .bind(&entry_ids)
    .fetch_all(&mut *conn)
    .await?;
    let mut views: Vec<EntryView> = entries
        .into_iter()
        .map(|entry| EntryView {
            entry,
            lines: Vec::new(),
        })
        .collect();
    for line in lines {
        if let Some(view) = views.iter_mut().find(|v| v.entry.id == line.entry_id) {
            view.lines.push(line);
        }
    }
    Ok(views)
}

pub async fn list_entries(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<EntryView>>> {
    let tenant = ctx.require_tenant(Permission::JournalRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let views = load_entries(
        &mut tx,
        tenant.tenant_id,
        None,
        query.limit.unwrap_or(50).clamp(1, 200),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(views))
}

#[derive(Serialize)]
pub struct PostResponse {
    #[serde(flatten)]
    pub posted: Posted,
    pub entry: Option<EntryView>,
}

async fn respond_posted(
    state: &AppState,
    ctx: &AuthContext,
    posted: Posted,
) -> ApiResult<(StatusCode, Json<PostResponse>)> {
    let tenant = ctx.tenant.as_ref().ok_or(ApiError::NoTenantSelected)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let entry = load_entries(
        &mut tx,
        tenant.tenant_id,
        Some(std::slice::from_ref(&posted.entry_id)),
        1,
    )
    .await?
    .pop();
    tx.commit().await?;
    let status = if posted.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(PostResponse { posted, entry })))
}

pub async fn post_entry(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(entry): Json<NewEntry>,
) -> ApiResult<(StatusCode, Json<PostResponse>)> {
    let tenant = ctx.require_tenant(Permission::JournalPost)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::JournalPost,
        false,
    )
    .await?;
    let posted = journal::post(&mut tx, tenant.tenant_id, Some(ctx.user_id), &entry, None).await?;
    if posted.created {
        audit::record(
            &mut tx,
            &AuditEvent::new("journal.post", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("journal_entry", posted.entry_id)
                .ip(meta.ip.as_deref())
                .details(
                    json!({ "idempotency_key": entry.idempotency_key, "lines": entry.lines.len() }),
                ),
        )
        .await?;
    }
    // The balance check runs here, at COMMIT.
    tx.commit().await?;
    respond_posted(&state, &ctx, posted).await
}

#[derive(Deserialize, Default)]
pub struct ReverseRequest {
    pub memo: Option<String>,
}

pub async fn reverse_entry(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(entry_id): Path<Uuid>,
    Json(request): Json<ReverseRequest>,
) -> ApiResult<(StatusCode, Json<PostResponse>)> {
    let tenant = ctx.require_tenant(Permission::JournalReverse)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::JournalReverse,
        false,
    )
    .await?;
    let posted = journal::reverse(
        &mut tx,
        tenant.tenant_id,
        Some(ctx.user_id),
        entry_id,
        request.memo,
    )
    .await?;
    if posted.created {
        audit::record(
            &mut tx,
            &AuditEvent::new("journal.reverse", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .target("journal_entry", entry_id)
                .ip(meta.ip.as_deref())
                .details(json!({ "reversal_entry_id": posted.entry_id })),
        )
        .await?;
    }
    tx.commit().await?;
    respond_posted(&state, &ctx, posted).await
}

pub async fn list_secrets(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<SecretSummary>>> {
    let tenant = ctx.require_tenant(Permission::SecretsManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = secrets_store::list(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct PutSecretRequest {
    pub value: String,
}

/// Stores an encrypted secret. The value is never returned by any endpoint.
pub async fn put_secret(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(name): Path<String>,
    Json(request): Json<PutSecretRequest>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::SecretsManage)?;
    if secrets_store::is_router_secret(&name) || secrets_store::is_mpesa_secret(&name) {
        return Err(ApiError::Forbidden);
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    crate::auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::SecretsManage,
        false,
    )
    .await?;
    secrets_store::put(
        &mut tx,
        &state.config.keyring,
        tenant.tenant_id,
        &name,
        request.value.as_bytes(),
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("secrets.store", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("secret", &name)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
