//! Customer records. Database writes only: nothing here contacts a router,
//! charges anyone or sends a message. Customers are not platform users and
//! have no login. Audit rows carry the customer id only, never the name,
//! phone or email.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::identifier::normalise_phone;
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::routes::validate::normalise_email;
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct CustomerView {
    pub id: Uuid,
    pub account_number: String,
    pub name: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub site: String,
    pub notes: String,
    pub status: String,
    pub revision: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub erased_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

const FIELDS: &str = "id, account_number, name, phone, email, site, notes, status, revision, \
    closed_at, erased_at, created_at, updated_at";

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

/// Escapes LIKE wildcards so a search string is matched literally.
fn like_prefix(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 1);
    for c in input.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// A partial phone number as typed: 0712 34 -> +25471234. Anything that is
/// not digits, spaces, dashes and a leading plus gives no phone search.
fn phone_prefix(input: &str) -> Option<String> {
    let compact: String = input
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')' | '.'))
        .collect();
    if compact.is_empty()
        || !compact
            .chars()
            .enumerate()
            .all(|(i, c)| c.is_ascii_digit() || (i == 0 && c == '+'))
    {
        return None;
    }
    if let Some(local) = compact.strip_prefix('0') {
        Some(format!("+254{local}"))
    } else if compact.starts_with('+') {
        Some(compact)
    } else if compact.starts_with(['7', '1']) {
        // 712 345 is how staff type a Kenyan number without the leading 0.
        Some(format!("+254{compact}"))
    } else {
        Some(format!("+{compact}"))
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    pub search: Option<String>,
    pub status: Option<String>,
    pub after: Option<Uuid>,
    pub limit: Option<i64>,
}

pub async fn list(
    State(state): State<AppState>,
    ctx: AuthContext,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<CustomerView>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    // "no_pass" is active customers whose paid period has ended (or never began).
    let no_pass = query.status.as_deref() == Some("no_pass");
    let status = match query.status.as_deref() {
        None | Some("") => None,
        Some("no_pass") => Some("active".to_string()),
        Some(s @ ("active" | "suspended" | "closed")) => Some(s.to_string()),
        Some(_) => return Err(bad("status must be active, suspended, closed or no_pass")),
    };
    let search = query.search.as_deref().map(str::trim).unwrap_or("");
    if search.chars().count() > 64 {
        return Err(bad("search is too long"));
    }
    // Prefix matches on the three indexed columns, never a free-text scan.
    let (name_like, number_like, phone_like) = if search.is_empty() {
        (None, None, None)
    } else {
        (
            Some(like_prefix(&search.to_lowercase())),
            Some(like_prefix(search)),
            phone_prefix(search).map(|p| like_prefix(&p)),
        )
    };
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, CustomerView>(&format!(
        "SELECT {FIELDS} FROM isp.customers WHERE tenant_id=$1 \
           AND ($2::uuid IS NULL OR id>$2) \
           AND ($3::text IS NULL OR status=$3) \
           AND (NOT $8::boolean OR NOT EXISTS ( \
                SELECT 1 FROM isp.subscriptions sub \
                  JOIN isp.subscription_periods sp ON sp.tenant_id = sub.tenant_id AND sp.subscription_id = sub.id \
                 WHERE sub.tenant_id = customers.tenant_id AND sub.customer_id = customers.id \
                   AND sp.starts_at <= now() AND sp.ends_at > now())) \
           AND ($4::text IS NULL OR lower(name) LIKE $4 OR account_number LIKE $5 \
                OR ($6::text IS NOT NULL AND phone LIKE $6)) \
         ORDER BY id LIMIT $7"
    ))
    .bind(tenant.tenant_id)
    .bind(query.after)
    .bind(status)
    .bind(name_like)
    .bind(number_like)
    .bind(phone_like)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .bind(no_pass)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub async fn get(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<CustomerView>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let row = sqlx::query_as::<_, CustomerView>(&format!(
        "SELECT {FIELDS} FROM isp.customers WHERE tenant_id=$1 AND id=$2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(row))
}

/// One text message sent to a customer, without its text or number: only what happened to it.
#[derive(Serialize, sqlx::FromRow)]
pub struct MessageLine {
    pub id: Uuid,
    pub kind: String,
    pub state: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// The last three text messages sent to this customer's number, newest first.
pub async fn recent_messages(
    State(state): State<AppState>,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<MessageLine>>> {
    let tenant = ctx.require_tenant(Permission::CustomersRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let found: Option<Option<String>> =
        sqlx::query_scalar("SELECT phone FROM isp.customers WHERE tenant_id = $1 AND id = $2")
            .bind(tenant.tenant_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let phone = found.ok_or(ApiError::NotFound)?;
    let rows = match phone {
        Some(phone) => {
            sqlx::query_as::<_, MessageLine>(
                "SELECT id, kind, state, created_at FROM isp.sms_notices \
                  WHERE tenant_id = $1 AND phone = $2 ORDER BY created_at DESC, id DESC LIMIT 3",
            )
            .bind(tenant.tenant_id)
            .bind(phone)
            .fetch_all(&mut *tx)
            .await?
        }
        None => Vec::new(),
    };
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Details {
    pub name: String,
    pub phone: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub site: String,
    #[serde(default)]
    pub notes: String,
}

pub(crate) struct Clean {
    pub(crate) name: String,
    pub(crate) phone: String,
    pub(crate) email: Option<String>,
    pub(crate) site: String,
    pub(crate) notes: String,
}

impl Details {
    pub(crate) fn clean(&self) -> ApiResult<Clean> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
            return Err(bad("name must be 1 to 120 characters"));
        }
        let phone = normalise_phone(&self.phone)
            .ok_or_else(|| bad("enter a valid mobile number, for example 0712 345 678"))?;
        let email = match self.email.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(value) => Some(normalise_email(value)?),
        };
        let site = self.site.trim();
        if site.chars().count() > 200 || site.chars().any(char::is_control) {
            return Err(bad("location must be at most 200 characters"));
        }
        let notes = self.notes.trim();
        if notes.chars().count() > 1000 || notes.chars().any(|c| c.is_control() && c != '\n') {
            return Err(bad("notes must be at most 1000 characters"));
        }
        Ok(Clean {
            name: name.to_string(),
            phone,
            email,
            site: site.to_string(),
            notes: notes.to_string(),
        })
    }
}

pub async fn create(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<Details>,
) -> ApiResult<(StatusCode, Json<CustomerView>)> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let clean = request.clean()?;
    let id = Uuid::new_v4();
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let account_number: String = sqlx::query_scalar("SELECT isp.issue_account_number($1)")
        .bind(tenant.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    let row = sqlx::query_as::<_, CustomerView>(&format!(
        "INSERT INTO isp.customers (tenant_id, id, account_number, name, phone, email, site, \
             notes, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&account_number)
    .bind(&clean.name)
    .bind(&clean.phone)
    .bind(&clean.email)
    .bind(&clean.site)
    .bind(&clean.notes)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(phone_conflict)?;
    audit::record(
        &mut tx,
        &AuditEvent::new("customers.create", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

/// A duplicate live phone number is the one unique violation a user can cause.
fn phone_conflict(error: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &error {
        if db.code().as_deref() == Some("23505") {
            return ApiError::Conflict(
                "another customer of this ISP already uses that mobile number".into(),
            );
        }
    }
    ApiError::from(error)
}

/// Locks the customer and returns its status; refuses a stale revision or
/// an erased record.
async fn require_current(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    id: Uuid,
    revision: i64,
) -> ApiResult<String> {
    let current: Option<(i64, String, Option<OffsetDateTime>)> = sqlx::query_as(
        "SELECT revision, status, erased_at FROM isp.customers \
         WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    let (actual, status, erased) = current.ok_or(ApiError::NotFound)?;
    if actual != revision || erased.is_some() {
        return Err(ApiError::Conflict(
            "customer changed; refresh and try again".into(),
        ));
    }
    Ok(status)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    pub revision: i64,
    pub details: Details,
}

pub async fn update(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<UpdateRequest>,
) -> ApiResult<Json<CustomerView>> {
    let tenant = ctx.require_tenant(Permission::CustomersManage)?;
    let clean = request.details.clean()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::CustomersManage,
        true,
    )
    .await?;
    let status = require_current(&mut tx, tenant.tenant_id, id, request.revision).await?;
    if status == "closed" {
        return Err(ApiError::Conflict(
            "a closed customer cannot be edited".into(),
        ));
    }
    let row = sqlx::query_as::<_, CustomerView>(&format!(
        "UPDATE isp.customers SET name=$3, phone=$4, email=$5, site=$6, notes=$7, \
             revision=revision+1, updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(&clean.name)
    .bind(&clean.phone)
    .bind(&clean.email)
    .bind(&clean.site)
    .bind(&clean.notes)
    .fetch_one(&mut *tx)
    .await
    .map_err(phone_conflict)?;
    audit::record(
        &mut tx,
        &AuditEvent::new("customers.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionRequest {
    pub revision: i64,
}

/// One status change: the audit action, the statuses it may start from and
/// the columns it sets (fixed strings, never user input).
struct Change {
    action: &'static str,
    from: &'static [&'static str],
    set_sql: &'static str,
}

async fn change_status(
    state: AppState,
    meta: ClientMeta,
    ctx: AuthContext,
    id: Uuid,
    revision: i64,
    change: Change,
) -> ApiResult<Json<CustomerView>> {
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
    let status = require_current(&mut tx, tenant.tenant_id, id, revision).await?;
    if !change.from.contains(&status.as_str()) {
        return Err(ApiError::Conflict(format!(
            "a {status} customer cannot be changed this way"
        )));
    }
    let row = sqlx::query_as::<_, CustomerView>(&format!(
        "UPDATE isp.customers SET {}, revision=revision+1, updated_at=now() \
         WHERE tenant_id=$1 AND id=$2 RETURNING {FIELDS}",
        change.set_sql
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new(change.action, Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("customer", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

pub async fn suspend(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RevisionRequest>,
) -> ApiResult<Json<CustomerView>> {
    change_status(
        state,
        meta,
        ctx,
        id,
        request.revision,
        Change {
            action: "customers.suspend",
            from: &["active"],
            set_sql: "status='suspended', suspension_kind='administrative', \
                      suspended_at=now(), suspended_by=isp.current_user_id()",
        },
    )
    .await
}

pub async fn reactivate(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RevisionRequest>,
) -> ApiResult<Json<CustomerView>> {
    change_status(
        state,
        meta,
        ctx,
        id,
        request.revision,
        Change {
            action: "customers.reactivate",
            from: &["suspended"],
            set_sql: "status='active', suspension_kind=NULL, suspended_at=NULL, \
                      suspended_by=NULL, suspension_reason=NULL",
        },
    )
    .await
}

/// Closing is final. The account number is kept and never reused.
pub async fn close(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RevisionRequest>,
) -> ApiResult<Json<CustomerView>> {
    change_status(
        state,
        meta,
        ctx,
        id,
        request.revision,
        Change {
            action: "customers.close",
            from: &["active", "suspended"],
            set_sql: "status='closed', closed_at=now(), suspension_kind=NULL, suspended_at=NULL, \
                      suspended_by=NULL, suspension_reason=NULL",
        },
    )
    .await
}

/// Blanks the personal details of a closed customer. The account number and
/// any financial links stay. This cannot be undone.
pub async fn erase(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(id): Path<Uuid>,
    Json(request): Json<RevisionRequest>,
) -> ApiResult<Json<CustomerView>> {
    change_status(
        state,
        meta,
        ctx,
        id,
        request.revision,
        Change {
            action: "customers.erase",
            from: &["closed"],
            set_sql: "name='Erased customer', phone=NULL, email=NULL, site='', notes='', erased_at=now()",
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_prefix_escapes_wildcards() {
        assert_eq!(like_prefix("ab"), "ab%");
        assert_eq!(like_prefix("a%b_c\\"), "a\\%b\\_c\\\\%");
    }

    #[test]
    fn phone_prefixes_follow_how_numbers_are_typed() {
        assert_eq!(phone_prefix("0712 34").as_deref(), Some("+25471234"));
        assert_eq!(phone_prefix("+254 712").as_deref(), Some("+254712"));
        assert_eq!(phone_prefix("254712").as_deref(), Some("+254712"));
        assert_eq!(phone_prefix("712 345").as_deref(), Some("+254712345"));
        assert_eq!(phone_prefix("112").as_deref(), Some("+254112"));
        assert_eq!(phone_prefix("john"), None);
        assert_eq!(phone_prefix("07x"), None);
        assert_eq!(phone_prefix(""), None);
    }

    #[test]
    fn details_are_cleaned_and_checked() {
        let good = Details {
            name: "  Amina Wanjiru ".into(),
            phone: "0712 345 678".into(),
            email: Some(" AMINA@Example.com ".into()),
            site: " Ruaka ".into(),
            notes: "line one\nline two".into(),
        };
        let clean = good.clean().unwrap();
        assert_eq!(clean.name, "Amina Wanjiru");
        assert_eq!(clean.phone, "+254712345678");
        assert_eq!(clean.email.as_deref(), Some("amina@example.com"));
        assert_eq!(clean.site, "Ruaka");

        let blank_email = Details {
            name: "A".into(),
            phone: "0712345678".into(),
            email: Some("  ".into()),
            site: String::new(),
            notes: String::new(),
        };
        assert!(blank_email.clean().is_ok_and(|c| c.email.is_none()));

        for (name, phone) in [("", "0712345678"), ("A", "12"), ("A\u{7}", "0712345678")] {
            let details = Details {
                name: name.into(),
                phone: phone.into(),
                email: None,
                site: String::new(),
                notes: String::new(),
            };
            assert!(details.clean().is_err(), "{name:?} {phone:?}");
        }
    }
}
