//! Stored previews and approvals for "repair hotspot" and "change hotspot IP". See
//! `docs/router-repair-and-hotspot-ip-design.md`.
//!
//! * Preview reads the router through the `HotspotReader` seam, makes the plan and stores it. Nothing is sent.
//! * Approval needs an owner with MFA, the router's write switches on, and a fresh read that still matches the
//!   preview (setup unchanged, same plan, same router record, under ten minutes old). It works once.
//! * Applying is not built: an approved run waits for the executor, which stays unconnected until the lab review.
//! * The audit holds the run id and kind only, never addresses or names.

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::Permission;
use isp_routeros::hotspot_plan::{
    check_preview, plan_change_ip, plan_repair, Cidr, Plan, Preview, Snapshot, TokenError, Wanted,
    TOKEN_LIFETIME,
};
use isp_routeros::write::Name;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::time::Duration;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::router_writes;
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WantedRequest {
    pub interface: String,
    pub server: String,
    pub profile: String,
    pub pool: String,
    pub network: String,
    pub gateway: String,
    pub pool_first: String,
    pub pool_last: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    /// `repair` or `change_ip`.
    pub kind: String,
    pub wanted: WantedRequest,
}

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn name(value: &str) -> ApiResult<()> {
    Name::parse(value)
        .map(|_| ())
        .map_err(|_| bad("a name is not valid"))
}

pub(crate) fn wanted_from(request: &WantedRequest) -> ApiResult<Wanted> {
    for n in [
        &request.interface,
        &request.server,
        &request.profile,
        &request.pool,
    ] {
        name(n)?;
    }
    let ip = |v: &str| {
        v.parse::<Ipv4Addr>()
            .map_err(|_| bad("an address is not valid"))
    };
    Ok(Wanted {
        interface: request.interface.clone(),
        server: request.server.clone(),
        profile: request.profile.clone(),
        pool: request.pool.clone(),
        network: Cidr::parse(&request.network).map_err(|_| bad("the network is not valid"))?,
        gateway: ip(&request.gateway)?,
        pool_first: ip(&request.pool_first)?,
        pool_last: ip(&request.pool_last)?,
    })
}

fn wanted_json(w: &Wanted) -> Value {
    json!({
        "interface": w.interface, "server": w.server, "profile": w.profile, "pool": w.pool,
        "network": w.network.to_string(), "gateway": w.gateway.to_string(),
        "pool_first": w.pool_first.to_string(), "pool_last": w.pool_last.to_string(),
    })
}

fn wanted_back(v: &Value) -> Option<Wanted> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let ip = |k: &str| s(k)?.parse::<Ipv4Addr>().ok();
    Some(Wanted {
        interface: s("interface")?,
        server: s("server")?,
        profile: s("profile")?,
        pool: s("pool")?,
        network: Cidr::parse(&s("network")?).ok()?,
        gateway: ip("gateway")?,
        pool_first: ip("pool_first")?,
        pool_last: ip("pool_last")?,
    })
}

/// What the router had, for a person to restore by hand. Names and addresses only.
fn snapshot_json(s: &Snapshot) -> Value {
    json!({
        "pools": s.pools.iter().map(|p| json!({"name": p.0, "first": p.1.to_string(), "last": p.2.to_string()})).collect::<Vec<_>>(),
        "profiles": s.profiles.iter().map(|p| json!({"name": p.0, "pool": p.1})).collect::<Vec<_>>(),
        "addresses": s.addresses.iter().map(|a| json!({"interface": a.0, "network": a.1.to_string(), "address": a.2.to_string()})).collect::<Vec<_>>(),
        "dhcp_networks": s.dhcp_networks.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
        "dhcp_servers": s.dhcp_servers.iter().map(|d| json!({"interface": d.0, "pool": d.1})).collect::<Vec<_>>(),
        "hotspot_servers": s.hotspot_servers.iter().map(|h| json!({"name": h.0, "interface": h.1, "profile": h.2})).collect::<Vec<_>>(),
        "nat_rules": s.nat_rules.iter().map(|n| json!({"tag": n.0, "network": n.1.to_string()})).collect::<Vec<_>>(),
    })
}

fn plan_json(p: &Plan) -> Value {
    json!({
        "items": p.items.iter().map(|i| json!({
            "piece": format!("{:?}", i.piece),
            "action": format!("{:?}", i.action),
            "disconnects_guests": i.disconnects_guests,
        })).collect::<Vec<_>>(),
        "blockers": p.blockers.iter().map(ToString::to_string).collect::<Vec<_>>(),
    })
}

fn make_plan(kind: &str, read: &crate::hotspot_reader::HotspotRead, wanted: &Wanted) -> Plan {
    if kind == "change_ip" {
        plan_change_ip(
            &read.snapshot,
            wanted,
            &read.management,
            &read.other_networks,
        )
    } else {
        plan_repair(&read.snapshot, wanted, &read.management)
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Run {
    pub id: Uuid,
    pub kind: String,
    pub status: String,
    pub wanted: Value,
    pub plan: Value,
    pub previous_values: Value,
    pub guests_online: i32,
    pub disconnects_guests: bool,
    pub blocked: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub approved_at: Option<time::OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub cancelled_at: Option<time::OffsetDateTime>,
    /// Seconds the preview stays usable (0 once it is not).
    pub seconds_left: i64,
}

const COLUMNS: &str = "id, kind, status, wanted, plan, previous_values, guests_online, disconnects_guests, blocked, \
    created_at, approved_at, cancelled_at, \
    CASE WHEN status = 'previewed' THEN greatest(0, $3 - extract(epoch FROM now() - created_at))::bigint ELSE 0 END \
    AS seconds_left";

async fn router_revision(
    conn: &mut sqlx::PgConnection,
    tenant: Uuid,
    router: Uuid,
) -> ApiResult<i64> {
    let row: Option<(i64, bool)> = sqlx::query_as(
        "SELECT revision, retired_at IS NULL FROM isp.routers WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(router)
    .fetch_optional(conn)
    .await?;
    match row {
        None => Err(ApiError::NotFound),
        Some((_, false)) => Err(ApiError::Conflict("that router is retired".into())),
        Some((revision, true)) => Ok(revision),
    }
}

fn require_owner_mfa(ctx: &AuthContext) -> ApiResult<()> {
    if !ctx.mfa_enabled {
        return Err(ApiError::MfaSetupRequired);
    }
    if !ctx.mfa_verified {
        return Err(ApiError::MfaRequired);
    }
    Ok(())
}

pub async fn preview(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<PreviewRequest>,
) -> ApiResult<Json<Run>> {
    let tenant = ctx.require_tenant(Permission::RoutersWrites)?;
    require_owner_mfa(&ctx)?;
    if request.kind != "repair" && request.kind != "change_ip" {
        return Err(bad("kind must be repair or change_ip"));
    }
    let wanted = wanted_from(&request.wanted)?;
    {
        let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
        router_revision(&mut tx, tenant.tenant_id, id).await?;
        tx.commit().await?;
    }
    let read = state
        .hotspot_reader
        .read(tenant.tenant_id, id)
        .await
        .map_err(|_| ApiError::Conflict("the router could not be read".into()))?;
    let plan = make_plan(&request.kind, &read, &wanted);
    if plan.is_empty() {
        return Err(ApiError::Conflict("there is nothing to change".into()));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersWrites,
        true,
    )
    .await?;
    let revision = router_revision(&mut tx, tenant.tenant_id, id).await?;
    let run: Uuid = sqlx::query_scalar(
        "INSERT INTO isp.router_change_runs (tenant_id, router_id, kind, wanted, plan, previous_values, \
         snapshot_hash, plan_hash, router_revision, guests_online, disconnects_guests, blocked, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING id",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&request.kind)
    .bind(wanted_json(&wanted))
    .bind(plan_json(&plan))
    .bind(snapshot_json(&read.snapshot))
    .bind(read.snapshot.hash().to_vec())
    .bind(plan.hash().to_vec())
    .bind(revision)
    .bind(i32::try_from(plan.guests_online).unwrap_or(i32::MAX))
    .bind(plan.disconnects_guests())
    .bind(!plan.blockers.is_empty())
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.hotspot_change.preview", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router_change_run", run)
            .ip(meta.ip.as_deref())
            .details(json!({"kind": request.kind})),
    )
    .await?;
    let row = fetch(&mut tx, tenant.tenant_id, id, run).await?;
    tx.commit().await?;
    Ok(Json(row))
}

async fn fetch(
    conn: &mut sqlx::PgConnection,
    tenant: Uuid,
    router: Uuid,
    run: Uuid,
) -> ApiResult<Run> {
    sqlx::query_as::<_, Run>(&format!(
        "SELECT {COLUMNS} FROM isp.router_change_runs WHERE tenant_id = $1 AND router_id = $2 AND id = $4"
    ))
    .bind(tenant)
    .bind(router)
    .bind(TOKEN_LIFETIME.as_secs() as f64)
    .bind(run)
    .fetch_optional(conn)
    .await?
    .ok_or(ApiError::NotFound)
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Run>>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, Run>(&format!(
        "SELECT {COLUMNS} FROM isp.router_change_runs WHERE tenant_id = $1 AND router_id = $2 \
         ORDER BY created_at DESC LIMIT 50"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(TOKEN_LIFETIME.as_secs() as f64)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn detail(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path((id, run)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Run>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let row = fetch(&mut tx, tenant.tenant_id, id, run).await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveRequest {
    /// Must be true when the plan disconnects guests.
    #[serde(default)]
    pub accept_disconnect: bool,
}

fn token_message(e: TokenError) -> &'static str {
    match e {
        TokenError::Expired => "the preview is too old; make a new one",
        TokenError::RouterChanged => "the router changed since the preview; make a new one",
        TokenError::PlanChanged => "this is no longer the plan that was previewed; make a new one",
        TokenError::RevisionChanged => {
            "the router record changed since the preview; make a new one"
        }
        TokenError::Blocked => "this plan is blocked and cannot be approved",
    }
}

/// A stored preview: status, kind, wanted, snapshot hash, plan hash, router revision, disconnects, age in seconds.
type Stored = (String, String, Value, Vec<u8>, Vec<u8>, i64, bool, f64);

pub async fn approve(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path((id, run)): Path<(Uuid, Uuid)>,
    Json(request): Json<ApproveRequest>,
) -> ApiResult<Json<Run>> {
    let tenant = ctx.require_tenant(Permission::RoutersWrites)?;
    require_owner_mfa(&ctx)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersWrites,
        true,
    )
    .await?;
    let stored: Option<Stored> = sqlx::query_as(
        "SELECT status, kind, wanted, snapshot_hash, plan_hash, router_revision, disconnects_guests, \
         extract(epoch FROM now() - created_at)::float8 \
         FROM isp.router_change_runs WHERE tenant_id = $1 AND router_id = $2 AND id = $3",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((status, kind, wanted, snap_hash, plan_hash, revision, disconnects, age)) = stored
    else {
        return Err(ApiError::NotFound);
    };
    if status != "previewed" {
        return Err(ApiError::Conflict("this preview was already used".into()));
    }
    if disconnects && !request.accept_disconnect {
        return Err(bad(
            "accept_disconnect is required: guests will be disconnected",
        ));
    }
    if !router_writes::allowed(&state, &mut tx, tenant.tenant_id, id).await? {
        return Err(ApiError::Conflict(
            "router writes are off for this router".into(),
        ));
    }
    let current_revision = router_revision(&mut tx, tenant.tenant_id, id).await?;
    let wanted = wanted_back(&wanted).ok_or(ApiError::NotFound)?;
    let read = state
        .hotspot_reader
        .read(tenant.tenant_id, id)
        .await
        .map_err(|_| ApiError::Conflict("the router could not be read".into()))?;
    let fresh = make_plan(&kind, &read, &wanted);
    let preview = Preview {
        snapshot_hash: snap_hash.try_into().map_err(|_| ApiError::NotFound)?,
        plan_hash: plan_hash.try_into().map_err(|_| ApiError::NotFound)?,
        router_revision: revision,
        age: Duration::from_secs_f64(age.max(0.0)),
    };
    check_preview(&preview, &read.snapshot, &fresh, current_revision)
        .map_err(|e| ApiError::Conflict(token_message(e).into()))?;
    let done = sqlx::query(
        "UPDATE isp.router_change_runs SET status = 'approved', approved_by = $4, approved_at = now() \
         WHERE tenant_id = $1 AND router_id = $2 AND id = $3 AND status = 'previewed'",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(run)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() != 1 {
        return Err(ApiError::Conflict("this preview was already used".into()));
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.hotspot_change.approve", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router_change_run", run)
            .ip(meta.ip.as_deref())
            .details(json!({"kind": kind})),
    )
    .await?;
    let row = fetch(&mut tx, tenant.tenant_id, id, run).await?;
    tx.commit().await?;
    Ok(Json(row))
}

pub async fn cancel(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path((id, run)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Run>> {
    let tenant = ctx.require_tenant(Permission::RoutersWrites)?;
    require_owner_mfa(&ctx)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::RoutersWrites,
        true,
    )
    .await?;
    let kind: Option<(String,)> = sqlx::query_as(
        "UPDATE isp.router_change_runs SET status = 'cancelled', cancelled_at = now() \
         WHERE tenant_id = $1 AND router_id = $2 AND id = $3 AND status = 'previewed' RETURNING kind",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((kind,)) = kind else {
        // Either it is not there or it is no longer waiting.
        fetch(&mut tx, tenant.tenant_id, id, run).await?;
        return Err(ApiError::Conflict("this preview was already used".into()));
    };
    audit::record(
        &mut tx,
        &AuditEvent::new("routers.hotspot_change.cancel", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router_change_run", run)
            .ip(meta.ip.as_deref())
            .details(json!({"kind": kind})),
    )
    .await?;
    let row = fetch(&mut tx, tenant.tenant_id, id, run).await?;
    tx.commit().await?;
    Ok(Json(row))
}

/// A setup script for a brand-new hotspot, as text to read and paste by hand. Builds text only: no router is
/// contacted, nothing is stored, no secret is included, and nothing is audited because nothing changes.
pub async fn setup_script(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<WantedRequest>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let wanted = wanted_from(&request)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let found: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM isp.routers WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    if found.is_none() {
        return Err(ApiError::NotFound);
    }
    let text = isp_routeros::setup_script::hotspot_script(&wanted)
        .map_err(|_| bad("a name is not valid"))?;
    Ok(Json(json!({ "preview_only": true, "text": text })))
}

#[derive(Deserialize)]
pub struct MaintenanceRequest {
    /// `backup`, `harden_services` or `reboot`.
    pub kind: String,
    /// Required for `harden_services`: the private network allowed to reach API-SSL.
    pub allowed_from: Option<String>,
}

/// A maintenance script for one router as text to read and paste by hand. Builds text only: no router is
/// contacted, nothing is stored, no secret is included, and nothing is audited because nothing changes.
pub async fn maintenance_script(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<MaintenanceRequest>,
) -> ApiResult<Json<Value>> {
    use isp_routeros::setup_script::{maintenance_script as build, Maintenance};
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let kind = match request.kind.as_str() {
        "backup" => Maintenance::Backup,
        "harden_services" => Maintenance::HardenServices,
        "reboot" => Maintenance::Reboot,
        _ => return Err(bad("kind must be backup, harden_services or reboot")),
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let found: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM isp.routers WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    if found.is_none() {
        return Err(ApiError::NotFound);
    }
    let text = build(kind, request.allowed_from.as_deref())
        .map_err(|_| bad("the network must be a private address range such as 100.96.0.0/16"))?;
    Ok(Json(json!({ "preview_only": true, "text": text })))
}

#[derive(Deserialize)]
pub struct ManagementRequest {
    /// `prepare` (make the router's own tunnel key) or `connect` (after the public key is registered).
    pub stage: String,
}

/// The two-step script that brings a router under Stemic's management over the tunnel. Text only: no router is
/// contacted, nothing is stored, and no secret or private key is included.
pub async fn management_script(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<ManagementRequest>,
) -> ApiResult<Json<Value>> {
    use isp_routeros::setup_script::{management_script as build, Stage};
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let stage = match request.stage.as_str() {
        "prepare" => Stage::Prepare,
        "connect" => Stage::Connect,
        _ => return Err(bad("stage must be prepare or connect")),
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let router: Option<(i32,)> = sqlx::query_as(
        "SELECT api_port FROM isp.routers WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((api_port,)) = router else {
        return Err(ApiError::NotFound);
    };
    let tunnel: Option<String> = sqlx::query_scalar(
        "SELECT host(tunnel_ip) FROM isp.wireguard_peers WHERE tenant_id = $1 AND router_id = $2 AND revoked_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let tunnel_ip = tunnel.and_then(|t| t.parse::<Ipv4Addr>().ok());
    if stage == Stage::Connect && tunnel_ip.is_none() {
        return Err(ApiError::Conflict(
            "register this router's public key first".into(),
        ));
    }
    let port = u16::try_from(api_port).map_err(|_| bad("the router's API port is not valid"))?;
    let text = build(stage, tunnel_ip, port).map_err(|_| bad("the script could not be built"))?;
    Ok(Json(json!({ "preview_only": true, "text": text })))
}
