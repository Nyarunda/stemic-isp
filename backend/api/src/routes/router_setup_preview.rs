//! Router setup preview and dry-run.
//!
//! Read-only. For one router and one kind of setup it returns the exact text an ISP would paste by hand, what that
//! text would do (counted from the text itself), checks against data Stemic already holds, and which approvals are still
//! missing. Nothing is sent to a router, no job is created, nothing is stored except one audit line with the kind. There
//! is no "apply" here and no route that could create one: the result always says applying is not available.
//! Everything in the answer is simulated. Nothing is verified against a real router.

use std::net::Ipv4Addr;

use axum::extract::{Path, State};
use axum::Json;
use isp_domain::Permission;
use isp_routeros::setup_script::{self, RateKind, Stage};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::router_changes::{wanted_from, WantedRequest};
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupPreviewRequest {
    /// `hotspot`, `pppoe`, `wireguard_peer`, `radius`, `api_ssl` or `bandwidth_profile`.
    pub kind: String,
    /// `pppoe` and `bandwidth_profile`: the plan whose speeds are used.
    pub plan_id: Option<Uuid>,
    /// `hotspot`: the names and addresses wanted.
    pub wanted: Option<WantedRequest>,
    /// `api_ssl`: the private network allowed to reach the secure API. Defaults to the tunnel network.
    pub allowed_from: Option<String>,
    /// `radius`: where the router reaches RADIUS. Left as a placeholder when empty.
    pub radius_address: Option<String>,
}

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn check(label: &str, ok: bool, detail: &str) -> Value {
    json!({ "label": label, "ok": ok, "detail": detail })
}

fn step(title: &str, expect: &str) -> Value {
    json!({ "title": title, "expect": expect })
}

/// A profile name from a plan name: lower-case letters, digits and dashes only.
fn slug(plan_name: &str) -> String {
    let mut out = String::from("plan-");
    let mut dash = true;
    for c in plan_name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_end_matches('-');
    out.chars().take(40).collect()
}

/// What the text would do, counted from the text. Lines starting with `/` are commands; those that only read say so.
fn outcome(script: &str) -> Value {
    let commands: Vec<&str> = script
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('/'))
        .collect();
    let reads = commands
        .iter()
        .filter(|l| l.contains(" print") || l.contains(":put"))
        .count();
    json!({
        "commands": commands.len(),
        "read_only": reads,
        "would_change": commands.len() - reads,
        "note": "Simulated from the text. Nothing was sent to the router and nothing has been checked on it.",
    })
}

pub async fn setup_preview(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<SetupPreviewRequest>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::RoutersRead)?;
    let kind = request.kind.as_str();
    if !matches!(
        kind,
        "hotspot" | "pppoe" | "wireguard_peer" | "radius" | "api_ssl" | "bandwidth_profile"
    ) {
        return Err(bad("this kind of setup cannot be previewed"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let router: Option<(String, i32, String)> = sqlx::query_as(
        "SELECT name, api_port, tls_fingerprint FROM isp.routers \
          WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((router_name, api_port, fingerprint)) = router else {
        return Err(ApiError::NotFound);
    };
    let router_switch: bool = sqlx::query_scalar(
        "SELECT COALESCE((SELECT enabled FROM isp.router_write_switch \
                           WHERE tenant_id = $1 AND router_id = $2), false)",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let tunnel: Option<Ipv4Addr> = sqlx::query_scalar::<_, String>(
        "SELECT host(tunnel_ip) FROM isp.wireguard_peers \
          WHERE tenant_id = $1 AND router_id = $2 AND revoked_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .and_then(|t| t.parse().ok());
    let port = u16::try_from(api_port).map_err(|_| bad("the router's API port is not valid"))?;

    let mut checks: Vec<Value> = Vec::new();
    let mut steps: Vec<Value> = vec![step(
        "Take a backup first",
        "/system backup save name=before-stemic, then the file appears under Files",
    )];
    let script = match kind {
        "hotspot" => {
            let wanted = request
                .wanted
                .as_ref()
                .ok_or_else(|| bad("enter the hotspot names and addresses"))?;
            let wanted = wanted_from(wanted)?;
            checks.push(check(
                "Names and addresses are valid",
                true,
                "Checked against the same rules the repair feature uses.",
            ));
            steps.push(step(
                "Paste the script in order",
                "Each /ip command answers with no error",
            ));
            setup_script::hotspot_script(&wanted).map_err(|_| bad("a name is not valid"))?
        }
        "wireguard_peer" => {
            checks.push(check(
                "Router public key is registered in Stemic",
                tunnel.is_some(),
                if tunnel.is_some() {
                    "A tunnel address has been assigned."
                } else {
                    "Register the key first (Routers, Tunnel). Step 2 needs the tunnel address."
                },
            ));
            steps.push(step(
                "Paste step 2",
                "/interface wireguard peers print shows a recent handshake",
            ));
            match tunnel {
                Some(ip) => setup_script::management_script(Stage::Connect, Some(ip), port)
                    .map_err(|_| bad("the script could not be built"))?,
                None => setup_script::management_script(Stage::Prepare, None, port)
                    .map_err(|_| bad("the script could not be built"))?,
            }
        }
        "api_ssl" => {
            let allowed = request.allowed_from.as_deref().unwrap_or("100.96.0.1/32");
            checks.push(check(
                "A certificate fingerprint is on record",
                fingerprint.len() == 64,
                "Stemic already holds one; after this, compare it with what the router prints.",
            ));
            steps.push(step(
                "Paste the certificate commands",
                "/certificate print where name~\"stemic\" shows stemic-ca with K, A and T and stemic-api with K and I; then create the stemic-api login yourself with your own password",
            ));
            steps.push(step(
                "Copy the fingerprint",
                "64 letters and digits after fingerprint=; it must match the fingerprint saved on the router in Stemic",
            ));
            steps.push(step(
                "Confirm the service",
                "/ip service print where name=api-ssl shows it enabled with certificate stemic-api",
            ));
            setup_script::certificate_script(port, allowed).map_err(|_| {
                bad("the network must be a private address range such as 100.96.0.0/16")
            })?
        }
        "radius" => {
            let address = request.radius_address.as_deref().unwrap_or("").trim();
            checks.push(check(
                "RADIUS address given",
                !address.is_empty(),
                "Left as a placeholder you must replace when empty.",
            ));
            checks.push(check(
                "Router has a tunnel address",
                tunnel.is_some(),
                "RADIUS reaches the router over the tunnel.",
            ));
            steps.push(step(
                "Type the shared secret on the router yourself",
                "/radius print shows the entry; the secret is never shown in Stemic",
            ));
            crate::router_config::render(&crate::router_config::Preview {
                tenant: tenant.tenant_id,
                router: id,
                router_name: &router_name,
                radius_address: address,
            })
        }
        "pppoe" | "bandwidth_profile" => {
            let plan_id = request.plan_id.ok_or_else(|| bad("choose a plan"))?;
            let plan: Option<(String, String, i32, i32)> = sqlx::query_as(
                "SELECT name, kind, down_kbps, up_kbps FROM isp.service_plans \
                  WHERE tenant_id = $1 AND id = $2 AND retired_at IS NULL",
            )
            .bind(tenant.tenant_id)
            .bind(plan_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((plan_name, plan_kind, down, up)) = plan else {
                return Err(ApiError::NotFound);
            };
            if kind == "pppoe" && plan_kind != "pppoe" {
                return Err(bad("this plan is not a PPPoE plan"));
            }
            let profile = slug(&plan_name);
            let taken: Vec<String> = sqlx::query_scalar(
                "SELECT name FROM isp.service_plans WHERE tenant_id = $1 AND id <> $2 AND retired_at IS NULL",
            )
            .bind(tenant.tenant_id)
            .bind(plan_id)
            .fetch_all(&mut *tx)
            .await?;
            let clash = taken.iter().any(|n| slug(n) == profile);
            checks.push(check(
                "Profile name is unique among your plans",
                !clash,
                if clash {
                    "Another plan gives the same profile name; rename one of them."
                } else {
                    "No other plan gives this profile name."
                },
            ));
            checks.push(check(
                "Speeds are set",
                down > 0 && up > 0,
                "Taken from the plan; customers are limited by RADIUS too.",
            ));
            steps.push(step(
                "Paste the profile",
                "/ppp profile print (or /ip hotspot user profile print) lists the new profile",
            ));
            let rate = if plan_kind == "pppoe" {
                RateKind::Pppoe
            } else {
                RateKind::Hotspot
            };
            setup_script::rate_profile_script(
                rate,
                &profile,
                u32::try_from(down).unwrap_or(0),
                u32::try_from(up).unwrap_or(0),
            )
            .map_err(|_| bad("the profile could not be built"))?
        }
        _ => return Err(bad("this kind of setup cannot be previewed")),
    };
    let passed = checks.iter().all(|c| c["ok"] == true);
    audit::record(
        &mut tx,
        &AuditEvent::new("router.setup_preview", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("router", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "kind": kind })),
    )
    .await?;
    tx.commit().await?;

    let server_switch = state.config.router_writes_enabled;
    let gates = json!([
        { "key": "independent_review", "label": "Independent lab security review", "open": false,
          "status": "Outstanding. Not recorded in Stemic." },
        { "key": "owner_authorisation", "label": "Written owner authorisation", "open": false,
          "status": "Outstanding. Not recorded in Stemic." },
        { "key": "server_switch", "label": "Server-wide router write switch", "open": server_switch,
          "status": if server_switch { "On (set on the server)" } else { "Off" } },
        { "key": "router_switch", "label": "This router's write switch", "open": router_switch,
          "status": if router_switch { "On" } else { "Off" } },
    ]);
    Ok(Json(json!({
        "kind": kind,
        "router": router_name,
        "simulated": true,
        "verified_against_router": false,
        "checks_passed": passed,
        "checks": checks,
        "steps": steps,
        "outcome": outcome(&script),
        "script": script,
        "secrets_included": false,
        "gates": gates,
        // There is no apply route. This is always false here, whatever the switches say.
        "apply": { "available": false, "reason": "Applying from Stemic is not built. Paste the text yourself." },
    })))
}
