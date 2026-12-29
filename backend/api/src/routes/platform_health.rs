//! Platform staff only: how ready each ISP is (counts of what is missing, no
//! customer, payment or message data) and whether this deployment is set up
//! safely. Read-only; nothing here changes an ISP, a router or a payment.

use std::time::Instant;

use crate::auth::{AuthContext, PlatformPermission};
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::db::{self, Scope};
use crate::error::ApiResult;
use crate::routes::readiness::{evaluate, summarise};
use crate::state::AppState;

/// Most ISPs checked in one request; the list says when more exist.
const MAX_ISPS: i64 = 200;

/// An event that has waited longer than this (ten minutes) means the relay is stuck or behind.
const OUTBOX_LAG_LIMIT_SECONDS: i64 = 600;

pub async fn readiness(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let tenants: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, display_name, status FROM isp.tenants WHERE status = 'active' \
          ORDER BY created_at DESC LIMIT $1",
    )
    .bind(MAX_ISPS)
    .fetch_all(&mut *tx)
    .await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.tenants WHERE status = 'active'")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;

    let mut rows = Vec::new();
    let (mut ready, mut preparing) = (0_i64, 0_i64);
    for (id, name, status) in tenants {
        // Each ISP is read in its own transaction, scoped to it alone, the way a worker does.
        let scope = Scope {
            tenant_id: Some(id),
            system_worker: true,
            ..Scope::default()
        };
        let mut tx = db::begin_scoped(&state.pool, &scope).await?;
        let items = evaluate(&state, &mut tx, id).await?;
        tx.commit().await?;
        let summary = summarise(items);
        let missing: Vec<String> = summary["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|i| i["status"] == "attention")
                    .filter_map(|i| i["label"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if missing.is_empty() {
            ready += 1;
        } else {
            preparing += 1;
        }
        rows.push(json!({
            "id": id, "name": name, "status": status,
            "attention": summary["attention"], "blocked": summary["blocked"],
            "stage": summary["stage"], "missing": missing,
        }));
    }
    Ok(Json(json!({
        "items": rows, "total": total, "shown": rows.len(),
        "ready": ready, "preparing": preparing,
        "note": "Setup checks only. They do not prove payments, backups, recovery or router control work.",
    })))
}

/// Is this deployment set up safely, and is it alive. Settings are reported as
/// facts about the configuration (never their values).
pub async fn health(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let started = Instant::now();
    let version: Option<i32> = sqlx::query_scalar("SELECT max(version) FROM isp.schema_version")
        .fetch_one(&state.pool)
        .await?;
    let db_ms = started.elapsed().as_millis() as i64;
    // Events that are due but not yet handed on. Counts and ages only; no payload.
    let mut tx = db::begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let (waiting, oldest_seconds): (i64, Option<i64>) = sqlx::query_as(
        "SELECT count(*), floor(extract(epoch FROM now() - min(created_at)))::bigint \
           FROM isp.outbox_events WHERE published_at IS NULL AND available_at <= now()",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let outbox_ok = oldest_seconds.is_none_or(|s| s <= OUTBOX_LAG_LIMIT_SECONDS);
    let c = &state.config;
    let check = |key: &str, label: &str, ok: bool, note: &str| json!({ "key": key, "label": label, "status": if ok { "ok" } else { "attention" }, "note": note });
    let origin_https = c.app_origin.starts_with("https://");
    let items = vec![
        check(
            "database",
            "Database answers",
            version.is_some(),
            "Reached the database.",
        ),
        check(
            "schema",
            "Database is up to date",
            version.is_some_and(|v| v >= crate::routes::health::EXPECTED_SCHEMA_VERSION),
            "The database has every update this version needs.",
        ),
        check(
            "cookies",
            "Secure sign-in cookies",
            c.cookie_secure,
            "Sign-in cookies are only sent over HTTPS.",
        ),
        check(
            "origin",
            "Public address uses HTTPS",
            origin_https,
            "The address customers and staff use starts with https.",
        ),
        check(
            "mock_pay",
            "Test payments are off",
            !c.portal_mock_payments,
            "The portal's pretend payment is switched off.",
        ),
        check(
            "proxies",
            "Trusted proxies set",
            !c.trusted_proxies.is_empty(),
            "Real visitor addresses are read from a trusted proxy.",
        ),
        check(
            "radius",
            "RADIUS authorization configured",
            c.radius_token_sha256.is_some(),
            "The token FreeRADIUS must present is set.",
        ),
        check(
            "outbox",
            "Background events are keeping up",
            outbox_ok,
            "No event has been waiting longer than the limit shown below.",
        ),
        check(
            "sms",
            "Text messages enabled on the platform",
            state.sms.enabled(),
            "Messages can be sent when an ISP turns them on.",
        ),
    ];
    let attention = items.iter().filter(|i| i["status"] == "attention").count();
    Ok(Json(json!({
        "items": items, "attention": attention,
        "database_ms": db_ms, "schema_version": version,
        "pool": { "size": state.pool.size(), "idle": state.pool.num_idle() },
        "outbox": { "waiting": waiting, "oldest_seconds": oldest_seconds, "limit_seconds": OUTBOX_LAG_LIMIT_SECONDS },
        "note": "Disk space, memory, backups and restore tests are checked by your operations tools, not here. See docs/operations.md.",
    })))
}
