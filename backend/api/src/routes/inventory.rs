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
