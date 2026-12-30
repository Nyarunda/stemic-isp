//! The router login page, made from the ISP's branding for the owner to look at and download. It only builds text:
//! nothing is sent to a router. The ISP puts the file on its router by hand; Stemic does not write to routers yet.
//! See `docs/router-login-page-design.md`.

use axum::extract::State;
use axum::Json;
use isp_domain::Permission;
use isp_routeros::login_page::{render, Branding};
use serde::Serialize;

use crate::auth::AuthContext;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::host;
use crate::routes::{hotspot_remember, portal};
use crate::state::AppState;

#[derive(Serialize)]
pub struct LoginPage {
    pub filename: &'static str,
    pub html: String,
    pub trial_enabled: bool,
    pub remember_enabled: bool,
    /// False when the ISP has no web address yet, so the page has no "Buy a pass" link.
    pub has_pay_link: bool,
}

pub async fn get(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<LoginPage>> {
    let tenant = ctx.require_tenant(Permission::TenantManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let portal_settings = portal::load_settings(&mut tx, tenant.tenant_id).await?;
    let trial: Option<bool> =
        sqlx::query_scalar("SELECT enabled FROM isp.hotspot_trial_settings WHERE tenant_id = $1")
            .bind(tenant.tenant_id)
            .fetch_optional(&mut *tx)
            .await?;
    let remember = hotspot_remember::settings(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    let pay_url = host::public_origin(&state, tenant.tenant_id)
        .await
        .map(|origin| format!("{origin}/portal"))
        .unwrap_or_default();
    let trial_enabled = trial.unwrap_or(false);
    let html = render(&Branding {
        name: portal_settings.display_name,
        accent: portal_settings.accent_color,
        theme: portal_settings.theme,
        notice: portal_settings.notice,
        care_phone: portal_settings.care_phone,
        pay_url: pay_url.clone(),
        trial_enabled,
        remember_enabled: remember.enabled,
    })
    .map_err(|e| {
        ApiError::BadRequest(format!(
            "the hotspot portal settings cannot make a login page: {e}"
        ))
    })?;
    Ok(Json(LoginPage {
        filename: "login.html",
        html,
        trial_enabled,
        remember_enabled: remember.enabled,
        has_pay_link: !pay_url.is_empty(),
    }))
}
