//! Monthly (PPPoE) customers through RADIUS: who may connect and how fast,
//! the counters their routers report, and staff issuing a customer's secret.
//! Nothing here talks to a router. See docs/radius-integration.md.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use isp_domain::Permission;
use serde::Deserialize;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::radius;
use crate::routes::radius::{record_failure, refuse, token_ok};
use crate::routes::vouchers::{
    hash_code, key_for_issue, normalise_code, pretty, random_code, KEY_NAME,
};
use crate::secrets_store;
use crate::state::AppState;

fn secret_hash(key: &[u8], tenant_id: Uuid, account: &str, code: &str) -> ApiResult<Vec<u8>> {
    hash_code(key, tenant_id, &format!("pppoe|{account}|{code}"))
}

type Row = (
    i32,
    i32,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    OffsetDateTime,
    OffsetDateTime,
);

/// A monthly customer: the account number and the secret staff issued. Whether
/// they may connect, and how fast, comes from the paid periods the billing code
/// already keeps (`isp.access_intent`), so suspending a customer or letting a
/// period run out stops the next login with no command to any router.
pub(crate) async fn pppoe(
    state: &AppState,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    tenant_id: Uuid,
    mac: &str,
    username: &str,
    password: &str,
) -> ApiResult<Response> {
    let key = secrets_store::get(&mut tx, &state.config.keyring, tenant_id, KEY_NAME).await?;
    let customer: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT c.id, s.secret_hash FROM isp.customers c \
           JOIN isp.customer_access_secrets s ON s.tenant_id = c.tenant_id AND s.customer_id = c.id \
          WHERE c.tenant_id = $1 AND c.account_number = $2 AND c.closed_at IS NULL",
    )
    .bind(tenant_id)
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?;
    let secret = normalise_code(password);
    let ok = match (&customer, &key, &secret) {
        (Some((_, stored)), Some(key), Some(code)) => {
            let given = secret_hash(key, tenant_id, username, code)?;
            bool::from(given.as_slice().ct_eq(stored))
        }
        _ => false,
    };
    let Some((customer_id, _)) = customer.filter(|_| ok) else {
        record_failure(&mut tx, &state.config.keyring, tenant_id, mac).await?;
        tx.commit().await?;
        return Ok(refuse());
    };
    let intent: Option<String> = sqlx::query_scalar("SELECT isp.access_intent($1)")
        .bind(customer_id)
        .fetch_one(&mut *tx)
        .await?;
    // The period that is running, or the latest one that ended (for grace).
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.down_kbps, p.up_kbps, p.data_cap_mb, p.fup_down_kbps, p.fup_up_kbps, \
                p.grace_down_kbps, p.grace_up_kbps, e.starts_at, e.eff_ends_at \
           FROM isp.subscriptions s \
           JOIN isp.effective_periods e ON e.tenant_id = s.tenant_id AND e.subscription_id = s.id \
           JOIN isp.subscription_periods p ON p.tenant_id = e.tenant_id AND p.id = e.period_id \
          WHERE s.tenant_id = $1 AND s.customer_id = $2 AND e.eff_ends_at > e.starts_at \
          ORDER BY e.starts_at DESC LIMIT 5",
    )
    .bind(tenant_id)
    .bind(customer_id)
    .fetch_all(&mut *tx)
    .await?;
    let now = OffsetDateTime::now_utc();
    let current = rows
        .iter()
        .find(|r| r.7 <= now && now < r.8)
        .or_else(|| rows.iter().find(|r| r.8 <= now));
    let plan = current.map(|r| radius::Plan {
        down_kbps: r.0,
        up_kbps: r.1,
        data_cap_mb: r.2,
        fup_down_kbps: r.3,
        fup_up_kbps: r.4,
        grace_down_kbps: r.5,
        grace_up_kbps: r.6,
    });
    let used: i64 = match current {
        Some(r) => {
            sqlx::query_scalar(
                "SELECT coalesce(sum(input_octets + output_octets), 0)::bigint \
                   FROM isp.radius_sessions \
                  WHERE tenant_id = $1 AND customer_id = $2 AND started_at >= $3",
            )
            .bind(tenant_id)
            .bind(customer_id)
            .bind(r.7)
            .fetch_one(&mut *tx)
            .await?
        }
        None => 0,
    };
    let left = current
        .map(|r| (r.8 - now).whole_seconds())
        .filter(|l| *l > 0);
    let verdict = radius::decide_service(
        intent.as_deref().unwrap_or("blocked"),
        plan.as_ref(),
        used,
        left,
    );
    match verdict {
        radius::Service::Reject => {
            record_failure(&mut tx, &state.config.keyring, tenant_id, mac).await?;
            tx.commit().await?;
            Ok(refuse())
        }
        radius::Service::Accept {
            down_kbps,
            up_kbps,
            timeout_seconds,
        } => {
            tx.commit().await?;
            Ok((
                StatusCode::OK,
                Json(json!({
                    "reply:Session-Timeout": { "value": [timeout_seconds], "op": ":=" },
                    "reply:Mikrotik-Rate-Limit": { "value": [format!("{up_kbps}k/{down_kbps}k")], "op": ":=" },
                })),
            )
                .into_response())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    status: String,
    session_id: String,
    username: String,
    nas_identifier: String,
    /// The device's address as the router reports it; only its one-way code is kept.
    #[serde(default)]
    calling_station_id: String,
    #[serde(default)]
    nas_ip: String,
    #[serde(default)]
    input_octets: i64,
    #[serde(default)]
    output_octets: i64,
    #[serde(default)]
    session_seconds: i64,
}

/// FreeRADIUS accounting: what a router says a session has used. Only counters
/// are kept. Always answers 200 so a bad packet is never retried in a loop.
pub async fn account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(a): Json<Account>,
) -> ApiResult<Response> {
    if state.config.radius_token_sha256.is_none() {
        return Err(ApiError::NotFound);
    }
    if !token_ok(&state, &headers) {
        return Ok(refuse());
    }
    let done = || Ok((StatusCode::OK, Json(json!({}))).into_response());
    let Some((tenant_id, router_id)) = radius::nas_from_identifier(&a.nas_identifier) else {
        return done();
    };
    let session_ok = !a.session_id.is_empty()
        && a.session_id.len() <= 64
        && a.session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let counters_ok = a.input_octets >= 0 && a.output_octets >= 0 && a.session_seconds >= 0;
    let user_ok = a.username.len() == 7 && a.username.bytes().all(|b| b.is_ascii_digit());
    if !session_ok || !counters_ok {
        return done();
    }
    let scope = Scope {
        tenant_id: Some(tenant_id),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(&state.pool, &scope).await?;
    if !crate::routes::radius::router_is_ours(&mut tx, tenant_id, router_id).await?
        || !crate::routes::radius::source_allowed(
            &mut tx,
            state.config.radius_source_check,
            tenant_id,
            router_id,
            &a.nas_ip,
        )
        .await?
    {
        tx.commit().await?;
        return done();
    }
    if !user_ok {
        // A voucher or portal pass: keep only the counters and the device's one-way code.
        record_hotspot(&state, &mut tx, tenant_id, router_id, &a).await?;
        tx.commit().await?;
        return done();
    }
    let customer: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.customers WHERE tenant_id = $1 AND account_number = $2",
    )
    .bind(tenant_id)
    .bind(&a.username)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(customer_id) = customer {
        // Counters only ever go up, whatever order the packets arrive in, and a
        // closed session is never reopened.
        sqlx::query(
            "INSERT INTO isp.radius_sessions \
                 (tenant_id, session_id, customer_id, input_octets, output_octets, session_seconds, closed, router_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (tenant_id, router_id, session_id) DO UPDATE SET \
                 updated_at = now(), \
                 input_octets = greatest(isp.radius_sessions.input_octets, EXCLUDED.input_octets), \
                 output_octets = greatest(isp.radius_sessions.output_octets, EXCLUDED.output_octets), \
                 session_seconds = greatest(isp.radius_sessions.session_seconds, EXCLUDED.session_seconds), \
                 closed = EXCLUDED.closed \
              WHERE NOT isp.radius_sessions.closed AND isp.radius_sessions.customer_id = EXCLUDED.customer_id",
        )
        .bind(tenant_id)
        .bind(&a.session_id)
        .bind(customer_id)
        .bind(a.input_octets)
        .bind(a.output_octets)
        .bind(a.session_seconds)
        .bind(a.status == "Stop")
        .bind(router_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    done()
}

/// Staff issue a customer's network secret. It is shown once; issuing again
/// replaces it. The user name is the customer's account number.
pub async fn issue_secret(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let account: Option<String> = sqlx::query_scalar(
        "SELECT account_number FROM isp.customers WHERE tenant_id = $1 AND id = $2 AND closed_at IS NULL",
    )
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .fetch_optional(&mut *tx)
    .await?;
    let account = account.ok_or(ApiError::NotFound)?;
    let key = key_for_issue(&mut tx, &state, tenant.tenant_id).await?;
    let code = random_code();
    let hash = secret_hash(&key, tenant.tenant_id, &account, &code)?;
    sqlx::query(
        "INSERT INTO isp.customer_access_secrets (tenant_id, customer_id, secret_hash, issued_by) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (tenant_id, customer_id) DO UPDATE SET \
             secret_hash = EXCLUDED.secret_hash, issued_by = EXCLUDED.issued_by, issued_at = now()",
    )
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .bind(&hash)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("customer.access_secret.issued", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", customer_id),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "username": account, "password": pretty(&code) }),
    ))
}

/// Ask the router to end this customer's open sessions now. Only queues the request: nothing
/// is sent unless the operator runs the disconnect worker, and only to a router with a saved target.
pub async fn disconnect_customer(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(customer_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let queued = sqlx::query(
        "INSERT INTO isp.radius_disconnects (tenant_id, router_id, customer_id, session_id, requested_by) \
         SELECT s.tenant_id, s.router_id, s.customer_id, s.session_id, $3 \
           FROM isp.radius_sessions s \
          WHERE s.tenant_id = $1 AND s.customer_id = $2 AND NOT s.closed AND s.router_id IS NOT NULL \
            AND s.updated_at > now() - interval '1 day' \
            AND NOT EXISTS (SELECT 1 FROM isp.radius_disconnects d WHERE d.tenant_id = s.tenant_id \
                              AND d.session_id = s.session_id AND d.state = 'pending')",
    )
    .bind(tenant.tenant_id)
    .bind(customer_id)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    audit::record(
        &mut tx,
        &AuditEvent::new("customer.disconnect.requested", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", customer_id),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "queued": queued })))
}

async fn record_hotspot(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    tenant_id: Uuid,
    router_id: Uuid,
    a: &Account,
) -> ApiResult<()> {
    let Some(mac) = radius::normalise_mac(&a.calling_station_id) else {
        return Ok(());
    };
    let Some(key) = secrets_store::get(tx, &state.config.keyring, tenant_id, KEY_NAME).await?
    else {
        return Ok(());
    };
    let device = crate::routes::radius::device_key(&key, tenant_id, &mac)?;
    sqlx::query(
        "INSERT INTO isp.hotspot_sessions \
             (tenant_id, session_id, router_id, device, input_octets, output_octets, session_seconds, closed) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (tenant_id, router_id, session_id) DO UPDATE SET \
             updated_at = now(), \
             input_octets = greatest(isp.hotspot_sessions.input_octets, EXCLUDED.input_octets), \
             output_octets = greatest(isp.hotspot_sessions.output_octets, EXCLUDED.output_octets), \
             session_seconds = greatest(isp.hotspot_sessions.session_seconds, EXCLUDED.session_seconds), \
             closed = EXCLUDED.closed \
          WHERE NOT isp.hotspot_sessions.closed AND isp.hotspot_sessions.device = EXCLUDED.device",
    )
    .bind(tenant_id)
    .bind(&a.session_id)
    .bind(router_id)
    .bind(device)
    .bind(a.input_octets)
    .bind(a.output_octets)
    .bind(a.session_seconds)
    .bind(a.status == "Stop")
    .execute(tx)
    .await?;
    Ok(())
}
