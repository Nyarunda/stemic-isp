//! Support SLA settings: the response and resolution targets per priority and
//! the phone that gets a text when a ticket is far past its target. Needs
//! `tickets.settings`; targets are never read or written without it.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const PRIORITIES: [&str; 4] = ["urgent", "high", "normal", "low"];
const DEFAULTS: [(i32, i32); 4] = [(30, 240), (60, 480), (240, 1440), (480, 4320)];

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

pub async fn get(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsSettings)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let mut targets = Vec::new();
    for (priority, (first, resolve)) in PRIORITIES.iter().zip(DEFAULTS) {
        let row: Option<(i32, i32)> = sqlx::query_as(
            "SELECT first_response_minutes, resolution_minutes FROM isp.ticket_sla_policies \
             WHERE tenant_id = $1 AND priority = $2",
        )
        .bind(tenant.tenant_id)
        .bind(priority)
        .fetch_optional(&mut *tx)
        .await?;
        let (f, r) = row.unwrap_or((first, resolve));
        targets.push(json!({
            "priority": priority, "first_response_minutes": f, "resolution_minutes": r,
            "default_first_response_minutes": first, "default_resolution_minutes": resolve,
        }));
    }
    let phone: Option<String> = sqlx::query_scalar(
        "SELECT escalation_phone FROM isp.ticket_sla_settings WHERE tenant_id = $1",
    )
    .bind(tenant.tenant_id)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    let incident_tickets: bool = sqlx::query_scalar(
        "SELECT coalesce((SELECT incident_tickets FROM isp.ticket_sla_settings WHERE tenant_id = $1), true)",
    )
    .bind(tenant.tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "targets": targets, "escalation_phone": phone, "incident_tickets": incident_tickets,
    })))
}

/// Also accepts the read-only default fields the GET view returns.
#[derive(Deserialize)]
pub struct Target {
    priority: String,
    first_response_minutes: i32,
    resolution_minutes: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Put {
    targets: Vec<Target>,
    escalation_phone: Option<String>,
    /// Open a ticket automatically for each network incident (default on).
    incident_tickets: Option<bool>,
}

pub async fn put(
    State(state): State<AppState>,
    ctx: AuthContext,
    Json(body): Json<Put>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TicketsSettings)?;
    if body.targets.len() != 4
        || !PRIORITIES
            .iter()
            .all(|p| body.targets.iter().filter(|t| t.priority == *p).count() == 1)
    {
        return Err(bad("send one target for each priority"));
    }
    for t in &body.targets {
        if !(5..=129_600).contains(&t.first_response_minutes)
            || !(5..=129_600).contains(&t.resolution_minutes)
        {
            return Err(bad("targets are between 5 minutes and 90 days"));
        }
        if t.resolution_minutes < t.first_response_minutes {
            return Err(bad("resolution cannot be shorter than first response"));
        }
    }
    let phone = match body
        .escalation_phone
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        None => None,
        Some(raw) => Some(
            auth::identifier::normalise_phone(raw)
                .filter(|p| crate::sms::valid_phone(p))
                .ok_or_else(|| bad("the escalation phone must be a Kenyan mobile number"))?,
        ),
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TicketsSettings,
        true,
    )
    .await?;
    for t in &body.targets {
        sqlx::query(
            "INSERT INTO isp.ticket_sla_policies \
                 (tenant_id, priority, first_response_minutes, resolution_minutes, updated_by) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (tenant_id, priority) DO UPDATE SET \
                 first_response_minutes = EXCLUDED.first_response_minutes, \
                 resolution_minutes = EXCLUDED.resolution_minutes, \
                 updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(tenant.tenant_id)
        .bind(&t.priority)
        .bind(t.first_response_minutes)
        .bind(t.resolution_minutes)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO isp.ticket_sla_settings (tenant_id, escalation_phone, updated_by, incident_tickets) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id) DO UPDATE SET escalation_phone = EXCLUDED.escalation_phone, \
             updated_by = EXCLUDED.updated_by, incident_tickets = EXCLUDED.incident_tickets, \
             updated_at = now()",
    )
    .bind(tenant.tenant_id)
    .bind(&phone)
    .bind(ctx.user_id)
    .bind(body.incident_tickets.unwrap_or(true))
    .execute(&mut *tx)
    .await?;
    // Targets only; the phone number is never written to the audit log.
    audit::record(
        &mut tx,
        &AuditEvent::new("ticket.sla.updated", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .details(json!({
                "targets": body.targets.iter().map(|t| json!({
                    "priority": t.priority,
                    "first_response_minutes": t.first_response_minutes,
                    "resolution_minutes": t.resolution_minutes,
                })).collect::<Vec<_>>(),
                "escalation_contact_set": phone.is_some(),
                "incident_tickets": body.incident_tickets.unwrap_or(true),
            })),
    )
    .await?;
    tx.commit().await?;
    get(State(state), ctx).await
}
