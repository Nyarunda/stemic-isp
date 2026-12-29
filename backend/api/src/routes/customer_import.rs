//! Bulk-add customers from a CSV the ISP already has (for example from the system it is leaving).
//! The first row names the columns: `name` and `phone` are required, `email`, `site` and `notes`
//! optional. A preview (`dry_run`) checks every row and changes nothing; importing is all or
//! nothing, so a file with any bad row adds no one. A number already used by a live customer of
//! this ISP, or repeated in the file, is a bad row, which also makes running the same file twice
//! safe. No router is contacted.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::customers::Details;
use crate::state::AppState;

/// Most customers one file may add.
const MAX_ROWS: usize = 500;
/// Largest file accepted, in bytes.
const MAX_BYTES: usize = 400_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    pub csv: String,
    #[serde(default = "yes")]
    pub dry_run: bool,
}

fn yes() -> bool {
    true
}

#[derive(Serialize)]
pub struct RowReport {
    /// The row's position in the file, counting the header as row 1.
    pub row: usize,
    pub ok: bool,
    /// Why the row is not usable; never contains the row's data.
    pub problem: Option<String>,
}

#[derive(Serialize)]
pub struct ImportReport {
    pub dry_run: bool,
    pub rows: usize,
    pub problems: usize,
    pub imported: usize,
    pub report: Vec<RowReport>,
}

/// Splits CSV text into rows of fields: quoted fields, doubled quotes, CRLF or LF, an optional
/// byte-order mark. Returns `None` for a quote left open.
pub(crate) fn parse_csv(text: &str) -> Option<Vec<Vec<String>>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            _ => field.push(c),
        }
    }
    if quoted {
        return None;
    }
    if any && (!field.is_empty() || !row.is_empty()) {
        row.push(field);
        rows.push(row);
    }
    // Blank lines are ignored.
    rows.retain(|r| !(r.len() == 1 && r[0].trim().is_empty()));
    Some(rows)
}

pub async fn import(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<ImportRequest>,
) -> ApiResult<(StatusCode, Json<ImportReport>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let bad = |m: &str| ApiError::BadRequest(m.into());
    if request.csv.len() > MAX_BYTES {
        return Err(bad("that file is too large; split it into smaller files"));
    }
    let rows =
        parse_csv(&request.csv).ok_or_else(|| bad("the file has a quote that is never closed"))?;
    let Some((header, data)) = rows.split_first() else {
        return Err(bad("the file is empty"));
    };
    let columns: HashMap<String, usize> = header
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_lowercase(), i))
        .collect();
    for needed in ["name", "phone"] {
        if !columns.contains_key(needed) {
            return Err(bad(
                "the first row must name the columns, including name and phone",
            ));
        }
    }
    if let Some(unknown) = columns
        .keys()
        .find(|k| !matches!(k.as_str(), "name" | "phone" | "email" | "site" | "notes"))
    {
        let _ = unknown;
        return Err(bad(
            "only the columns name, phone, email, site and notes are accepted",
        ));
    }
    if data.is_empty() {
        return Err(bad("the file has no customers"));
    }
    if data.len() > MAX_ROWS {
        return Err(bad("a file may have at most 500 customers"));
    }
    let cell = |row: &Vec<String>, name: &str| -> String {
        columns
            .get(name)
            .and_then(|i| row.get(*i))
            .cloned()
            .unwrap_or_default()
    };
    let mut cleaned = Vec::with_capacity(data.len());
    let mut report = Vec::with_capacity(data.len());
    let mut seen = HashSet::new();
    for (i, row) in data.iter().enumerate() {
        let details = Details {
            name: cell(row, "name"),
            phone: cell(row, "phone"),
            email: Some(cell(row, "email")),
            site: cell(row, "site"),
            notes: cell(row, "notes"),
        };
        let mut problem = if row.len() > header.len() {
            Some("this row has more columns than the header".to_string())
        } else {
            None
        };
        let clean = match details.clean() {
            Ok(c) => Some(c),
            Err(ApiError::BadRequest(m)) => {
                problem.get_or_insert(m);
                None
            }
            Err(e) => return Err(e),
        };
        if let Some(c) = &clean {
            if !seen.insert(c.phone.clone()) {
                problem.get_or_insert("this number appears earlier in the file".into());
            }
        }
        report.push(RowReport {
            row: i + 2,
            ok: problem.is_none(),
            problem,
        });
        cleaned.push(clean);
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let phones: Vec<String> = cleaned.iter().flatten().map(|c| c.phone.clone()).collect();
    let taken: HashSet<String> = sqlx::query_scalar(
        "SELECT phone FROM isp.customers WHERE tenant_id = $1 AND closed_at IS NULL \
           AND phone = ANY($2)",
    )
    .bind(tenant.tenant_id)
    .bind(&phones)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    for (r, c) in report.iter_mut().zip(&cleaned) {
        if let Some(c) = c {
            if taken.contains(&c.phone) && r.problem.is_none() {
                r.ok = false;
                r.problem = Some("a customer with this number already exists".into());
            }
        }
    }
    let problems = report.iter().filter(|r| !r.ok).count();
    let mut imported = 0;
    if !request.dry_run && problems == 0 {
        for c in cleaned.iter().flatten() {
            let account_number: String = sqlx::query_scalar("SELECT isp.issue_account_number($1)")
                .bind(tenant.tenant_id)
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO isp.customers (tenant_id, id, account_number, name, phone, email, \
                     site, notes, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(tenant.tenant_id)
            .bind(Uuid::new_v4())
            .bind(&account_number)
            .bind(&c.name)
            .bind(&c.phone)
            .bind(&c.email)
            .bind(&c.site)
            .bind(&c.notes)
            .bind(ctx.user_id)
            .execute(&mut *tx)
            .await?;
            imported += 1;
        }
        audit::record(
            &mut tx,
            &AuditEvent::new("customers.import", Outcome::Success)
                .tenant(tenant.tenant_id)
                .actor(ctx.user_id)
                .ip(meta.ip.as_deref())
                .details(json!({ "customers": imported })),
        )
        .await?;
    } else if !request.dry_run {
        return Err(ApiError::Conflict(
            "fix the rows marked in the preview first; nobody was added".into(),
        ));
    }
    tx.commit().await?;
    Ok((
        StatusCode::OK,
        Json(ImportReport {
            dry_run: request.dry_run,
            rows: data.len(),
            problems,
            imported,
            report,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::parse_csv;

    #[test]
    fn parses_quotes_blank_lines_and_a_byte_order_mark() {
        let rows =
            parse_csv("\u{feff}name,phone\r\n\"Doe, Jane\",0712\n\n\"a \"\"b\"\"\",x").unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1], vec!["Doe, Jane", "0712"]);
        assert_eq!(rows[2][0], "a \"b\"");
        assert!(parse_csv("name\n\"open").is_none());
    }
}
