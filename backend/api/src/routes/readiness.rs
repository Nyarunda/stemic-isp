//! Go-live checklist: a read-only summary of what an ISP has set up and what
//! still needs attention before a pilot. Everything is worked out from data the
//! ISP already has. Nothing here changes a setting, a router or a payment, and
//! the two things that are not allowed yet (live M-Pesa, router control) are
//! always reported as blocked, whatever the data says.
//!
//! These are configuration checks plus a few signs of life (a test payment, a
//! recent router check). They do not prove that payments or routers work; the
//! `stage` says how far the evidence goes.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde_json::{json, Value};

use crate::auth::AuthContext;
use crate::db;
use crate::error::ApiResult;
use crate::mpesa_c2b::callback_secret_name;
use crate::routes::mpesa::secret_name as mpesa_secret;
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
    let items = evaluate(&state, &mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(summarise(items)))
}

/// Every check for one ISP, read-only. Runs inside a transaction already scoped to it.
pub(crate) async fn evaluate(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    t: uuid::Uuid,
) -> ApiResult<Vec<Value>> {
    // (active staff, active owners, staff who are neither owner nor viewer)
    let (staff, owners, operators): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE role_key = 'owner'), \
                count(*) FILTER (WHERE role_key NOT IN ('owner', 'viewer')) \
           FROM isp.memberships WHERE tenant_id = $1 AND status = 'active'",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let (plans, sellable, customers): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM isp.service_plans WHERE tenant_id = $1 AND retired_at IS NULL), \
                (SELECT count(*) FROM isp.service_plans WHERE tenant_id = $1 AND retired_at IS NULL AND kind = 'hotspot'), \
                (SELECT count(*) FROM isp.customers WHERE tenant_id = $1 AND closed_at IS NULL) \
              + (SELECT count(*) FROM (SELECT 1 FROM isp.hotspot_orders WHERE tenant_id = $1 LIMIT 1) o)",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let (portal, vouchers): (bool, i64) = sqlx::query_as(
        "SELECT coalesce((SELECT enabled FROM isp.portal_settings WHERE tenant_id = $1), false), \
                (SELECT count(*) FROM isp.vouchers WHERE tenant_id = $1 AND state = 'issued')",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let mpesa: Option<(String, bool, bool)> = sqlx::query_as(
        "SELECT environment, enabled, (paybill_shortcode IS NOT NULL OR till_number IS NOT NULL) \
           FROM isp.mpesa_settings WHERE tenant_id = $1",
    )
    .bind(t)
    .fetch_optional(&mut *tx)
    .await?;
    let (test_payments, open_conflicts): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM isp.mpesa_receipts WHERE tenant_id = $1 AND environment = 'sandbox'), \
                (SELECT count(*) FROM isp.mpesa_receipt_conflicts WHERE tenant_id = $1 AND state = 'open')",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    // (on, sender saved, daily limit, sent today, failed in 30 days)
    let sms: (bool, bool, i64, i64, i64) = sqlx::query_as(
        "SELECT coalesce((SELECT enabled FROM isp.sms_settings WHERE tenant_id = $1), false), \
                coalesce((SELECT sender_id IS NOT NULL OR length(brand) > 0 FROM isp.sms_settings WHERE tenant_id = $1), false), \
                coalesce((SELECT daily_cap FROM isp.sms_settings WHERE tenant_id = $1), 0)::bigint, \
                (SELECT count(*) FROM isp.sms_notices WHERE tenant_id = $1 AND state = 'sent' \
                    AND sent_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'), \
                (SELECT count(*) FROM isp.sms_notices WHERE tenant_id = $1 AND state = 'failed' \
                    AND created_at > now() - interval '30 days')",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    let names = secrets_store::list(&mut *tx, t).await?;
    let has = |name: &str| names.iter().any(|s| s.name == name);
    let (escalation, categories, targets): (bool, i64, i64) = sqlx::query_as(
        "SELECT coalesce((SELECT escalation_phone IS NOT NULL FROM isp.ticket_sla_settings WHERE tenant_id = $1), false), \
                (SELECT count(*) FROM isp.ticket_categories WHERE tenant_id = $1 AND active), \
                (SELECT count(*) FROM isp.ticket_sla_policies WHERE tenant_id = $1)",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    // (active routers, with a check in the last 15 minutes, of those answering fine, stale or never checked)
    let (routers, fresh, healthy): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), \
                count(o.router_id) FILTER (WHERE o.captured_at > now() - interval '15 minutes'), \
                count(o.router_id) FILTER (WHERE o.captured_at > now() - interval '15 minutes' AND o.result = 'ok') \
           FROM isp.routers r LEFT JOIN isp.router_observations o \
             ON o.tenant_id = r.tenant_id AND o.router_id = r.id \
          WHERE r.tenant_id = $1 AND r.retired_at IS NULL",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;

    // (routers with a plan assigned, routers with a tunnel key on file, RADIUS or hotspot sessions seen in the last day)
    let (assigned, tunnelled, heard): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(DISTINCT pr.router_id) FROM isp.plan_routers pr \
                   JOIN isp.routers r ON r.tenant_id = pr.tenant_id AND r.id = pr.router_id \
                  WHERE pr.tenant_id = $1 AND r.retired_at IS NULL), \
                (SELECT count(DISTINCT w.router_id) FROM isp.wireguard_peers w \
                   JOIN isp.routers r ON r.tenant_id = w.tenant_id AND r.id = w.router_id \
                  WHERE w.tenant_id = $1 AND w.revoked_at IS NULL AND r.retired_at IS NULL), \
                (SELECT (SELECT count(*) FROM isp.radius_sessions WHERE tenant_id = $1 \
                            AND updated_at > now() - interval '1 day') \
                      + (SELECT count(*) FROM isp.hotspot_sessions WHERE tenant_id = $1 \
                            AND updated_at > now() - interval '1 day'))",
    )
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;

    let (sms_on, sms_sender, sms_cap, sms_today, sms_failed) = sms;
    let sms_key = has(SECRET_NAME);
    let (env, enabled, destination) = mpesa.clone().unwrap_or(("sandbox".into(), false, false));
    let creds = has(&mpesa_secret("sandbox"));
    let callback = has(&callback_secret_name("sandbox"));
    let sandbox_ready = env == "sandbox" && enabled && destination && creds && callback;

    let mpesa_note = if mpesa.is_none() || !destination {
        "Save your paybill or till number."
    } else if !creds {
        "Save the test credentials."
    } else if !callback {
        "Create the callback address for test mode."
    } else if env != "sandbox" || !enabled {
        "Switch test mode on."
    } else {
        "Test credentials, number and callback address are in place."
    };
    let sms_note = if !state.sms.enabled() {
        "Switched off for the whole platform."
    } else if !sms_on {
        "Turn on text messages in SMS settings."
    } else if !sms_sender {
        "Save a sender name."
    } else if !sms_key {
        "The sending key is not saved yet."
    } else if sms_cap <= sms_today {
        "Today's sending limit is used up."
    } else {
        "On, with sending allowance left today."
    };
    let sms_ready = state.sms.enabled() && sms_on && sms_sender && sms_key && sms_cap > sms_today;
    let selling = (portal && sellable > 0) || vouchers > 0;
    let checks_note = if routers == 0 {
        "Add a router first.".to_string()
    } else if fresh == 0 {
        "No router has been checked in the last 15 minutes.".to_string()
    } else if healthy < routers {
        format!(
            "{} of {routers} routers are not answering well or are not being checked.",
            routers - healthy
        )
    } else {
        "Every router was checked recently and answered. This does not prove router control works."
            .to_string()
    };

    let items = vec![
        item(
            "owner",
            "Organisation",
            "Active owner",
            ready_if(owners >= 1),
            if owners >= 1 {
                "An active owner exists."
            } else {
                "Nobody active holds the owner role."
            },
            "/users",
        ),
        item(
            "staff",
            "Organisation",
            "Team",
            ready_if(staff >= 2 && operators >= 1),
            if staff >= 2 && operators >= 1 {
                "Two or more active staff, including someone who can work."
            } else {
                "Add a second active staff member with a working role (not viewer only)."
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
            ready_if(selling),
            if selling {
                "The portal is on with a pass on offer, or unused vouchers exist."
            } else if portal {
                "The portal is on but no active hotspot pass is on offer."
            } else {
                "Turn on the hotspot portal with a pass, or make vouchers."
            },
            "/portal-settings",
        ),
        item(
            "customers",
            "Selling",
            "Customers",
            ready_if(customers >= 1),
            if customers >= 1 {
                "You have customers or hotspot buyers on record."
            } else {
                "Customers appear here when someone buys a pass on the portal. You can also add one by hand."
            },
            "/customers",
        ),
        item(
            "mpesa_sandbox",
            "Payments",
            "M-Pesa test mode",
            ready_if(sandbox_ready),
            mpesa_note,
            "/mpesa",
        ),
        item(
            "test_payment",
            "Payments",
            "A test payment has arrived",
            ready_if(test_payments > 0),
            if test_payments > 0 {
                "At least one test payment was received."
            } else {
                "No test payment has arrived yet. Setup alone does not prove payments work."
            },
            "/mpesa",
        ),
        item(
            "payment_exceptions",
            "Payments",
            "Payments needing a person",
            ready_if(open_conflicts == 0),
            if open_conflicts == 0 {
                "No open payment conflicts."
            } else {
                "Some payments conflict and need a person to look at them."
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
            ready_if(sms_ready),
            sms_note,
            "/sms",
        ),
        item(
            "sms_failures",
            "Messages",
            "Failed text messages",
            ready_if(sms_failed == 0),
            if sms_failed == 0 {
                "None failed in the last 30 days."
            } else {
                "Some messages failed in the last 30 days."
            },
            "/sms",
        ),
        item(
            "support",
            "Support",
            "Escalation contact and categories",
            ready_if(escalation && categories > 0),
            if escalation && categories > 0 {
                "An escalation contact and active categories are set."
            } else {
                "Set an escalation contact and keep at least one category active."
            },
            "/support-settings",
        ),
        item(
            "targets",
            "Support",
            "Response targets",
            ready_if(targets > 0),
            if targets > 0 {
                "Response targets are saved."
            } else {
                "Save response targets for each priority."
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
            "Router checks",
            ready_if(routers >= 1 && healthy == routers),
            &checks_note,
            "/network/incidents",
        ),
        item(
            "router_plans",
            "Network",
            "Plans on a router",
            ready_if(assigned >= 1),
            if assigned >= 1 {
                "At least one router has a plan assigned."
            } else {
                "Assign a plan to a router (Plans, Routers) so customers on it can be served."
            },
            "/plans",
        ),
        item(
            "tunnel",
            "Network",
            "Router tunnel",
            ready_if(routers >= 1 && tunnelled >= routers),
            if routers == 0 {
                "Add a router first."
            } else if tunnelled >= routers {
                "Every router has a tunnel key on file. This does not show the tunnel is up."
            } else {
                "Register each router's tunnel key on its Routers page."
            },
            "/routers",
        ),
        item(
            "radius",
            "Network",
            "RADIUS answering",
            ready_if(heard >= 1),
            if heard >= 1 {
                "A login or usage report reached RADIUS in the last day."
            } else {
                "Nothing has reached RADIUS in the last day. Start it and connect a test router."
            },
            "/online",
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
    Ok(items)
}

pub(crate) fn summarise(items: Vec<Value>) -> Value {
    let attention = items.iter().filter(|i| i["status"] == "attention").count();
    let blocked = items.iter().filter(|i| i["status"] == "blocked").count();
    let config_ready = attention == 0;
    // How far the evidence goes. Production and live are never reached from here.
    let (stage, summary) = if !config_ready {
        ("setup", "Setup is not finished.")
    } else {
        ("sandbox", "Setup is complete and test mode shows signs of life. This is not production readiness.")
    };
    json!({
        "items": items, "attention": attention, "blocked": blocked,
        "stage": stage, "summary": summary,
        "note": "These are setup checks. They do not prove payments, backups, recovery or router control work.",
    })
}
