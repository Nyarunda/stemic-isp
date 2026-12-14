//! Go-live checklist: a read-only summary of what an ISP has set up and what
//! still needs attention before a pilot. Everything is worked out from data the
//! ISP already has. Nothing here changes a setting, a router or a payment, and
//! the two things that are not allowed yet (live M-Pesa, router control) are
//! always reported as blocked, whatever the data says.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde_json::{json, Value};

use crate::auth::AuthContext;
use crate::db;
use crate::error::ApiResult;
use crate::secrets_store;
use crate::sms_notices::SECRET_NAME;
use crate::state::AppState;

fn item(key: &str, group: &str, label: &str, status: &str, note: &str, link: &str) -> Value {
    json!({ "key": key, "group": group, "label": label, "status": status, "note": note, "link": link })
}

fn ready_if(ok: bool) -> &'static str {
    if ok {
        "ready"
    } else {
        "attention"
    }
}

pub async fn get(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let t = tenant.tenant_id;

    let (staff, plans, customers, routers, observed): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM isp.memberships WHERE tenant_id = $1 AND status = 'active'), \
                (SELECT count(*) FROM isp.service_plans WHERE tenant_id = $1 AND retired_at IS NULL), \
                (SELECT count(*) FROM isp.customers WHERE tenant_id = $1 AND closed_at IS NULL), \
                (SELECT count(*) FROM isp.routers WHERE tenant_id = $1 AND retired_at IS NULL), \
                (SELECT count(*) FROM isp.router_observations WHERE tenant_id = $1 \
                    AND captured_at > now() - interval '15 minutes')",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let (portal, batches): (bool, i64) = sqlx::query_as(
        "SELECT coalesce((SELECT enabled FROM isp.portal_settings WHERE tenant_id = $1), false), \
                (SELECT count(*) FROM isp.voucher_batches WHERE tenant_id = $1)",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let mpesa: Option<(String, bool)> =
        sqlx::query_as("SELECT environment, enabled FROM isp.mpesa_settings WHERE tenant_id = $1")
            .bind(t)
            .fetch_optional(&mut *tx)
            .await?;
    let sms_on: bool = sqlx::query_scalar(
        "SELECT coalesce((SELECT enabled FROM isp.sms_settings WHERE tenant_id = $1), false)",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let sms_key = secrets_store::list(&mut tx, t)
        .await?
        .iter()
        .any(|s| s.name == SECRET_NAME);
    let (escalation, categories): (bool, i64) = sqlx::query_as(
        "SELECT coalesce((SELECT escalation_phone IS NOT NULL FROM isp.ticket_sla_settings WHERE tenant_id = $1), false), \
                (SELECT count(*) FROM isp.ticket_categories WHERE tenant_id = $1)",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let sandbox_ready = matches!(&mpesa, Some((env, on)) if env == "sandbox" && *on);
    let items = vec![
        item(
            "staff",
            "Organisation",
            "Team",
            ready_if(staff >= 2),
            if staff >= 2 {
                "Two or more active staff."
            } else {
                "Add at least one more staff member so work is not tied to one person."
            },
            "/users",
        ),
        item(
            "plans",
            "Selling",
            "Plans",
            ready_if(plans >= 1),
            if plans >= 1 {
                "At least one active plan."
            } else {
                "Create a plan customers can buy."
            },
            "/plans",
        ),
        item(
            "channel",
            "Selling",
            "Way to sell",
            ready_if(portal || batches > 0),
            if portal || batches > 0 {
                "The hotspot portal is on, or vouchers exist."
            } else {
                "Turn on the hotspot portal or make a voucher batch."
            },
            "/portal-settings",
        ),
        item(
            "customers",
            "Selling",
            "Customers",
            ready_if(customers >= 1),
            if customers >= 1 {
                "You have customers on record."
            } else {
                "Add your first customer."
            },
            "/customers",
        ),
        item(
            "mpesa_sandbox",
            "Payments",
            "M-Pesa test mode",
            ready_if(sandbox_ready),
            if sandbox_ready {
                "Test mode is set up and on."
            } else {
                "Save your paybill or till and switch test mode on."
            },
            "/mpesa",
        ),
        item(
            "mpesa_live",
            "Payments",
            "Live M-Pesa",
            "blocked",
            "Not authorised yet. It cannot be switched on from here.",
            "/mpesa",
        ),
        item(
            "sms",
            "Messages",
            "Text messages",
            ready_if(state.sms.enabled() && sms_on && sms_key),
            if !state.sms.enabled() {
                "Switched off for the whole platform."
            } else if !sms_on {
                "Turn on text messages in SMS settings."
            } else if !sms_key {
                "The sending key is not saved yet."
            } else {
                "On and ready to send."
            },
            "/sms",
        ),
        item(
            "support",
            "Support",
            "Response targets and escalation",
            ready_if(escalation && categories > 0),
            if escalation && categories > 0 {
                "An escalation contact and categories are set."
            } else {
                "Set an escalation contact in Support settings."
            },
            "/support-settings",
        ),
        item(
            "routers",
            "Network",
            "Routers added",
            ready_if(routers >= 1),
            if routers >= 1 {
                "At least one router is in the inventory."
            } else {
                "Add your router to the inventory."
            },
            "/routers",
        ),
        item(
            "checks",
            "Network",
            "Router checks running",
            ready_if(observed > 0),
            if observed > 0 {
                "Router checks arrived in the last 15 minutes."
            } else {
                "No router checks are running yet."
            },
            "/network/incidents",
        ),
        item(
            "router_control",
            "Network",
            "Router control",
            "blocked",
            "Waiting for the independent security review and your approval.",
            "/routers",
        ),
    ];
    let attention = items.iter().filter(|i| i["status"] == "attention").count();
    let blocked = items.iter().filter(|i| i["status"] == "blocked").count();
    Ok(Json(json!({
        "items": items, "attention": attention, "blocked": blocked,
        "summary": if attention == 0 { "Ready for a test-mode pilot." } else { "Some items need attention." },
    })))
}
