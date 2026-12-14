//! Staff support tickets. No public access, notifications or router operations.
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// How a ticket stands against its targets, worked out when read so it cannot
/// go stale: done (resolved or closed), paused (waiting for the customer),
/// breached, at_risk (under a fifth of a target left) or ok.
pub(crate) const SLA_STATE: &str = "CASE \
    WHEN t.status IN ('resolved','closed') THEN 'done' \
    WHEN t.status = 'pending_customer' THEN 'paused' \
    WHEN (t.first_responded_at IS NULL AND t.first_response_due_at < now()) \
         OR t.resolution_due_at < now() THEN 'breached' \
    WHEN (t.first_responded_at IS NULL \
          AND now() > t.first_response_due_at - (t.first_response_due_at - t.created_at) * 0.2) \
         OR now() > t.resolution_due_at - (t.resolution_due_at - t.created_at) * 0.2 THEN 'at_risk' \
    ELSE 'ok' END";

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn clean(input: &str, max: usize) -> ApiResult<String> {
    let text: String = input.chars().filter(|c| !c.is_control()).collect();
    let text = text.trim();
    if text.is_empty() || text.chars().count() > max {
        return Err(bad("invalid text length"));
    }
    Ok(text.to_owned())
}

fn priority(value: &str) -> ApiResult<()> {
    if !matches!(value, "low" | "normal" | "high" | "urgent") {
        return Err(bad("invalid priority"));
    }
    Ok(())
}

fn transition(old: &str, new: &str, manager: bool) -> bool {
    old == new
        || match old {
            "open" => matches!(new, "in_progress" | "pending_customer" | "resolved"),
            "in_progress" => matches!(new, "pending_customer" | "resolved" | "open"),
            "pending_customer" => matches!(new, "in_progress" | "resolved"),
            "resolved" => matches!(new, "closed" | "open"),
            "closed" => manager && new == "open",
            _ => false,
        }
}

#[allow(clippy::too_many_arguments)]
async fn event(
    conn: &mut PgConnection,
    tenant: Uuid,
    id: Uuid,
    actor: Uuid,
    kind: &str,
    from: Option<&str>,
    to: Option<&str>,
    meta: &ClientMeta,
) -> ApiResult<()> {
    sqlx::query("INSERT INTO isp.ticket_events(tenant_id,ticket_id,kind,from_value,to_value,actor_user_id) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(tenant).bind(id).bind(kind).bind(from).bind(to).bind(actor)
        .execute(&mut *conn).await?;
    let action = format!("ticket.{kind}");
    audit::record(
        conn,
        &AuditEvent::new(&action, Outcome::Success)
            .tenant(tenant)
            .actor(actor)
            .target("ticket", id)
            .ip(meta.ip.as_deref())
            .details(json!({"from":from,"to":to})),
    )
    .await?;
    Ok(())
}

async fn row(conn: &mut PgConnection, tenant: Uuid, id: Uuid, lock: bool) -> ApiResult<Value> {
    let statement = format!(
        "SELECT (to_jsonb(t) - 'tenant_id') || jsonb_build_object('sla_state', {SLA_STATE}) \
         FROM isp.tickets t WHERE tenant_id=$1 AND id=$2{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    sqlx::query_scalar(&statement)
        .bind(tenant)
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or(ApiError::NotFound)
}

fn assigned(ticket: &Value, user: Uuid) -> bool {
    ticket["assignee_user_id"]
        .as_str()
        .and_then(|s| s.parse::<Uuid>().ok())
        == Some(user)
}

#[derive(Deserialize)]
pub struct ListQuery {
    status: Option<String>,
    priority: Option<String>,
    category: Option<Uuid>,
    assignee: Option<String>,
    customer_id: Option<Uuid>,
    router_id: Option<Uuid>,
    source: Option<String>,
    overdue: Option<bool>,
    search: Option<String>,
    sort: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsRead)?;
    if let Some(p) = &q.priority {
        priority(p)?;
    }
    if q.status.as_deref().is_some_and(|s| {
        !matches!(
            s,
            "open" | "in_progress" | "pending_customer" | "resolved" | "closed"
        )
    }) {
        return Err(bad("invalid status"));
    }
    if q.source
        .as_deref()
        .is_some_and(|s| !matches!(s, "staff" | "portal" | "system"))
    {
        return Err(bad("invalid source"));
    }
    let search = q.search.as_deref().unwrap_or("").trim();
    if search.chars().count() > 64 {
        return Err(bad("search too long"));
    }
    let pattern = format!(
        "%{}%",
        search
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let (assignee, unassigned) = match q.assignee.as_deref() {
        None => (None, false),
        Some("me") => (Some(ctx.user_id), false),
        Some("unassigned") => (None, true),
        Some(id) => (
            Some(id.parse::<Uuid>().map_err(|_| bad("invalid assignee"))?),
            false,
        ),
    };
    let order = match q.sort.as_deref().unwrap_or("updated") {
        "updated" => "t.updated_at DESC,t.id DESC",
        "created" => "t.created_at DESC,t.id DESC",
        "due" => "CASE WHEN t.status IN ('open','in_progress') THEN 0 ELSE 1 END,LEAST(CASE WHEN t.first_responded_at IS NULL THEN t.first_response_due_at END,t.resolution_due_at),t.id",
        "priority" => "CASE t.priority WHEN 'urgent' THEN 4 WHEN 'high' THEN 3 WHEN 'normal' THEN 2 ELSE 1 END DESC,t.updated_at DESC,t.id DESC",
        _ => return Err(bad("invalid sort")),
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let offset = q.offset.unwrap_or(0).max(0);
    let late = if q.overdue == Some(true) {
        format!(" AND {SLA_STATE} = 'breached'")
    } else {
        String::new()
    };
    let filter = "FROM isp.tickets t LEFT JOIN isp.customers c ON (c.tenant_id,c.id)=(t.tenant_id,t.customer_id) WHERE t.tenant_id=$1 AND ($2::text IS NULL OR t.status=$2) AND ($3::text IS NULL OR t.priority=$3) AND ($4::uuid IS NULL OR t.category_id=$4) AND ($5::uuid IS NULL OR t.assignee_user_id=$5) AND (NOT $6 OR t.assignee_user_id IS NULL) AND ($7::uuid IS NULL OR t.customer_id=$7) AND ($8::uuid IS NULL OR t.router_id=$8) AND ($9::text IS NULL OR t.source=$9) AND (t.number::text ILIKE $10 OR t.subject ILIKE $10 OR c.name ILIKE $10 OR c.account_number ILIKE $10)";
    let filter = format!("{filter}{late}");
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let count_sql = format!("SELECT count(*) {filter}");
    let page_sql = format!(
        "SELECT (to_jsonb(t)-'tenant_id') || jsonb_build_object('sla_state', {SLA_STATE}) {filter} ORDER BY {order} LIMIT $11 OFFSET $12"
    );
    let total: i64 = sqlx::query_scalar(&count_sql)
        .bind(tenant.tenant_id)
        .bind(&q.status)
        .bind(&q.priority)
        .bind(q.category)
        .bind(assignee)
        .bind(unassigned)
        .bind(q.customer_id)
        .bind(q.router_id)
        .bind(&q.source)
        .bind(&pattern)
        .fetch_one(&mut *tx)
        .await?;
    let items: Vec<Value> = sqlx::query_scalar(&page_sql)
        .bind(tenant.tenant_id)
        .bind(&q.status)
        .bind(&q.priority)
        .bind(q.category)
        .bind(assignee)
        .bind(unassigned)
        .bind(q.customer_id)
        .bind(q.router_id)
        .bind(&q.source)
        .bind(&pattern)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":total,"limit":limit,"offset":offset}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    subject: String,
    category_id: Uuid,
    priority: Option<String>,
    customer_id: Uuid,
    subscription_id: Option<Uuid>,
    router_id: Option<Uuid>,
    order_id: Option<Uuid>,
    message: String,
}

pub async fn create(
    State(state): State<AppState>,
    ctx: AuthContext,
    meta: ClientMeta,
    Json(body): Json<Create>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let tenant = ctx.require_tenant(Permission::TicketsManage)?;
    let tid = tenant.tenant_id;
    let subject = clean(&body.subject, 160)?;
    let message = clean(&body.message, 4000)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tid, Permission::TicketsManage, true).await?;
    sqlx::query("SELECT isp.seed_ticket_categories()")
        .execute(&mut *tx)
        .await?;
    let default: String = sqlx::query_scalar("SELECT default_priority FROM isp.ticket_categories WHERE tenant_id=$1 AND id=$2 AND active")
        .bind(tid).bind(body.category_id).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    let priority_value = body.priority.unwrap_or(default);
    priority(&priority_value)?;
    let customer: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM isp.customers WHERE tenant_id=$1 AND id=$2 AND status<>'closed')")
        .bind(tid).bind(body.customer_id).fetch_one(&mut *tx).await?;
    if !customer {
        return Err(ApiError::NotFound);
    }
    // Keep the counter row locked through the open-ticket count and insert.
    // Concurrent creates in this tenant cannot both pass the customer cap.
    let number: i64 = sqlx::query_scalar("SELECT isp.next_ticket_number()")
        .fetch_one(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.tickets WHERE tenant_id=$1 AND customer_id=$2 AND status NOT IN ('resolved','closed')")
        .bind(tid).bind(body.customer_id).fetch_one(&mut *tx).await?;
    if count >= 5 {
        return Err(ApiError::Conflict("open ticket limit reached".into()));
    }
    let id: Uuid = sqlx::query_scalar("INSERT INTO isp.tickets(tenant_id,number,subject,priority,category_id,customer_id,subscription_id,router_id,order_id,created_by_user_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id")
        .bind(tid).bind(number).bind(subject).bind(priority_value).bind(body.category_id)
        .bind(body.customer_id).bind(body.subscription_id).bind(body.router_id).bind(body.order_id).bind(ctx.user_id)
        .fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO isp.ticket_messages(tenant_id,ticket_id,author_kind,author_user_id,visibility,body) VALUES ($1,$2,'staff',$3,'public',$4)")
        .bind(tid).bind(id).bind(ctx.user_id).bind(message).execute(&mut *tx).await?;
    event(&mut tx, tid, id, ctx.user_id, "created", None, None, &meta).await?;
    let result = row(&mut tx, tid, id, false).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(result)))
}

pub async fn detail(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsRead)?;
    let tid = tenant.tenant_id;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let ticket = row(&mut tx, tid, id, false).await?;
    let internal = tenant.permissions.contains(Permission::TicketsInternal);
    let messages: Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(m)-'tenant_id' FROM isp.ticket_messages m WHERE tenant_id=$1 AND ticket_id=$2 AND ($3 OR visibility='public') ORDER BY created_at,id")
        .bind(tid).bind(id).bind(internal).fetch_all(&mut *tx).await?;
    let events: Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(e)-'tenant_id' FROM isp.ticket_events e WHERE tenant_id=$1 AND ticket_id=$2 AND ($3 OR kind<>'note_added') ORDER BY created_at,id")
        .bind(tid).bind(id).bind(internal).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"ticket":ticket,"messages":messages,"events":events}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    body: String,
    visibility: String,
}

pub async fn message(
    State(state): State<AppState>,
    ctx: AuthContext,
    meta: ClientMeta,
    Path(id): Path<Uuid>,
    Json(body): Json<Message>,
) -> ApiResult<StatusCode> {
    let tenant = ctx.require_tenant(Permission::TicketsRead)?;
    let tid = tenant.tenant_id;
    let manager = tenant.permissions.contains(Permission::TicketsManage);
    let required = if body.visibility == "internal" || !manager {
        Permission::TicketsInternal
    } else {
        Permission::TicketsManage
    };
    ctx.require_tenant(required)?;
    if !matches!(body.visibility.as_str(), "public" | "internal") {
        return Err(bad("invalid visibility"));
    }
    let text = clean(&body.body, 4000)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tid, required, true).await?;
    let ticket = row(&mut tx, tid, id, true).await?;
    if !manager && !assigned(&ticket, ctx.user_id) {
        return Err(ApiError::Forbidden);
    }
    if ticket["status"] == "closed" {
        return Err(ApiError::Conflict("ticket is closed".into()));
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.ticket_messages WHERE tenant_id=$1 AND ticket_id=$2",
    )
    .bind(tid)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if count >= 500 {
        return Err(ApiError::Conflict("message limit reached".into()));
    }
    sqlx::query("INSERT INTO isp.ticket_messages(tenant_id,ticket_id,author_kind,author_user_id,visibility,body) VALUES ($1,$2,'staff',$3,$4,$5)")
        .bind(tid).bind(id).bind(ctx.user_id).bind(&body.visibility).bind(text).execute(&mut *tx).await?;
    sqlx::query("UPDATE isp.tickets SET updated_at=now(),revision=revision+1,first_responded_at=CASE WHEN $3='public' THEN coalesce(first_responded_at,now()) ELSE first_responded_at END WHERE tenant_id=$1 AND id=$2")
        .bind(tid).bind(id).bind(&body.visibility).execute(&mut *tx).await?;
    let kind = if body.visibility == "internal" {
        "note_added"
    } else {
        "replied"
    };
    event(&mut tx, tid, id, ctx.user_id, kind, None, None, &meta).await?;
    tx.commit().await?;
    Ok(StatusCode::CREATED)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    revision: i64,
    status: Option<String>,
    priority: Option<String>,
    category_id: Option<Uuid>,
}

pub async fn update(
    State(state): State<AppState>,
    ctx: AuthContext,
    meta: ClientMeta,
    Path(id): Path<Uuid>,
    Json(body): Json<Update>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsRead)?;
    let tid = tenant.tenant_id;
    let manager = tenant.permissions.contains(Permission::TicketsManage);
    let required = if manager {
        Permission::TicketsManage
    } else {
        Permission::TicketsInternal
    };
    ctx.require_tenant(required)?;
    if !manager && (body.priority.is_some() || body.category_id.is_some()) {
        return Err(ApiError::Forbidden);
    }
    if let Some(p) = &body.priority {
        priority(p)?;
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tid, required, true).await?;
    let old = row(&mut tx, tid, id, true).await?;
    if !manager && !assigned(&old, ctx.user_id) {
        return Err(ApiError::Forbidden);
    }
    if old["revision"].as_i64() != Some(body.revision) {
        return Err(ApiError::Conflict("ticket revision changed".into()));
    }
    if let Some(status) = &body.status {
        if !transition(old["status"].as_str().unwrap_or(""), status, manager) {
            return Err(bad("invalid ticket transition"));
        }
    }
    if let Some(category) = body.category_id {
        let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM isp.ticket_categories WHERE tenant_id=$1 AND id=$2 AND active)").bind(tid).bind(category).fetch_one(&mut *tx).await?;
        if !exists {
            return Err(ApiError::NotFound);
        }
    }
    sqlx::query("UPDATE isp.tickets SET status=coalesce($3,status),priority=coalesce($4,priority),category_id=coalesce($5,category_id),revision=revision+1,updated_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tid).bind(id).bind(&body.status).bind(&body.priority).bind(body.category_id).execute(&mut *tx).await?;
    let new = row(&mut tx, tid, id, false).await?;
    for (field, kind) in [
        ("status", "status_changed"),
        ("priority", "priority_changed"),
        ("category_id", "category_changed"),
    ] {
        if old[field] != new[field] {
            event(
                &mut tx,
                tid,
                id,
                ctx.user_id,
                kind,
                old[field].as_str(),
                new[field].as_str(),
                &meta,
            )
            .await?;
        }
    }
    if old["reopened_count"] != new["reopened_count"] {
        event(&mut tx, tid, id, ctx.user_id, "reopened", None, None, &meta).await?;
    }
    tx.commit().await?;
    Ok(Json(new))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assign {
    assignee_user_id: Option<Uuid>,
    revision: i64,
}

pub async fn assign(
    State(state): State<AppState>,
    ctx: AuthContext,
    meta: ClientMeta,
    Path(id): Path<Uuid>,
    Json(body): Json<Assign>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsAssign)?;
    let tid = tenant.tenant_id;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tid, Permission::TicketsAssign, true).await?;
    let old = row(&mut tx, tid, id, true).await?;
    if old["revision"].as_i64() != Some(body.revision) {
        return Err(ApiError::Conflict("ticket revision changed".into()));
    }
    sqlx::query("UPDATE isp.tickets SET assignee_user_id=$3,revision=revision+1,updated_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tid).bind(id).bind(body.assignee_user_id).execute(&mut *tx).await?;
    let new = row(&mut tx, tid, id, false).await?;
    event(
        &mut tx,
        tid,
        id,
        ctx.user_id,
        "assigned",
        old["assignee_user_id"].as_str(),
        new["assignee_user_id"].as_str(),
        &meta,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(new))
}

pub async fn categories(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<Value>>> {
    let tenant = ctx.require_tenant(Permission::TicketsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    sqlx::query("SELECT isp.seed_ticket_categories()")
        .execute(&mut *tx)
        .await?;
    let rows=sqlx::query_scalar("SELECT to_jsonb(c)-'tenant_id' FROM isp.ticket_categories c WHERE tenant_id=$1 ORDER BY sort_order,id")
        .bind(tenant.tenant_id).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    id: Option<Uuid>,
    name: String,
    active: bool,
    default_priority: String,
    sort_order: i32,
}

pub async fn save_category(
    State(state): State<AppState>,
    ctx: AuthContext,
    meta: ClientMeta,
    Json(body): Json<Category>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsSettings)?;
    let tid = tenant.tenant_id;
    let name = clean(&body.name, 80)?;
    priority(&body.default_priority)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(&mut tx, &ctx, tid, Permission::TicketsSettings, true).await?;
    sqlx::query("SELECT isp.seed_ticket_categories()")
        .execute(&mut *tx)
        .await?;
    let id: Uuid = if let Some(id) = body.id {
        sqlx::query_scalar("UPDATE isp.ticket_categories SET name=$3,active=$4,default_priority=$5,sort_order=$6 WHERE tenant_id=$1 AND id=$2 RETURNING id")
            .bind(tid).bind(id).bind(name).bind(body.active).bind(body.default_priority).bind(body.sort_order).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?
    } else {
        sqlx::query_scalar("INSERT INTO isp.ticket_categories(tenant_id,name,active,default_priority,sort_order) VALUES ($1,$2,$3,$4,$5) RETURNING id")
            .bind(tid).bind(name).bind(body.active).bind(body.default_priority).bind(body.sort_order).fetch_one(&mut *tx).await?
    };
    audit::record(
        &mut tx,
        &AuditEvent::new("ticket.category_saved", Outcome::Success)
            .tenant(tid)
            .actor(ctx.user_id)
            .target("ticket_category", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    let result = sqlx::query_scalar(
        "SELECT to_jsonb(c)-'tenant_id' FROM isp.ticket_categories c WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tid)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(result))
}

pub async fn summary(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let result:Value=sqlx::query_scalar("SELECT jsonb_build_object('by_status',(SELECT coalesce(jsonb_object_agg(status,n),'{}'::jsonb) FROM (SELECT status,count(*) n FROM isp.tickets WHERE tenant_id=$1 GROUP BY status) s),'by_priority',(SELECT coalesce(jsonb_object_agg(priority,n),'{}'::jsonb) FROM (SELECT priority,count(*) n FROM isp.tickets WHERE tenant_id=$1 GROUP BY priority) p),'by_assignee',(SELECT coalesce(jsonb_object_agg(assignee,n),'{}'::jsonb) FROM (SELECT coalesce(assignee_user_id::text,'unassigned') assignee,count(*) n FROM isp.tickets WHERE tenant_id=$1 GROUP BY assignee) a),'overdue',(SELECT count(*) FROM isp.tickets t WHERE t.tenant_id=$1 AND t.status IN ('open','in_progress') AND ((t.first_responded_at IS NULL AND t.first_response_due_at < now()) OR t.resolution_due_at < now())),'sla_available',true)")
        .bind(tenant.tenant_id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(result))
}
