//! Hotspot portal (Phase 6D-1). The public side is what a phone sees when it
//! joins an ISP's WiFi: that ISP's timed passes and a way to pay. It records an
//! order and, once paid, the pass and the sale in the books. It never contacts a
//! router: a pass is only an intent that the network side acts on later, after
//! separate approval. Real M-Pesa arrives in 6C; until then payment is a mock
//! that exists only when `PORTAL_MOCK_PAYMENTS=true`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::identifier::normalise_phone;
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry, NewLine};
use crate::state::AppState;

const THEMES: [&str; 5] = ["clean", "dark", "sunrise", "forest", "classic"];
/// Orders one phone may start in ten minutes, so the page cannot be used to
/// spam someone's phone with payment prompts.
const ORDERS_PER_PHONE: i64 = 5;

// ----- branding (staff) -----

#[derive(Serialize, Deserialize, sqlx::FromRow, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct PortalSettings {
    pub display_name: String,
    pub theme: String,
    pub accent_color: String,
    pub care_phone: String,
    pub notice: String,
    pub enabled: bool,
    /// A picture and where it leads, shown on the page. https addresses only; empty = none.
    #[serde(default)]
    pub advert_image_url: String,
    #[serde(default)]
    pub advert_link_url: String,
    #[serde(default)]
    pub advert_alt: String,
    /// Stop taking new orders while every router is reported unreachable.
    #[serde(default = "yes")]
    pub pause_when_offline: bool,
    /// How many devices one pass may be used on (1 to 5).
    #[serde(default = "one")]
    pub devices_per_pass: i16,
    /// What each device after the first adds to a pass price, in cents. Zero: buyers do not
    /// choose, and the limit above applies to every pass.
    #[serde(default)]
    pub extra_device_minor: i64,
}

fn one() -> i16 {
    1
}

fn yes() -> bool {
    true
}

/// True when the ISP has routers and every one of them has an open "unreachable" incident.
pub(crate) async fn sales_paused(conn: &mut PgConnection, tenant_id: Uuid) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.routers r WHERE r.tenant_id = $1 AND r.retired_at IS NULL) \
            AND NOT EXISTS (SELECT 1 FROM isp.routers r WHERE r.tenant_id = $1 AND r.retired_at IS NULL \
                AND NOT EXISTS (SELECT 1 FROM isp.network_incidents i WHERE i.tenant_id = r.tenant_id \
                    AND i.router_id = r.id AND i.state = 'open' AND i.kind = 'unreachable'))",
    )
    .bind(tenant_id)
    .fetch_one(conn)
    .await?)
}

/// An address safe to put in a page: https, no spaces or quote or angle characters, no user info.
fn safe_https_url(text: &str) -> bool {
    text.len() <= 300
        && text.starts_with("https://")
        && text.len() > "https://".len() + 3
        && !text[8..]
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains('@')
        && text.bytes().all(|b| {
            b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'\\' | b'`')
        })
}

impl PortalSettings {
    fn validate(&self) -> ApiResult<()> {
        let bad = |message: &str| Err(ApiError::BadRequest(message.into()));
        let name = self.display_name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return bad("name must be 1 to 60 characters");
        }
        if !THEMES.contains(&self.theme.as_str()) {
            return bad("unknown theme");
        }
        let colour = self.accent_color.as_bytes();
        if colour.len() != 7 || colour[0] != b'#' || !colour[1..].iter().all(u8::is_ascii_hexdigit)
        {
            return bad("colour must look like #0f766e");
        }
        if self.care_phone.chars().count() > 20
            || !self
                .care_phone
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-'))
        {
            return bad("customer care number may only have digits, spaces, + and -");
        }
        if !(0..=100_000_000).contains(&self.extra_device_minor) {
            return bad("the extra device price must be between 0 and 1,000,000 shillings");
        }
        if !(1..=5).contains(&self.devices_per_pass) {
            return bad("a pass can be used on 1 to 5 devices");
        }
        if self.notice.chars().count() > 280 {
            return bad("notice must be at most 280 characters");
        }
        for url in [self.advert_image_url.trim(), self.advert_link_url.trim()] {
            if !url.is_empty() && !safe_https_url(url) {
                return bad("advert addresses must be https links without spaces");
            }
        }
        if self.advert_alt.chars().count() > 80 {
            return bad("the advert description is at most 80 characters");
        }
        if self.advert_image_url.trim().is_empty() && !self.advert_link_url.trim().is_empty() {
            return bad("an advert link needs a picture");
        }
        Ok(())
    }
}

const SETTINGS_FIELDS: &str = "display_name, theme, accent_color, care_phone, notice, enabled, \
     advert_image_url, advert_link_url, advert_alt, pause_when_offline, devices_per_pass, \
     extra_device_minor";

pub(crate) async fn load_settings(
    conn: &mut PgConnection,
    tenant_id: Uuid,
) -> ApiResult<PortalSettings> {
    let row = sqlx::query_as::<_, PortalSettings>(&format!(
        "SELECT {SETTINGS_FIELDS} FROM isp.portal_settings WHERE tenant_id = $1"
    ))
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(row) = row {
        return Ok(row);
    }
    let name: Option<String> =
        sqlx::query_scalar("SELECT display_name FROM isp.tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(PortalSettings {
        display_name: name.unwrap_or_else(|| "WiFi".into()),
        theme: "clean".into(),
        accent_color: "#0f766e".into(),
        care_phone: String::new(),
        notice: String::new(),
        enabled: false,
        advert_image_url: String::new(),
        advert_link_url: String::new(),
        advert_alt: String::new(),
        pause_when_offline: true,
        devices_per_pass: 1,
        extra_device_minor: 0,
    })
}

pub async fn get_settings(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<PortalSettings>> {
    let tenant = ctx.require_tenant(Permission::TenantRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let settings = load_settings(&mut tx, tenant.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(settings))
}

pub async fn put_settings(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(request): Json<PortalSettings>,
) -> ApiResult<Json<PortalSettings>> {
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
    let saved = sqlx::query_as::<_, PortalSettings>(&format!(
        "INSERT INTO isp.portal_settings (tenant_id, {SETTINGS_FIELDS}, updated_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
         ON CONFLICT (tenant_id) DO UPDATE SET display_name = EXCLUDED.display_name, \
             theme = EXCLUDED.theme, accent_color = EXCLUDED.accent_color, \
             care_phone = EXCLUDED.care_phone, notice = EXCLUDED.notice, \
             enabled = EXCLUDED.enabled, advert_image_url = EXCLUDED.advert_image_url, \
             advert_link_url = EXCLUDED.advert_link_url, advert_alt = EXCLUDED.advert_alt, \
             pause_when_offline = EXCLUDED.pause_when_offline, \
             devices_per_pass = EXCLUDED.devices_per_pass, \
             extra_device_minor = EXCLUDED.extra_device_minor, \
             updated_by = EXCLUDED.updated_by, updated_at = now() \
         RETURNING {SETTINGS_FIELDS}"
    ))
    .bind(tenant.tenant_id)
    .bind(request.display_name.trim())
    .bind(&request.theme)
    .bind(&request.accent_color)
    .bind(request.care_phone.trim())
    .bind(request.notice.trim())
    .bind(request.enabled)
    .bind(request.advert_image_url.trim())
    .bind(request.advert_link_url.trim())
    .bind(request.advert_alt.trim())
    .bind(request.pause_when_offline)
    .bind(request.devices_per_pass)
    .bind(request.extra_device_minor)
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("portal.settings.update", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "enabled": saved.enabled, "theme": saved.theme })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(saved))
}

// ----- public side -----

fn system(tenant_id: Option<Uuid>) -> Scope {
    Scope {
        tenant_id,
        system_worker: true,
        ..Scope::default()
    }
}

/// The ISP behind a portal address, or NotFound for an unknown, inactive or
/// switched-off one. All three look the same to the caller.
pub(crate) async fn resolve(state: &AppState, meta: &ClientMeta, slug: &str) -> ApiResult<Uuid> {
    state.portal_limit.check(meta.ip.as_deref())?;
    if slug.is_empty() || slug.len() > 64 {
        return Err(ApiError::NotFound);
    }
    let mut tx = db::begin_scoped(&state.pool, &system(None)).await?;
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT isp.portal_tenant($1)")
        .bind(slug)
        .fetch_one(&mut *tx)
        .await?;
    tx.rollback().await?;
    tenant.ok_or(ApiError::NotFound)
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PassOffer {
    pub id: Uuid,
    pub name: String,
    pub duration_minutes: i32,
    /// What the customer pays, tax included.
    pub price_minor: i64,
    /// The speeds the pass gives, in kilobits a second.
    pub down_kbps: i32,
    pub up_kbps: i32,
    /// What the pass costs for 1, 2, ... devices, tax included. One entry when buyers do not choose.
    pub device_prices: Vec<i64>,
}

#[derive(Serialize)]
pub struct PortalPage {
    #[serde(flatten)]
    pub settings: PortalSettings,
    pub plans: Vec<PassOffer>,
    /// True while new orders are paused because the network is down.
    pub sales_paused: bool,
}

pub async fn public_page(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
) -> ApiResult<Json<PortalPage>> {
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    let mut settings = load_settings(&mut tx, tenant_id).await?;
    // The page has no use for the switch, and staff-only fields stay private.
    settings.enabled = true;
    let plans = sqlx::query_as::<_, PassOffer>(
        "SELECT p.id, p.name, p.duration_minutes, a.gross_minor AS price_minor, \
                p.down_kbps, p.up_kbps, \
                ARRAY(SELECT x.gross_minor FROM generate_series(1, CASE WHEN $3 > 0 THEN $4::int ELSE 1 END) n \
                       CROSS JOIN LATERAL isp.invoice_amounts(p.price_minor + $3 * (n - 1), ss.tax_mode, ss.tax_rate_bp) x \
                      ORDER BY n) AS device_prices \
           FROM isp.service_plans p \
           JOIN isp.service_settings ss ON ss.tenant_id = p.tenant_id AND ss.hotspot_enabled \
          CROSS JOIN LATERAL isp.invoice_amounts(p.price_minor, ss.tax_mode, ss.tax_rate_bp) a \
          WHERE p.tenant_id = $1 AND p.kind = 'hotspot' AND p.retired_at IS NULL \
            AND p.price_minor > 0 \
            AND ($2::boolean IS FALSE OR EXISTS (SELECT 1 FROM isp.plan_routers pr JOIN isp.routers r ON r.tenant_id = pr.tenant_id AND r.id = pr.router_id WHERE pr.tenant_id = p.tenant_id AND pr.plan_id = p.id AND r.retired_at IS NULL)) \
          ORDER BY p.duration_minutes, p.price_minor LIMIT 50",
    )
    .bind(tenant_id)
    .bind(state.config.plan_router_check == crate::routes::radius::SourceCheck::Enforce)
    .bind(settings.extra_device_minor)
    .bind(i32::from(settings.devices_per_pass))
    .fetch_all(&mut *tx)
    .await?;
    let sales_paused = settings.pause_when_offline && sales_paused(&mut tx, tenant_id).await?;
    tx.commit().await?;
    Ok(Json(PortalPage {
        settings,
        plans,
        sales_paused,
    }))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct OrderView {
    pub id: Uuid,
    pub plan_name: String,
    pub duration_minutes: i32,
    pub gross_minor: i64,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

const ORDER_FIELDS: &str = "id, plan_name, duration_minutes, gross_minor, status, expires_at";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewOrder {
    pub plan_id: Uuid,
    pub phone: String,
    pub idempotency_key: String,
    /// How many devices, when the ISP prices extra devices. Ignored otherwise.
    #[serde(default)]
    pub devices: Option<i16>,
}

/// A Kenyan mobile number in `+254` form, or None.
pub(crate) fn kenyan_mobile(input: &str) -> Option<String> {
    let phone = normalise_phone(input)?;
    let digits = phone.strip_prefix("+254")?;
    let ok = digits.len() == 9
        && digits.bytes().all(|b| b.is_ascii_digit())
        && matches!(digits.as_bytes()[0], b'1' | b'7');
    ok.then_some(phone)
}

pub async fn create_order(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path(slug): Path<String>,
    Json(request): Json<NewOrder>,
) -> ApiResult<(StatusCode, Json<OrderView>)> {
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let phone = kenyan_mobile(&request.phone)
        .ok_or_else(|| ApiError::BadRequest("enter a Kenyan mobile number".into()))?;
    let key = request.idempotency_key.trim().to_string();
    if !(8..=64).contains(&key.len()) {
        return Err(ApiError::BadRequest(
            "idempotency key must be 8 to 64 characters".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    let settings = load_settings(&mut tx, tenant_id).await?;
    // Only an ISP that prices extra devices lets the buyer choose; otherwise the ISP-wide limit applies.
    let devices: Option<i16> = if settings.extra_device_minor > 0 {
        let n = request.devices.unwrap_or(1);
        if !(1..=settings.devices_per_pass).contains(&n) {
            return Err(ApiError::BadRequest(
                "choose a number of devices this ISP allows".into(),
            ));
        }
        Some(n)
    } else {
        None
    };
    // A repeat of the same request returns the same order; the same key with
    // different details is refused.
    let existing: Option<(Uuid, Uuid, String, Option<i16>)> = sqlx::query_as(
        "SELECT id, plan_id, phone, devices FROM isp.hotspot_orders \
         WHERE tenant_id = $1 AND idempotency_key = $2",
    )
    .bind(tenant_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((id, plan_id, existing_phone, existing_devices)) = existing {
        if plan_id != request.plan_id || existing_phone != phone || existing_devices != devices {
            return Err(ApiError::Conflict(
                "that request key was used for a different order".into(),
            ));
        }
        let view = fetch_order(&mut tx, tenant_id, id).await?;
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(view)));
    }
    let pause: bool = sqlx::query_scalar(
        "SELECT coalesce((SELECT pause_when_offline FROM isp.portal_settings WHERE tenant_id = $1), true)",
    )
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    if pause && sales_paused(&mut tx, tenant_id).await? {
        return Err(ApiError::Conflict(
            "Passes cannot be bought right now because the network is down. Please try again soon."
                .into(),
        ));
    }
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.hotspot_orders \
         WHERE tenant_id = $1 AND phone = $2 AND created_at > now() - interval '10 minutes'",
    )
    .bind(tenant_id)
    .bind(&phone)
    .fetch_one(&mut *tx)
    .await?;
    if recent >= ORDERS_PER_PHONE {
        return Err(ApiError::RateLimited);
    }
    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO isp.hotspot_orders (tenant_id, id, plan_id, plan_name, duration_minutes, \
             net_minor, tax_minor, gross_minor, phone, idempotency_key, devices) \
         SELECT p.tenant_id, $3, p.id, p.name, p.duration_minutes, \
                a.net_minor, a.tax_minor, a.gross_minor, $4, $5, $9::smallint \
           FROM isp.service_plans p \
           JOIN isp.service_settings ss ON ss.tenant_id = p.tenant_id AND ss.hotspot_enabled \
          CROSS JOIN LATERAL isp.invoice_amounts(p.price_minor + $7::bigint * ($8::int - 1), ss.tax_mode, ss.tax_rate_bp) a \
          WHERE p.tenant_id = $1 AND p.id = $2 AND p.kind = 'hotspot' \
            AND p.retired_at IS NULL AND p.price_minor > 0 \
            AND ($6::boolean IS FALSE OR EXISTS (SELECT 1 FROM isp.plan_routers pr JOIN isp.routers r ON r.tenant_id = pr.tenant_id AND r.id = pr.router_id WHERE pr.tenant_id = p.tenant_id AND pr.plan_id = p.id AND r.retired_at IS NULL))",
    )
    .bind(tenant_id)
    .bind(request.plan_id)
    .bind(id)
    .bind(&phone)
    .bind(&key)
    .bind(state.config.plan_router_check == crate::routes::radius::SourceCheck::Enforce)
    .bind(settings.extra_device_minor)
    .bind(i32::from(devices.unwrap_or(1)))
    .bind(devices)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::NotFound);
    }
    let view = fetch_order(&mut tx, tenant_id, id).await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("portal.order.create", Outcome::Success)
            .tenant(tenant_id)
            .target("hotspot_order", id)
            .ip(meta.ip.as_deref())
            .details(json!({ "gross_minor": view.gross_minor })),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn fetch_order(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    order_id: Uuid,
) -> ApiResult<OrderView> {
    sqlx::query_as::<_, OrderView>(&format!(
        "SELECT {ORDER_FIELDS} FROM isp.hotspot_orders WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(tenant_id)
    .bind(order_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)
}

pub async fn get_order(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((slug, order_id)): Path<(String, Uuid)>,
) -> ApiResult<Json<OrderView>> {
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    let view = fetch_order(&mut tx, tenant_id, order_id).await?;
    tx.commit().await?;
    Ok(Json(view))
}

#[derive(sqlx::FromRow)]
struct PayRow {
    plan_id: Uuid,
    phone: String,
    duration_minutes: i32,
    net_minor: i64,
    tax_minor: i64,
    gross_minor: i64,
    status: String,
    expired: bool,
}

/// Mock payment: marks the order paid as if M-Pesa had confirmed it. It exists
/// only when `PORTAL_MOCK_PAYMENTS=true`; otherwise this address does not exist.
pub async fn mock_pay(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((slug, order_id)): Path<(String, Uuid)>,
) -> ApiResult<Json<OrderView>> {
    if !state.config.portal_mock_payments {
        return Err(ApiError::NotFound);
    }
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    // A paid order is final and no longer matches the update policy, so it is
    // read without a lock first. A pending one is then locked and re-read, so
    // two simultaneous requests cannot both pay it.
    let pay_sql = "SELECT plan_id, phone, duration_minutes, net_minor, tax_minor, gross_minor, \
                          status, now() > expires_at AS expired \
                     FROM isp.hotspot_orders WHERE tenant_id = $1 AND id = $2";
    let seen = sqlx::query_as::<_, PayRow>(pay_sql)
        .bind(tenant_id)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
    let locked = if seen.status == "pending" {
        sqlx::query_as::<_, PayRow>(&format!("{pay_sql} FOR UPDATE"))
            .bind(tenant_id)
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    let Some(row) = locked else {
        // Already paid, now or by a request that just finished.
        let view = fetch_order(&mut tx, tenant_id, order_id).await?;
        tx.commit().await?;
        return Ok(Json(view));
    };
    if row.expired {
        return Err(ApiError::Conflict(
            "this order has expired; start again".into(),
        ));
    }
    let accounts: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT code, id FROM isp.accounts WHERE tenant_id = $1 AND code IN ('1020', '2200', '4100')",
    )
    .bind(tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    let account = |code: &str| {
        accounts
            .iter()
            .find(|(c, _)| c == code)
            .map(|(_, id)| *id)
            .ok_or_else(|| ApiError::Internal("billing account missing".into()))
    };
    let mut lines = vec![NewLine {
        account_id: account("1020")?,
        debit_minor: row.gross_minor,
        credit_minor: 0,
    }];
    if row.net_minor > 0 {
        lines.push(NewLine {
            account_id: account("4100")?,
            debit_minor: 0,
            credit_minor: row.net_minor,
        });
    }
    if row.tax_minor > 0 {
        lines.push(NewLine {
            account_id: account("2200")?,
            debit_minor: 0,
            credit_minor: row.tax_minor,
        });
    }
    journal::post(
        &mut tx,
        tenant_id,
        None,
        &NewEntry {
            idempotency_key: format!("hotspot:{order_id}"),
            currency: "KES".into(),
            memo: "Hotspot pass sold".into(),
            lines,
        },
        None,
    )
    .await?;
    let reference = format!("MOCK-{}", &order_id.simple().to_string()[..12]);
    sqlx::query(
        "UPDATE isp.hotspot_orders SET status = 'paid', payment_ref = $3, paid_at = now() \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(order_id)
    .bind(&reference)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.hotspot_passes (tenant_id, order_id, phone, duration_minutes) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant_id)
    .bind(order_id)
    .bind(&row.phone)
    .bind(row.duration_minutes)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("portal.order.paid", Outcome::Success)
            .tenant(tenant_id)
            .target("hotspot_order", order_id)
            .ip(meta.ip.as_deref())
            .details(
                json!({ "plan_id": row.plan_id, "gross_minor": row.gross_minor, "mock": true }),
            ),
    )
    .await?;
    crate::sms_notices::notify_pass(
        &mut tx,
        &state,
        tenant_id,
        order_id,
        &row.phone,
        row.duration_minutes,
    )
    .await;
    let view = fetch_order(&mut tx, tenant_id, order_id).await?;
    tx.commit().await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StkPay {
    pub idempotency_key: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct StkView {
    pub id: Uuid,
    pub order_id: Uuid,
    pub state: String,
    pub amount_minor: i64,
    pub phone_hint: String,
}

const STK_FIELDS: &str = "id, order_id, state, amount_minor, phone_hint";
const STK_PER_ORDER: i64 = 3;
const STK_PER_PHONE: i64 = 5;

/// The order UUID is the capability. No caller-supplied amount or phone.
pub async fn pay(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((slug, order_id)): Path<(String, Uuid)>,
    Json(request): Json<StkPay>,
) -> ApiResult<Json<StkView>> {
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let key = request.idempotency_key.trim();
    if !(8..=64).contains(&key.len()) {
        return Err(ApiError::BadRequest("invalid request key".into()));
    }
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    // Serialize admission across all orders of this ISP, including a shared phone.
    // No locks are held across outbound HTTP. Hash collisions only serialize.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('stk:' || $1::text, 0))")
        .bind(tenant_id.to_string())
        .execute(&mut *tx)
        .await?;
    let row: (String, i64, String, bool) = sqlx::query_as(
        "SELECT phone, gross_minor, status, expires_at <= now() FROM isp.hotspot_orders
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if row.2 != "pending" || row.3 {
        return Err(ApiError::Conflict("order is not payable".into()));
    }
    // A number the ISP has blocked is not sent prompts; the customer can still pay by paybill.
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.stk_blocked_phones WHERE tenant_id = $1 AND phone = $2)",
    )
    .bind(tenant_id)
    .bind(&row.0)
    .fetch_one(&mut *tx)
    .await?;
    if blocked {
        return Err(ApiError::Conflict(
            "a payment prompt cannot be sent to this number; pay by paybill instead".into(),
        ));
    }
    // A paybill is used when set, otherwise the till (Buy Goods).
    let (shortcode, buy_goods): (String, bool) = sqlx::query_as(
        "SELECT COALESCE(paybill_shortcode, till_number), paybill_shortcode IS NULL
           FROM isp.mpesa_settings WHERE tenant_id = $1
         AND enabled AND environment = 'sandbox'
         AND (paybill_shortcode IS NOT NULL OR till_number IS NOT NULL)",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::Conflict("sandbox payment is not configured".into()))?;
    if let Some(existing) = sqlx::query_as::<_, StkView>(&format!(
        "SELECT {STK_FIELDS} FROM isp.mpesa_stk_requests WHERE tenant_id=$1 AND idempotency_key=$2"
    ))
    .bind(tenant_id)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?
    {
        if existing.order_id != order_id {
            return Err(ApiError::Conflict("request key already used".into()));
        }
        tx.commit().await?;
        return Ok(Json(existing));
    }
    let simulated: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.mpesa_simulated_fulfilments WHERE tenant_id=$1 AND order_id=$2)")
        .bind(tenant_id).bind(order_id).fetch_one(&mut *tx).await?;
    if simulated {
        return Err(ApiError::Conflict("test payment already confirmed".into()));
    }
    // Never resend an ambiguous created request. Expiry is not proof of failure.
    let (order_count, phone_count): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE s.order_id=$2), count(*)
         FROM isp.mpesa_stk_requests s JOIN isp.hotspot_orders o
         ON (o.tenant_id,o.id)=(s.tenant_id,s.order_id)
         WHERE s.tenant_id=$1 AND o.phone=$3 AND s.created_at > now()-interval '1 hour'",
    )
    .bind(tenant_id)
    .bind(order_id)
    .bind(&row.0)
    .fetch_one(&mut *tx)
    .await?;
    if order_count >= STK_PER_ORDER || phone_count >= STK_PER_PHONE {
        return Err(ApiError::RateLimited);
    }
    if row.1 <= 0 || row.1 % 100 != 0 {
        return Err(ApiError::BadRequest(
            "payment must be a whole shilling amount".into(),
        ));
    }
    let hint = row
        .0
        .get(row.0.len().saturating_sub(4)..)
        .filter(|hint| hint.len() == 4 && hint.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| ApiError::Internal("invalid stored phone".into()))?;
    let inserted = sqlx::query_as::<_, StkView>(&format!(
        "INSERT INTO isp.mpesa_stk_requests (tenant_id,order_id,amount_minor,phone_hint,shortcode,idempotency_key)
         VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING RETURNING {STK_FIELDS}"))
        .bind(tenant_id).bind(order_id).bind(row.1).bind(hint).bind(&shortcode).bind(key)
        .fetch_optional(&mut *tx).await?
        .ok_or_else(|| ApiError::Conflict("payment already requested".into()))?;
    audit::record(
        &mut tx,
        &AuditEvent::new("mpesa.stk.created", Outcome::Success)
            .tenant(tenant_id)
            .target("hotspot_order", order_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    tx.commit().await?;
    let result = state
        .daraja
        .send_stk_push(&crate::mpesa_status::StkRequest {
            tenant_id,
            environment: "sandbox".into(),
            request_id: inserted.id,
            shortcode,
            buy_goods,
            phone: row.0.trim_start_matches('+').to_owned(),
            amount_minor: row.1,
        })
        .await;
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    // Transport errors are ambiguous; retain the open request and never retry it.
    if let Ok(accepted) = result {
        sqlx::query(
            "UPDATE isp.mpesa_stk_requests SET state='sent',checkout_request_id=$3,updated_at=now()
                     WHERE tenant_id=$1 AND id=$2 AND state='created'",
        )
        .bind(tenant_id)
        .bind(inserted.id)
        .bind(accepted.checkout_request_id)
        .execute(&mut *tx)
        .await?;
    }
    let view = sqlx::query_as::<_, StkView>(&format!(
        "SELECT {STK_FIELDS} FROM isp.mpesa_stk_requests WHERE tenant_id=$1 AND id=$2"
    ))
    .bind(tenant_id)
    .bind(inserted.id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(view))
}

pub async fn stk_status(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((slug, order_id)): Path<(String, Uuid)>,
) -> ApiResult<Json<Option<StkView>>> {
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    fetch_order(&mut tx, tenant_id, order_id).await?;
    let view = sqlx::query_as::<_, StkView>(
        "SELECT s.id,s.order_id,CASE WHEN f.id IS NOT NULL THEN 'simulated_paid' ELSE s.state END AS state,
                s.amount_minor,s.phone_hint FROM isp.mpesa_stk_requests s
         LEFT JOIN isp.mpesa_simulated_fulfilments f ON (f.tenant_id,f.request_id)=(s.tenant_id,s.id)
         WHERE s.tenant_id=$1 AND s.order_id=$2
         ORDER BY (f.id IS NOT NULL) DESC,s.created_at DESC,s.id DESC LIMIT 1"
    )
    .bind(tenant_id)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(view))
}

pub async fn list_stk(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<StkView>>> {
    let tenant = ctx.require_tenant(Permission::BillingRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, StkView>(
        "SELECT s.id,s.order_id,CASE WHEN f.id IS NOT NULL THEN 'simulated_paid' ELSE s.state END AS state,
                s.amount_minor,s.phone_hint FROM isp.mpesa_stk_requests s
         LEFT JOIN isp.mpesa_simulated_fulfilments f ON (f.tenant_id,f.request_id)=(s.tenant_id,s.id)
         WHERE s.tenant_id=$1 ORDER BY s.created_at DESC,s.id DESC LIMIT 100"
    )
    .bind(tenant.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

/// Bounded expiry sweep; never sends or retries payment requests.
pub async fn expire_stk(pool: &sqlx::PgPool) -> ApiResult<()> {
    let mut tx = db::begin_scoped(pool, &system(None)).await?;
    sqlx::query(
        "WITH due AS (
            SELECT tenant_id,id FROM isp.mpesa_stk_requests
            WHERE state IN ('created','sent') AND expires_at <= now()
            ORDER BY expires_at,tenant_id,id LIMIT 200 FOR UPDATE SKIP LOCKED
         )
         UPDATE isp.mpesa_stk_requests s SET state='expired',updated_at=now()
         FROM due WHERE (s.tenant_id,s.id)=(due.tenant_id,due.id)",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Most times one pass may be given a fresh code (a lost one) before it is first used.
const MAX_CODE_ISSUES: i16 = 5;

/// The code that logs a paid portal order onto the hotspot. Shown only here, and
/// only in this answer: asking again gives a new code and the old one stops
/// working, until the pass is first used, after which it cannot change.
pub async fn access_code(
    State(state): State<AppState>,
    meta: ClientMeta,
    Path((slug, order_id)): Path<(String, Uuid)>,
) -> ApiResult<Json<serde_json::Value>> {
    use crate::routes::vouchers::{hash_code, key_for_issue, pretty, random_code};
    let tenant_id = resolve(&state, &meta, &slug).await?;
    let mut tx = db::begin_scoped(&state.pool, &system(Some(tenant_id))).await?;
    let pass: Option<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM isp.hotspot_passes p \
           JOIN isp.hotspot_orders o ON o.tenant_id = p.tenant_id AND o.id = p.order_id \
          WHERE p.tenant_id = $1 AND o.id = $2 AND o.status = 'paid'",
    )
    .bind(tenant_id)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(pass_id) = pass else {
        // Unknown, unpaid and someone else's order all look alike.
        return Err(ApiError::NotFound);
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 7313))")
        .bind(pass_id.to_string())
        .execute(&mut *tx)
        .await?;
    let in_use: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM isp.hotspot_access_grants WHERE tenant_id = $1 AND pass_id = $2)",
    )
    .bind(tenant_id)
    .bind(pass_id)
    .fetch_one(&mut *tx)
    .await?;
    if in_use {
        return Err(ApiError::Conflict("this pass is already in use".into()));
    }
    let issued: Option<i16> = sqlx::query_scalar(
        "SELECT issue_count FROM isp.hotspot_access_codes WHERE tenant_id = $1 AND pass_id = $2",
    )
    .bind(tenant_id)
    .bind(pass_id)
    .fetch_optional(&mut *tx)
    .await?;
    if issued.is_some_and(|n| n >= MAX_CODE_ISSUES) {
        return Err(ApiError::Conflict(
            "too many new codes; ask the ISP for help".into(),
        ));
    }
    let key = key_for_issue(&mut tx, &state, tenant_id).await?;
    let code = random_code();
    let hash = hash_code(&key, tenant_id, &code)?;
    if issued.is_some() {
        sqlx::query(
            "UPDATE isp.hotspot_access_codes SET code_hash = $3, issue_count = issue_count + 1, \
                    issued_at = now() WHERE tenant_id = $1 AND pass_id = $2",
        )
        .bind(tenant_id)
        .bind(pass_id)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO isp.hotspot_access_codes (tenant_id, pass_id, code_hash) VALUES ($1, $2, $3)",
        )
        .bind(tenant_id)
        .bind(pass_id)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(serde_json::json!({ "code": pretty(&code) })))
}

#[cfg(test)]
mod tests {
    use super::kenyan_mobile;

    #[test]
    fn only_kenyan_mobiles_are_accepted() {
        assert_eq!(
            kenyan_mobile("0712 345 678").as_deref(),
            Some("+254712345678")
        );
        assert_eq!(
            kenyan_mobile("+254112345678").as_deref(),
            Some("+254112345678")
        );
        assert_eq!(
            kenyan_mobile("254712345678").as_deref(),
            Some("+254712345678")
        );
        for bad in [
            "",
            "0212345678",
            "+255712345678",
            "07123",
            "abc",
            "+2547123456789",
        ] {
            assert_eq!(kenyan_mobile(bad), None, "{bad}");
        }
    }
}
