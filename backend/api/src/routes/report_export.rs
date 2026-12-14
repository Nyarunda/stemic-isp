//! M-Pesa report and CSV exports. Read-only. Exports hold money totals, counts
//! and days only: no phone numbers, names, receipt numbers or message text.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::reports::{
    check_range, BillingReport, HotspotPlanSales, ReportQuery, VoucherReport, HOTSPOT_BY_PLAN_SQL,
    REPORT_SQL, VOUCHER_REPORT_SQL,
};
use crate::auth::AuthContext;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct MpesaQuery {
    pub from: String,
    pub to: String,
    /// `production` (default) or `sandbox`. The two are never mixed.
    pub environment: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct MpesaTotals {
    pub receipts: i64,
    pub amount_minor: i64,
    pub verified: i64,
    pub pending: i64,
    pub failed: i64,
    pub matched: i64,
    pub matched_amount_minor: i64,
    pub unmatched: i64,
    pub held: i64,
    pub dismissed: i64,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct MpesaDay {
    pub day: String,
    pub receipts: i64,
    pub amount_minor: i64,
    pub matched_amount_minor: i64,
}

/// Ticket number, priority, category, status, created, first response, resolved, two outcomes.
type SlaRow = (
    i64,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
);

const TZ: &str = "\
WITH tz AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings WHERE tenant_id = $1), \
                            'Africa/Nairobi') AS z), \
     w AS (SELECT ($2::text::date)::timestamp AT TIME ZONE z AS s, \
                  (($3::text::date) + 1)::timestamp AT TIME ZONE z AS e, z FROM tz) ";

const MPESA_TOTALS_SQL: &str = "\
SELECT count(*)::bigint AS receipts, \
       coalesce(sum(r.amount_minor), 0)::bigint AS amount_minor, \
       count(*) FILTER (WHERE r.verification = 'verified')::bigint AS verified, \
       count(*) FILTER (WHERE r.verification = 'pending')::bigint AS pending, \
       count(*) FILTER (WHERE r.verification = 'failed')::bigint AS failed, \
       count(*) FILTER (WHERE r.allocation = 'matched')::bigint AS matched, \
       coalesce(sum(r.amount_minor) FILTER (WHERE r.allocation = 'matched'), 0)::bigint AS matched_amount_minor, \
       count(*) FILTER (WHERE r.allocation = 'unmatched')::bigint AS unmatched, \
       count(*) FILTER (WHERE r.allocation = 'held')::bigint AS held, \
       count(*) FILTER (WHERE r.allocation = 'dismissed')::bigint AS dismissed \
  FROM isp.mpesa_receipts r, w \
 WHERE r.tenant_id = $1 AND r.environment = $4 AND r.trans_time >= w.s AND r.trans_time < w.e";

const MPESA_DAYS_SQL: &str = "\
SELECT to_char((r.trans_time AT TIME ZONE w.z)::date, 'YYYY-MM-DD') AS day, \
       count(*)::bigint AS receipts, \
       coalesce(sum(r.amount_minor), 0)::bigint AS amount_minor, \
       coalesce(sum(r.amount_minor) FILTER (WHERE r.allocation = 'matched'), 0)::bigint AS matched_amount_minor \
  FROM isp.mpesa_receipts r, w \
 WHERE r.tenant_id = $1 AND r.environment = $4 AND r.trans_time >= w.s AND r.trans_time < w.e \
 GROUP BY 1 ORDER BY 1";

fn environment(query: &MpesaQuery) -> ApiResult<String> {
    match query.environment.as_deref() {
        None | Some("") | Some("production") => Ok("production".into()),
        Some("sandbox") => Ok("sandbox".into()),
        Some(_) => Err(ApiError::BadRequest(
            "environment must be production or sandbox".into(),
        )),
    }
}

async fn mpesa_data(
    state: &AppState,
    ctx: &AuthContext,
    query: &MpesaQuery,
) -> ApiResult<(String, MpesaTotals, Vec<MpesaDay>, i64, i64, i64)> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    check_range(&ReportQuery {
        from: query.from.clone(),
        to: query.to.clone(),
    })?;
    let env = environment(query)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let totals = sqlx::query_as::<_, MpesaTotals>(&format!("{TZ}{MPESA_TOTALS_SQL}"))
        .bind(tenant.tenant_id)
        .bind(&query.from)
        .bind(&query.to)
        .bind(&env)
        .fetch_one(&mut *tx)
        .await?;
    let days = sqlx::query_as::<_, MpesaDay>(&format!("{TZ}{MPESA_DAYS_SQL}"))
        .bind(tenant.tenant_id)
        .bind(&query.from)
        .bind(&query.to)
        .bind(&env)
        .fetch_all(&mut *tx)
        .await?;
    // As of now, whatever the range: work waiting for a person.
    let (backlog, backlog_minor): (i64, i64) = sqlx::query_as(
        "SELECT count(*)::bigint, coalesce(sum(amount_minor), 0)::bigint \
           FROM isp.mpesa_receipts \
          WHERE tenant_id = $1 AND environment = $2 AND allocation IN ('unmatched', 'held') \
            AND verification <> 'failed'",
    )
    .bind(tenant.tenant_id)
    .bind(&env)
    .fetch_one(&mut *tx)
    .await?;
    let conflicts: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM isp.mpesa_receipt_conflicts \
          WHERE tenant_id = $1 AND environment = $2 AND state = 'open'",
    )
    .bind(tenant.tenant_id)
    .bind(&env)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((env, totals, days, backlog, backlog_minor, conflicts))
}

pub async fn mpesa_report(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<MpesaQuery>,
) -> ApiResult<Json<Value>> {
    let (env, totals, days, backlog, backlog_minor, conflicts) =
        mpesa_data(&state, &ctx, &query).await?;
    Ok(Json(json!({
        "environment": env,
        "totals": totals,
        "days": days,
        "waiting_for_staff": { "receipts": backlog, "amount_minor": backlog_minor },
        "open_conflicts": conflicts,
    })))
}

// ---- CSV ----

/// A cell that cannot run as a spreadsheet formula and survives commas, quotes
/// and line breaks.
fn cell(text: &str) -> String {
    let risky = text.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let text = if risky {
        format!("'{text}")
    } else {
        text.to_string()
    };
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.contains([',', '"', ';']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn line(cells: &[String]) -> String {
    let mut out = cells.iter().map(|c| cell(c)).collect::<Vec<_>>().join(",");
    out.push_str("\r\n");
    out
}

fn kes(minor: i64) -> String {
    format!("{}.{:02}", minor / 100, (minor % 100).abs())
}

/// `metric,value` rows from a flat report object. Amount fields (`*_minor`) are
/// written in KES, everything else as the plain number.
fn metrics(report: &Value) -> String {
    let mut out = line(&["metric".into(), "value".into()]);
    if let Some(map) = report.as_object() {
        for (key, value) in map {
            let shown = match (value.as_i64(), key.strip_suffix("_minor")) {
                (Some(minor), Some(name)) => (format!("{name}_kes"), kes(minor)),
                (Some(n), None) => (key.clone(), n.to_string()),
                _ => match value {
                    Value::Bool(b) => (key.clone(), b.to_string()),
                    Value::String(t) => (key.clone(), t.clone()),
                    _ => continue,
                },
            };
            out.push_str(&line(&[shown.0, shown.1]));
        }
    }
    out
}

fn csv_response(name: &str, body: String) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response
}

pub async fn export(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(kind): Path<String>,
    Query(query): Query<MpesaQuery>,
) -> ApiResult<Response> {
    let range = format!("{}_to_{}", query.from, query.to);
    let (name, body) = match kind.as_str() {
        "billing" | "hotspot" | "vouchers" => {
            let tenant = ctx.require_tenant(Permission::BillingRead)?;
            check_range(&ReportQuery {
                from: query.from.clone(),
                to: query.to.clone(),
            })?;
            let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
            let body = match kind.as_str() {
                "billing" => {
                    let r = sqlx::query_as::<_, BillingReport>(REPORT_SQL)
                        .bind(tenant.tenant_id)
                        .bind(&query.from)
                        .bind(&query.to)
                        .fetch_one(&mut *tx)
                        .await?;
                    metrics(&serde_json::to_value(r).unwrap_or(Value::Null))
                }
                "vouchers" => {
                    let r = sqlx::query_as::<_, VoucherReport>(VOUCHER_REPORT_SQL)
                        .bind(tenant.tenant_id)
                        .bind(&query.from)
                        .bind(&query.to)
                        .fetch_one(&mut *tx)
                        .await?;
                    metrics(&serde_json::to_value(r).unwrap_or(Value::Null))
                }
                _ => {
                    let rows = sqlx::query_as::<_, HotspotPlanSales>(HOTSPOT_BY_PLAN_SQL)
                        .bind(tenant.tenant_id)
                        .bind(&query.from)
                        .bind(&query.to)
                        .fetch_all(&mut *tx)
                        .await?;
                    let mut out = line(&[
                        "plan".into(),
                        "passes".into(),
                        "sales_with_tax_kes".into(),
                        "sales_excluding_tax_kes".into(),
                        "tax_kes".into(),
                    ]);
                    for r in rows {
                        out.push_str(&line(&[
                            r.plan_name,
                            r.passes.to_string(),
                            kes(r.gross_minor),
                            kes(r.net_minor),
                            kes(r.tax_minor),
                        ]));
                    }
                    out
                }
            };
            tx.commit().await?;
            (format!("{kind}-{range}.csv"), body)
        }
        "sla" => {
            let tenant = ctx.require_tenant(Permission::TicketsRead)?;
            check_range(&ReportQuery {
                from: query.from.clone(),
                to: query.to.clone(),
            })?;
            let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
            // Ticket numbers, times and outcomes only: no subject, message, name or phone.
            let rows: Vec<SlaRow> =
                sqlx::query_as(
                    "WITH tz AS (SELECT coalesce((SELECT time_zone FROM isp.service_settings \
                                                   WHERE tenant_id = $1), 'Africa/Nairobi') AS z) \
                     SELECT t.number, t.priority, c.name, t.status, \
                            to_char(t.created_at AT TIME ZONE tz.z, 'YYYY-MM-DD HH24:MI'), \
                            coalesce(to_char(t.first_responded_at AT TIME ZONE tz.z, 'YYYY-MM-DD HH24:MI'), ''), \
                            coalesce(to_char(t.resolved_at AT TIME ZONE tz.z, 'YYYY-MM-DD HH24:MI'), ''), \
                            CASE WHEN t.first_responded_at IS NOT NULL \
                                 THEN CASE WHEN t.first_responded_at <= t.first_response_due_at THEN 'met' ELSE 'missed' END \
                                 WHEN t.first_response_due_at < now() THEN 'missed' ELSE 'open' END, \
                            CASE WHEN t.resolved_at IS NOT NULL \
                                 THEN CASE WHEN t.resolved_at <= t.resolution_due_at THEN 'met' ELSE 'missed' END \
                                 WHEN t.resolution_due_at < now() THEN 'missed' ELSE 'open' END \
                       FROM isp.tickets t JOIN isp.ticket_categories c \
                         ON (c.tenant_id, c.id) = (t.tenant_id, t.category_id), tz \
                      WHERE t.tenant_id = $1 \
                        AND t.created_at >= (($2::text::date)::timestamp AT TIME ZONE tz.z) \
                        AND t.created_at < ((($3::text::date) + 1)::timestamp AT TIME ZONE tz.z) \
                      ORDER BY t.number LIMIT 20000",
                )
                .bind(tenant.tenant_id)
                .bind(&query.from)
                .bind(&query.to)
                .fetch_all(&mut *tx)
                .await?;
            tx.commit().await?;
            let mut out = line(&[
                "ticket".into(),
                "priority".into(),
                "category".into(),
                "status".into(),
                "created".into(),
                "first_response".into(),
                "resolved".into(),
                "first_response_target".into(),
                "resolution_target".into(),
            ]);
            for r in rows {
                out.push_str(&line(&[
                    r.0.to_string(),
                    r.1,
                    r.2,
                    r.3,
                    r.4,
                    r.5,
                    r.6,
                    r.7,
                    r.8,
                ]));
            }
            (format!("sla-{range}.csv"), out)
        }
        "mpesa" => {
            let (env, totals, days, ..) = mpesa_data(&state, &ctx, &query).await?;
            let mut out = line(&[
                "day".into(),
                "environment".into(),
                "receipts".into(),
                "amount_kes".into(),
                "matched_amount_kes".into(),
            ]);
            for d in days {
                out.push_str(&line(&[
                    d.day,
                    env.clone(),
                    d.receipts.to_string(),
                    kes(d.amount_minor),
                    kes(d.matched_amount_minor),
                ]));
            }
            out.push_str(&line(&[
                "total".into(),
                env.clone(),
                totals.receipts.to_string(),
                kes(totals.amount_minor),
                kes(totals.matched_amount_minor),
            ]));
            (format!("mpesa-{env}-{range}.csv"), out)
        }
        _ => return Err(ApiError::NotFound),
    };
    Ok(csv_response(&name, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_cannot_run_as_formulas_and_are_quoted() {
        assert_eq!(cell("=1+1"), "'=1+1");
        assert_eq!(cell("+254"), "'+254");
        assert_eq!(cell("-5"), "'-5");
        assert_eq!(cell("@x"), "'@x");
        assert_eq!(cell("a,b"), "\"a,b\"");
        assert_eq!(cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(cell("a\nb"), "a b");
        assert_eq!(cell("plain"), "plain");
    }

    #[test]
    fn amounts_are_kes_with_two_decimals() {
        assert_eq!(kes(0), "0.00");
        assert_eq!(kes(5), "0.05");
        assert_eq!(kes(150_050), "1500.50");
    }

    #[test]
    fn metrics_convert_minor_units_only() {
        let text =
            metrics(&json!({"revenue_minor": 12_345, "invoices_issued": 3, "reconciled": true}));
        assert!(text.contains("revenue_kes,123.45"));
        assert!(text.contains("invoices_issued,3"));
        assert!(text.contains("reconciled,true"));
    }
}
