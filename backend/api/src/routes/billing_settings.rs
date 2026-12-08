//! Per-ISP billing settings (Phase 6B). Changes apply to invoices issued from
//! now on; issued invoices keep the plan and tax snapshot they were issued with.
//! Admins manage the ordinary settings. Tax, the finance approval limit and the
//! time zone change what the ISP owes or how its renewal days fall, so only the
//! ISP owner may change them.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Serialize, Deserialize, sqlx::FromRow, PartialEq, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct BillingSettings {
    pub invoice_lead_days: i16,
    pub max_prepaid_periods: i16,
    pub finance_adjust_limit_minor: i64,
    /// `None` means customers are never suspended automatically.
    pub auto_suspend_days: Option<i16>,
    pub time_zone: String,
    pub tax_mode: String,
    pub tax_rate_bp: i32,
    pub tax_name: String,
    pub tax_registration: String,
}

impl BillingSettings {
    /// What an ISP that has not configured anything gets. Tax is off here only
    /// until the owner sets it; see the migration note on this default.
    fn defaults() -> Self {
        Self {
            invoice_lead_days: 5,
            max_prepaid_periods: 12,
            finance_adjust_limit_minor: 0,
            auto_suspend_days: None,
            time_zone: "Africa/Nairobi".into(),
            tax_mode: "none".into(),
            tax_rate_bp: 0,
            tax_name: "VAT".into(),
            tax_registration: String::new(),
        }
    }

    fn validate(&self) -> ApiResult<()> {
        let bad = |message: &str| Err(ApiError::BadRequest(message.into()));
        if !(0..=30).contains(&self.invoice_lead_days) {
            return bad("invoice lead days must be between 0 and 30");
        }
        if !(1..=24).contains(&self.max_prepaid_periods) {
            return bad("prepaid periods must be between 1 and 24");
        }
        if !(0..=1_000_000_000_000).contains(&self.finance_adjust_limit_minor) {
            return bad("finance limit is out of range");
        }
        if let Some(days) = self.auto_suspend_days {
            if !(1..=365).contains(&days) {
                return bad("auto-suspend days must be between 1 and 365");
            }
        }
        if !matches!(self.tax_mode.as_str(), "none" | "inclusive" | "exclusive") {
            return bad("tax mode must be none, inclusive or exclusive");
        }
        if !(0..=5000).contains(&self.tax_rate_bp) {
            return bad("tax rate must be between 0 and 50 percent");
        }
        if (self.tax_mode == "none") != (self.tax_rate_bp == 0) {
            return bad("a tax rate is needed when tax is on, and none when it is off");
        }
        let name = self.tax_name.trim();
        if name.is_empty() || name.chars().count() > 30 {
            return bad("tax name must be 1 to 30 characters");
        }
        if self.tax_registration.chars().count() > 50 {
            return bad("tax registration must be at most 50 characters");
        }
        if self.time_zone.is_empty() || self.time_zone.len() > 64 {
            return bad("time zone is invalid");
        }
        Ok(())
    }

    /// The fields only the owner may change.
    fn owner_fields_differ(&self, other: &Self) -> bool {
        self.finance_adjust_limit_minor != other.finance_adjust_limit_minor
            || self.time_zone != other.time_zone
            || self.tax_mode != other.tax_mode
            || self.tax_rate_bp != other.tax_rate_bp
            || self.tax_name != other.tax_name
            || self.tax_registration != other.tax_registration
    }
}

const COLUMNS: &str = "invoice_lead_days, max_prepaid_periods, finance_adjust_limit_minor, \
     auto_suspend_days, time_zone, tax_mode, tax_rate_bp, tax_name, tax_registration";

async fn load(conn: &mut PgConnection, tenant_id: Uuid) -> ApiResult<BillingSettings> {
    let row = sqlx::query_as::<_, BillingSettings>(&format!(
        "SELECT {COLUMNS} FROM isp.service_settings WHERE tenant_id = $1"
    ))
    .bind(tenant_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.unwrap_or_else(BillingSettings::defaults))
}

pub async fn get_settings(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<BillingSettings>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let settings = load(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(settings))
}

/// Replaces all billing settings at once, so the stored state is exactly what
/// the caller sent. Read first, change what you need, send it all back.
pub async fn put_settings(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<BillingSettings>,
) -> ApiResult<Json<BillingSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    request.validate()?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::TenantManage,
        true,
    )
    .await?;
    let current = load(&mut tx, tenant.tenant_id).await?;
    if request.owner_fields_differ(&current) && tenant.role_key != "owner" {
        return Err(ApiError::Forbidden);
    }
    // Renewal days are computed in the ISP's time zone. Changing it once
    // invoices exist would move existing customers' billing days.
    if request.time_zone != current.time_zone {
        let issued: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM isp.invoices WHERE tenant_id = $1)")
                .bind(tenant.tenant_id)
                .fetch_one(&mut *tx)
                .await?;
        if issued {
            return Err(ApiError::Conflict(
                "the time zone cannot change after invoices have been issued".into(),
            ));
        }
    }
    let saved = sqlx::query_as::<_, BillingSettings>(&format!(
        "INSERT INTO isp.service_settings (tenant_id, pppoe_enabled, hotspot_enabled, updated_by, \
             {COLUMNS}) \
         VALUES ($1, false, false, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
         ON CONFLICT (tenant_id) DO UPDATE SET updated_by = EXCLUDED.updated_by, updated_at = now(), \
             invoice_lead_days = EXCLUDED.invoice_lead_days, \
             max_prepaid_periods = EXCLUDED.max_prepaid_periods, \
             finance_adjust_limit_minor = EXCLUDED.finance_adjust_limit_minor, \
             auto_suspend_days = EXCLUDED.auto_suspend_days, time_zone = EXCLUDED.time_zone, \
             tax_mode = EXCLUDED.tax_mode, tax_rate_bp = EXCLUDED.tax_rate_bp, \
             tax_name = EXCLUDED.tax_name, tax_registration = EXCLUDED.tax_registration \
         RETURNING {COLUMNS}"
    ))
    .bind(tenant.tenant_id)
    .bind(ctx.user_id)
    .bind(request.invoice_lead_days)
    .bind(request.max_prepaid_periods)
    .bind(request.finance_adjust_limit_minor)
    .bind(request.auto_suspend_days)
    .bind(&request.time_zone)
    .bind(&request.tax_mode)
    .bind(request.tax_rate_bp)
    .bind(request.tax_name.trim())
    .bind(&request.tax_registration)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if matches!(db.code().as_deref(), Some("22023" | "23514")) => {
            ApiError::BadRequest("a billing setting is not valid".into())
        }
        _ => ApiError::from(error),
    })?;
    audit::record(
        &mut tx,
        &AuditEvent::new("billing.settings.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "before": current, "after": saved })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(saved))
}
