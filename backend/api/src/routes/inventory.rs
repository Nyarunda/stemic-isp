//! Inventory, part 1: categories, suppliers and the items an ISP keeps in stock. Anyone with
//! `inventory.read` can look; `inventory.manage` adds and changes. Nothing is ever deleted: an item,
//! supplier or category that is no longer used is switched off, so stock history keeps its names.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use isp_domain::Permission;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{self, AuthContext, ClientMeta};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const LIMIT: i64 = 500;

fn text(value: &str, label: &str, min: usize, max: usize) -> ApiResult<String> {
    let value = value.trim();
    let n = value.chars().count();
    if n < min || n > max {
        return Err(ApiError::BadRequest(if min == 0 {
            format!("{label} is at most {max} characters")
        } else {
            format!("{label} must be {min} to {max} characters")
        }));
    }
    Ok(value.to_string())
}

fn duplicate(error: sqlx::Error, what: &str) -> ApiError {
    if let sqlx::Error::Database(e) = &error {
        if e.code().as_deref() == Some("23505") {
            return ApiError::Conflict(format!("{what} with that name or code already exists"));
        }
    }
    ApiError::from(error)
}

// ---------- categories ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct CategoryView {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub items: i64,
}

const CATEGORY_SELECT: &str = "SELECT c.id, c.name, c.active, \
    (SELECT count(*) FROM isp.inventory_items i WHERE i.tenant_id = c.tenant_id AND i.category_id = c.id) AS items \
    FROM isp.inventory_categories c";

pub async fn list_categories(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<CategoryView>>> {
    let tenant = ctx.require_tenant(Permission::InventoryRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, CategoryView>(&format!(
        "{CATEGORY_SELECT} WHERE c.tenant_id = $1 ORDER BY c.active DESC, lower(c.name) LIMIT $2"
    ))
    .bind(tenant.tenant_id)
    .bind(LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CategoryBody {
    pub name: String,
    #[serde(default = "yes")]
    pub active: bool,
}
fn yes() -> bool {
    true
}

pub async fn save_category(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    id: Option<Path<Uuid>>,
    Json(body): Json<CategoryBody>,
) -> ApiResult<(StatusCode, Json<CategoryView>)> {
    let tenant = ctx.require_tenant(Permission::InventoryManage)?;
    let name = text(&body.name, "the name", 1, 80)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::InventoryManage,
        true,
    )
    .await?;
    let (id, created) = match id {
        Some(Path(id)) => {
            let n = sqlx::query(
                "UPDATE isp.inventory_categories SET name = $3, active = $4 WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant.tenant_id)
            .bind(id)
            .bind(&name)
            .bind(body.active)
            .execute(&mut *tx)
            .await
            .map_err(|e| duplicate(e, "a category"))?;
            if n.rows_affected() == 0 {
                return Err(ApiError::NotFound);
            }
            (id, false)
        }
        None => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO isp.inventory_categories (tenant_id, id, name, active) VALUES ($1, $2, $3, $4)",
            )
            .bind(tenant.tenant_id)
            .bind(id)
            .bind(&name)
            .bind(body.active)
            .execute(&mut *tx)
            .await
            .map_err(|e| duplicate(e, "a category"))?;
            (id, true)
        }
    };
    audit::record(
        &mut tx,
        &AuditEvent::new(
            if created {
                "inventory.category.create"
            } else {
                "inventory.category.update"
            },
            Outcome::Success,
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("inventory_category", id)
        .ip(meta.ip.as_deref())
        .details(json!({ "active": body.active })),
    )
    .await?;
    let row = sqlx::query_as::<_, CategoryView>(&format!(
        "{CATEGORY_SELECT} WHERE c.tenant_id = $1 AND c.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(row),
    ))
}

// ---------- suppliers ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct SupplierView {
    pub id: Uuid,
    pub name: String,
    pub phone: String,
    pub email: String,
    pub notes: String,
    pub active: bool,
    pub items: i64,
}

const SUPPLIER_SELECT: &str = "SELECT s.id, s.name, s.phone, s.email, s.notes, s.active, \
    (SELECT count(*) FROM isp.inventory_items i WHERE i.tenant_id = s.tenant_id AND i.supplier_id = s.id) AS items \
    FROM isp.inventory_suppliers s";

pub async fn list_suppliers(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<SupplierView>>> {
    let tenant = ctx.require_tenant(Permission::InventoryRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, SupplierView>(&format!(
        "{SUPPLIER_SELECT} WHERE s.tenant_id = $1 ORDER BY s.active DESC, lower(s.name) LIMIT $2"
    ))
    .bind(tenant.tenant_id)
    .bind(LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupplierBody {
    pub name: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "yes")]
    pub active: bool,
}

pub async fn save_supplier(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    id: Option<Path<Uuid>>,
    Json(body): Json<SupplierBody>,
) -> ApiResult<(StatusCode, Json<SupplierView>)> {
    let tenant = ctx.require_tenant(Permission::InventoryManage)?;
    let name = text(&body.name, "the name", 1, 120)?;
    let phone = text(&body.phone, "the phone", 0, 30)?;
    let email = text(&body.email, "the email", 0, 120)?;
    let notes = text(&body.notes, "the note", 0, 200)?;
    if !email.is_empty() && (!email.contains('@') || email.contains(char::is_whitespace)) {
        return Err(ApiError::BadRequest("enter a valid email address".into()));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::InventoryManage,
        true,
    )
    .await?;
    let (id, created) = match id {
        Some(Path(id)) => {
            let n = sqlx::query(
                "UPDATE isp.inventory_suppliers SET name = $3, phone = $4, email = $5, notes = $6, active = $7 \
                  WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant.tenant_id)
            .bind(id)
            .bind(&name)
            .bind(&phone)
            .bind(&email)
            .bind(&notes)
            .bind(body.active)
            .execute(&mut *tx)
            .await
            .map_err(|e| duplicate(e, "a supplier"))?;
            if n.rows_affected() == 0 {
                return Err(ApiError::NotFound);
            }
            (id, false)
        }
        None => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO isp.inventory_suppliers (tenant_id, id, name, phone, email, notes, active) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(tenant.tenant_id)
            .bind(id)
            .bind(&name)
            .bind(&phone)
            .bind(&email)
            .bind(&notes)
            .bind(body.active)
            .execute(&mut *tx)
            .await
            .map_err(|e| duplicate(e, "a supplier"))?;
            (id, true)
        }
    };
    audit::record(
        &mut tx,
        &AuditEvent::new(
            if created {
                "inventory.supplier.create"
            } else {
                "inventory.supplier.update"
            },
            Outcome::Success,
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("inventory_supplier", id)
        .ip(meta.ip.as_deref())
        .details(json!({ "active": body.active })),
    )
    .await?;
    let row = sqlx::query_as::<_, SupplierView>(&format!(
        "{SUPPLIER_SELECT} WHERE s.tenant_id = $1 AND s.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(row),
    ))
}

// ---------- items ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct ItemView {
    pub id: Uuid,
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub category_id: Option<Uuid>,
    pub category: Option<String>,
    pub supplier_id: Option<Uuid>,
    pub supplier: Option<String>,
    pub reorder_level: i32,
    pub notes: String,
    pub active: bool,
}

const ITEM_SELECT: &str = "SELECT i.id, i.name, i.sku, i.unit, i.category_id, c.name AS category, \
    i.supplier_id, s.name AS supplier, i.reorder_level, i.notes, i.active \
    FROM isp.inventory_items i \
    LEFT JOIN isp.inventory_categories c ON c.tenant_id = i.tenant_id AND c.id = i.category_id \
    LEFT JOIN isp.inventory_suppliers s ON s.tenant_id = i.tenant_id AND s.id = i.supplier_id";

pub async fn list_items(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<ItemView>>> {
    let tenant = ctx.require_tenant(Permission::InventoryRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, ItemView>(&format!(
        "{ITEM_SELECT} WHERE i.tenant_id = $1 ORDER BY i.active DESC, lower(i.name) LIMIT $2"
    ))
    .bind(tenant.tenant_id)
    .bind(LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemBody {
    pub name: String,
    #[serde(default)]
    pub sku: String,
    #[serde(default = "pcs")]
    pub unit: String,
    pub category_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    #[serde(default)]
    pub reorder_level: i32,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "yes")]
    pub active: bool,
}
fn pcs() -> String {
    "pcs".into()
}

pub async fn save_item(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    id: Option<Path<Uuid>>,
    Json(body): Json<ItemBody>,
) -> ApiResult<(StatusCode, Json<ItemView>)> {
    let tenant = ctx.require_tenant(Permission::InventoryManage)?;
    let name = text(&body.name, "the name", 1, 120)?;
    let sku = text(&body.sku, "the code", 0, 40)?;
    let unit = text(&body.unit, "the unit", 1, 12)?;
    let notes = text(&body.notes, "the note", 0, 200)?;
    if !(0..=1_000_000).contains(&body.reorder_level) {
        return Err(ApiError::BadRequest(
            "the reorder level must be 0 to 1,000,000".into(),
        ));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::InventoryManage,
        true,
    )
    .await?;
    // The category and supplier must belong to this ISP (the foreign keys also enforce it).
    if let Some(category) = body.category_id {
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM isp.inventory_categories WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant.tenant_id)
        .bind(category)
        .fetch_optional(&mut *tx)
        .await?;
        found.ok_or_else(|| ApiError::BadRequest("pick a category from the list".into()))?;
    }
    if let Some(supplier) = body.supplier_id {
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM isp.inventory_suppliers WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant.tenant_id)
        .bind(supplier)
        .fetch_optional(&mut *tx)
        .await?;
        found.ok_or_else(|| ApiError::BadRequest("pick a supplier from the list".into()))?;
    }
    let (id, created) = match id {
        Some(Path(id)) => {
            let n = sqlx::query(
                "UPDATE isp.inventory_items SET name = $3, sku = $4, unit = $5, category_id = $6, \
                        supplier_id = $7, reorder_level = $8, notes = $9, active = $10 \
                  WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant.tenant_id)
            .bind(id)
            .bind(&name)
            .bind(&sku)
            .bind(&unit)
            .bind(body.category_id)
            .bind(body.supplier_id)
            .bind(body.reorder_level)
            .bind(&notes)
            .bind(body.active)
            .execute(&mut *tx)
            .await
            .map_err(|e| duplicate(e, "an item"))?;
            if n.rows_affected() == 0 {
                return Err(ApiError::NotFound);
            }
            (id, false)
        }
        None => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO isp.inventory_items \
                    (tenant_id, id, name, sku, unit, category_id, supplier_id, reorder_level, notes, active) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(tenant.tenant_id)
            .bind(id)
            .bind(&name)
            .bind(&sku)
            .bind(&unit)
            .bind(body.category_id)
            .bind(body.supplier_id)
            .bind(body.reorder_level)
            .bind(&notes)
            .bind(body.active)
            .execute(&mut *tx)
            .await
            .map_err(|e| duplicate(e, "an item"))?;
            (id, true)
        }
    };
    audit::record(
        &mut tx,
        &AuditEvent::new(
            if created {
                "inventory.item.create"
            } else {
                "inventory.item.update"
            },
            Outcome::Success,
        )
        .tenant(tenant.tenant_id)
        .actor(ctx.user_id)
        .target("inventory_item", id)
        .ip(meta.ip.as_deref())
        .details(json!({ "active": body.active })),
    )
    .await?;
    let row = sqlx::query_as::<_, ItemView>(&format!(
        "{ITEM_SELECT} WHERE i.tenant_id = $1 AND i.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(row),
    ))
}

// ---------- stock and movements ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct StockView {
    pub item_id: Uuid,
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub category: Option<String>,
    pub reorder_level: i32,
    pub active: bool,
    pub quantity: i64,
    /// At or below the reorder level (and the item is in use).
    pub low: bool,
}

/// Every item with what is on hand now: the sum of its movements.
pub async fn stock(
    State(state): State<AppState>,
    ctx: AuthContext,
) -> ApiResult<Json<Vec<StockView>>> {
    let tenant = ctx.require_tenant(Permission::InventoryRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, StockView>(
        "SELECT i.id AS item_id, i.name, i.sku, i.unit, c.name AS category, i.reorder_level, i.active, \
                coalesce(m.qty, 0)::bigint AS quantity, \
                (i.active AND coalesce(m.qty, 0) <= i.reorder_level) AS low \
           FROM isp.inventory_items i \
           LEFT JOIN isp.inventory_categories c ON c.tenant_id = i.tenant_id AND c.id = i.category_id \
           LEFT JOIN (SELECT item_id, sum(delta) AS qty FROM isp.inventory_movements \
                       WHERE tenant_id = $1 GROUP BY item_id) m ON m.item_id = i.id \
          WHERE i.tenant_id = $1 \
          ORDER BY i.active DESC, (i.active AND coalesce(m.qty, 0) <= i.reorder_level) DESC, lower(i.name) \
          LIMIT $2",
    )
    .bind(tenant.tenant_id)
    .bind(LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct MovementView {
    pub id: Uuid,
    pub item_id: Uuid,
    pub item: String,
    pub unit: String,
    pub kind: String,
    pub delta: i32,
    pub unit_cost_minor: Option<i64>,
    pub supplier: Option<String>,
    pub reference: String,
    pub note: String,
    pub by: Option<String>,
    pub created_at: time::OffsetDateTime,
}

const MOVEMENT_SELECT: &str = "SELECT m.id, m.item_id, i.name AS item, i.unit, m.kind, m.delta, \
    m.unit_cost_minor, s.name AS supplier, m.reference, m.note, \
    coalesce(u.display_name, u.username, u.email) AS by, m.created_at \
    FROM isp.inventory_movements m \
    JOIN isp.inventory_items i ON i.tenant_id = m.tenant_id AND i.id = m.item_id \
    LEFT JOIN isp.inventory_suppliers s ON s.tenant_id = m.tenant_id AND s.id = m.supplier_id \
    LEFT JOIN isp.users u ON u.id = m.created_by";

#[derive(Deserialize)]
pub struct MovementQuery {
    pub item_id: Option<Uuid>,
}

/// The newest 200 movements, for every item or one.
pub async fn movements(
    State(state): State<AppState>,
    ctx: AuthContext,
    axum::extract::Query(query): axum::extract::Query<MovementQuery>,
) -> ApiResult<Json<Vec<MovementView>>> {
    let tenant = ctx.require_tenant(Permission::InventoryRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let rows = sqlx::query_as::<_, MovementView>(&format!(
        "{MOVEMENT_SELECT} WHERE m.tenant_id = $1 AND ($2::uuid IS NULL OR m.item_id = $2) \
          ORDER BY m.created_at DESC, m.id LIMIT 200"
    ))
    .bind(tenant.tenant_id)
    .bind(query.item_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewMovement {
    pub item_id: Uuid,
    /// purchase, return (in); issue, damaged (out); count_up, count_down (corrections).
    pub kind: String,
    /// Always positive; the kind decides the direction.
    pub quantity: i32,
    /// Purchases only, in cents (KES minor units) per unit.
    pub unit_cost_minor: Option<i64>,
    /// Purchases only.
    pub supplier_id: Option<Uuid>,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub note: String,
}

pub async fn record_movement(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Json(body): Json<NewMovement>,
) -> ApiResult<(StatusCode, Json<MovementView>)> {
    let tenant = ctx.require_tenant(Permission::InventoryManage)?;
    let outgoing = match body.kind.as_str() {
        "purchase" | "return" | "count_up" => false,
        "issue" | "damaged" | "count_down" => true,
        _ => {
            return Err(ApiError::BadRequest(
                "pick what happened to the stock".into(),
            ))
        }
    };
    if !(1..=1_000_000).contains(&body.quantity) {
        return Err(ApiError::BadRequest(
            "the quantity must be 1 to 1,000,000".into(),
        ));
    }
    let purchase = body.kind == "purchase";
    if !purchase && (body.unit_cost_minor.is_some() || body.supplier_id.is_some()) {
        return Err(ApiError::BadRequest(
            "only a purchase carries a cost or a supplier".into(),
        ));
    }
    if let Some(cost) = body.unit_cost_minor {
        if !(0..=1_000_000_000).contains(&cost) {
            return Err(ApiError::BadRequest("the cost is out of range".into()));
        }
    }
    let reference = text(&body.reference, "the reference", 0, 60)?;
    let note = text(&body.note, "the note", 0, 200)?;
    let delta = if outgoing {
        -body.quantity
    } else {
        body.quantity
    };

    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    auth::revalidate_tenant_mutation(
        &mut tx,
        &ctx,
        tenant.tenant_id,
        Permission::InventoryManage,
        true,
    )
    .await?;
    // Lock the item so two people cannot take the same stock at once.
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT active FROM isp.inventory_items WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant.tenant_id)
    .bind(body.item_id)
    .fetch_optional(&mut *tx)
    .await?;
    match active {
        None => return Err(ApiError::NotFound),
        Some(false) => {
            return Err(ApiError::Conflict("this item is switched off".into()));
        }
        Some(true) => {}
    }
    if let Some(supplier) = body.supplier_id {
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM isp.inventory_suppliers WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant.tenant_id)
        .bind(supplier)
        .fetch_optional(&mut *tx)
        .await?;
        found.ok_or_else(|| ApiError::BadRequest("pick a supplier from the list".into()))?;
    }
    if outgoing {
        let on_hand: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(delta), 0)::bigint FROM isp.inventory_movements \
              WHERE tenant_id = $1 AND item_id = $2",
        )
        .bind(tenant.tenant_id)
        .bind(body.item_id)
        .fetch_one(&mut *tx)
        .await?;
        if on_hand + i64::from(delta) < 0 {
            return Err(ApiError::Conflict(format!(
                "only {on_hand} in stock; that would take it below zero"
            )));
        }
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.inventory_movements \
            (tenant_id, id, item_id, kind, delta, unit_cost_minor, supplier_id, reference, note, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(tenant.tenant_id)
    .bind(id)
    .bind(body.item_id)
    .bind(&body.kind)
    .bind(delta)
    .bind(body.unit_cost_minor)
    .bind(body.supplier_id)
    .bind(&reference)
    .bind(&note)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("inventory.movement", Outcome::Success)
            .tenant(tenant.tenant_id)
            .actor(ctx.user_id)
            .target("inventory_item", body.item_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "kind": body.kind, "delta": delta })),
    )
    .await?;
    let row = sqlx::query_as::<_, MovementView>(&format!(
        "{MOVEMENT_SELECT} WHERE m.tenant_id = $1 AND m.id = $2"
    ))
    .bind(tenant.tenant_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

// ---------- report ----------

#[derive(Deserialize)]
pub struct ReportQuery {
    /// `YYYY-MM-DD`, Nairobi days, inclusive. Default: the last 30 days.
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct ReportLine {
    pub item_id: Uuid,
    pub name: String,
    pub unit: String,
    pub category: Option<String>,
    pub opening: i64,
    pub bought: i64,
    pub returned: i64,
    pub used: i64,
    pub damaged: i64,
    pub corrections: i64,
    pub closing: i64,
    /// Spent on purchases in the period, in cents.
    pub spent_minor: i64,
    /// The newest purchase cost per unit up to the end of the period, when there is one.
    pub last_cost_minor: Option<i64>,
    /// Closing quantity at that cost; null when no purchase has a cost.
    pub value_minor: Option<i64>,
}

#[derive(Serialize)]
pub struct Report {
    pub from: String,
    pub to: String,
    pub lines: Vec<ReportLine>,
    pub spent_minor: i64,
    pub value_minor: i64,
    /// Items with stock on hand but no known cost, so their value is not in the total.
    pub unpriced: i64,
}

pub async fn report(
    State(state): State<AppState>,
    ctx: AuthContext,
    axum::extract::Query(query): axum::extract::Query<ReportQuery>,
) -> ApiResult<Json<Report>> {
    let tenant = ctx.require_tenant(Permission::InventoryRead)?;
    let format = time::macros::format_description!("[year]-[month]-[day]");
    let mut tx = db::begin_scoped(&state.pool, &ctx.tenant_scope(tenant)).await?;
    let today: time::Date =
        sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Africa/Nairobi')::date")
            .fetch_one(&mut *tx)
            .await?;
    let parse = |value: &Option<String>, fallback: time::Date| -> ApiResult<time::Date> {
        match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(fallback),
            Some(v) => time::Date::parse(v, &format)
                .map_err(|_| ApiError::BadRequest("pick valid dates".into())),
        }
    };
    let to = parse(&query.to, today)?;
    let from = parse(&query.from, to - time::Duration::days(29))?;
    if from > to {
        return Err(ApiError::BadRequest(
            "the start date is after the end date".into(),
        ));
    }
    if (to - from).whole_days() > 366 {
        return Err(ApiError::BadRequest(
            "pick a range of at most a year".into(),
        ));
    }
    let lines = sqlx::query_as::<_, ReportLine>(
        "WITH bounds AS (\
            SELECT ($2::date)::timestamp AT TIME ZONE 'Africa/Nairobi' AS lo, \
                   (($3::date + 1)::timestamp) AT TIME ZONE 'Africa/Nairobi' AS hi) \
         SELECT i.id AS item_id, i.name, i.unit, c.name AS category, \
                coalesce(sum(m.delta) FILTER (WHERE m.created_at < b.lo), 0)::bigint AS opening, \
                coalesce(sum(m.delta) FILTER (WHERE m.kind = 'purchase' AND m.created_at >= b.lo AND m.created_at < b.hi), 0)::bigint AS bought, \
                coalesce(sum(m.delta) FILTER (WHERE m.kind = 'return' AND m.created_at >= b.lo AND m.created_at < b.hi), 0)::bigint AS returned, \
                coalesce(-sum(m.delta) FILTER (WHERE m.kind = 'issue' AND m.created_at >= b.lo AND m.created_at < b.hi), 0)::bigint AS used, \
                coalesce(-sum(m.delta) FILTER (WHERE m.kind = 'damaged' AND m.created_at >= b.lo AND m.created_at < b.hi), 0)::bigint AS damaged, \
                coalesce(sum(m.delta) FILTER (WHERE m.kind IN ('count_up', 'count_down') AND m.created_at >= b.lo AND m.created_at < b.hi), 0)::bigint AS corrections, \
                coalesce(sum(m.delta) FILTER (WHERE m.created_at < b.hi), 0)::bigint AS closing, \
                coalesce(sum(m.delta * m.unit_cost_minor) FILTER (WHERE m.kind = 'purchase' AND m.created_at >= b.lo AND m.created_at < b.hi), 0)::bigint AS spent_minor, \
                lc.unit_cost_minor AS last_cost_minor, \
                CASE WHEN lc.unit_cost_minor IS NULL THEN NULL \
                     ELSE coalesce(sum(m.delta) FILTER (WHERE m.created_at < b.hi), 0)::bigint * lc.unit_cost_minor END AS value_minor \
           FROM isp.inventory_items i \
           CROSS JOIN bounds b \
           LEFT JOIN isp.inventory_categories c ON c.tenant_id = i.tenant_id AND c.id = i.category_id \
           LEFT JOIN isp.inventory_movements m ON m.tenant_id = i.tenant_id AND m.item_id = i.id \
           LEFT JOIN LATERAL (SELECT x.unit_cost_minor FROM isp.inventory_movements x \
                               WHERE x.tenant_id = i.tenant_id AND x.item_id = i.id AND x.kind = 'purchase' \
                                 AND x.unit_cost_minor IS NOT NULL AND x.created_at < b.hi \
                               ORDER BY x.created_at DESC, x.id DESC LIMIT 1) lc ON true \
          WHERE i.tenant_id = $1 \
          GROUP BY i.id, i.name, i.unit, i.active, c.name, lc.unit_cost_minor \
         HAVING count(m.id) > 0 OR i.active \
          ORDER BY lower(i.name) LIMIT $4",
    )
    .bind(tenant.tenant_id)
    .bind(from)
    .bind(to)
    .bind(LIMIT)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let spent_minor = lines.iter().map(|l| l.spent_minor).sum();
    let value_minor = lines.iter().filter_map(|l| l.value_minor).sum();
    let unpriced = lines
        .iter()
        .filter(|l| l.closing > 0 && l.value_minor.is_none())
        .count() as i64;
    Ok(Json(Report {
        from: from.format(&format).unwrap_or_default(),
        to: to.format(&format).unwrap_or_default(),
        lines,
        spent_minor,
        value_minor,
        unpriced,
    }))
}
