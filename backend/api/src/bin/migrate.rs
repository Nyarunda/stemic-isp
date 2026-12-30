//! `isp-migrate`: schema migrations and first-run administration.
//!
//! Connects with `MIGRATION_DATABASE_URL` (the `isp_migrator` role), never
//! the runtime role and never a superuser.
//!
//!   isp-migrate                     apply pending migrations (default)
//!   isp-migrate status              list applied and pending migrations
//!   isp-migrate create-platform-admin --email E --name N
//!                                   create a platform staff account; the
//!                                   password is read from ISP_ADMIN_PASSWORD
//!   isp-migrate create-isp-owner --slug S --email E --name N
//!                                   create the first owner of an existing ISP when
//!                                   invitation email is not set up; the password is
//!                                   read from ISP_OWNER_PASSWORD
//!
//! Upgrade path: a Phase 1A database (created by the old Docker init script,
//! with `isp.schema_version` but no `_sqlx_migrations`) is adopted by
//! recording the versions it already has, then the rest are applied. Run
//! `infrastructure/postgres/bootstrap.sql` as the admin first so the
//! migrator owns the existing objects.

use isp_api::auth::password::{hash_blocking, validate_new_password};
use isp_api::routes::validate::{normalise_email, validate_display_name};
use isp_api::MIGRATOR;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::collections::HashSet;
use std::error::Error;
use uuid::Uuid;

type AnyResult<T> = Result<T, Box<dyn Error>>;

#[tokio::main]
async fn main() -> AnyResult<()> {
    dotenvy::dotenv().ok();
    let url =
        std::env::var("MIGRATION_DATABASE_URL").map_err(|_| "MIGRATION_DATABASE_URL is not set")?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("run") => {
            baseline_phase_1a(&pool).await?;
            MIGRATOR.run(&pool).await?;
            print_status(&pool).await?;
        }
        Some("status") => print_status(&pool).await?,
        Some("create-platform-admin") => create_platform_admin(&pool, &args[1..]).await?,
        Some("create-isp-owner") => create_isp_owner(&pool, &args[1..]).await?,
        Some(other) => return Err(format!("unknown command '{other}'").into()),
    }
    pool.close().await;
    Ok(())
}

async fn table_exists(pool: &PgPool, name: &str) -> AnyResult<bool> {
    Ok(sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(pool)
        .await?)
}

/// Adopts a database created before SQLx migrations were introduced.
async fn baseline_phase_1a(pool: &PgPool) -> AnyResult<()> {
    if table_exists(pool, "isp._sqlx_migrations").await?
        || !table_exists(pool, "isp.schema_version").await?
    {
        return Ok(());
    }
    let applied: HashSet<i64> =
        sqlx::query_scalar::<_, i32>("SELECT version FROM isp.schema_version")
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(i64::from)
            .collect();
    let mut tx = pool.begin().await?;
    // Same definition SQLx uses; created in the isp schema (migrator search_path).
    sqlx::query(
        "CREATE TABLE isp._sqlx_migrations ( \
             version BIGINT PRIMARY KEY, description TEXT NOT NULL, \
             installed_on TIMESTAMPTZ NOT NULL DEFAULT now(), success BOOLEAN NOT NULL, \
             checksum BYTEA NOT NULL, execution_time BIGINT NOT NULL)",
    )
    .execute(&mut *tx)
    .await?;
    for migration in MIGRATOR.iter().filter(|m| applied.contains(&m.version)) {
        sqlx::query(
            "INSERT INTO isp._sqlx_migrations (version, description, success, checksum, execution_time) \
             VALUES ($1, $2, true, $3, 0)",
        )
        .bind(migration.version)
        .bind(migration.description.as_ref())
        .bind(migration.checksum.as_ref())
        .execute(&mut *tx)
        .await?;
        println!(
            "baseline: recorded existing migration {} ({})",
            migration.version, migration.description
        );
    }
    tx.commit().await?;
    Ok(())
}

async fn print_status(pool: &PgPool) -> AnyResult<()> {
    let applied: HashSet<i64> = if table_exists(pool, "isp._sqlx_migrations").await? {
        sqlx::query_scalar("SELECT version FROM isp._sqlx_migrations WHERE success")
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect()
    } else {
        HashSet::new()
    };
    for migration in MIGRATOR.iter() {
        let state = if applied.contains(&migration.version) {
            "applied"
        } else {
            "pending"
        };
        println!(
            "{:04} {:<8} {}",
            migration.version, state, migration.description
        );
    }
    Ok(())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// The first owner of an existing ISP, for when invitation email is not set up. The password comes from the
/// environment, never a command-line argument, and is never printed. The owner must set up two-step sign-in.
async fn create_isp_owner(pool: &PgPool, args: &[String]) -> AnyResult<()> {
    let slug = flag(args, "--slug").ok_or("--slug is required")?;
    let email = normalise_email(&flag(args, "--email").ok_or("--email is required")?)
        .map_err(|e| e.to_string())?;
    let name = validate_display_name(&flag(args, "--name").ok_or("--name is required")?)
        .map_err(|e| e.to_string())?;
    let password = std::env::var("ISP_OWNER_PASSWORD")
        .map_err(|_| "set ISP_OWNER_PASSWORD (not a command-line argument)")?;
    validate_new_password(&password).map_err(|e| e.to_string())?;
    let hash = tokio::task::spawn_blocking(move || hash_blocking(&password))
        .await?
        .map_err(|e| e.to_string())?;

    let id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let tenant: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM isp.tenants WHERE slug = $1 AND status = 'active'")
            .bind(&slug)
            .fetch_optional(&mut *tx)
            .await?;
    let (tenant_id,) = tenant.ok_or("no active ISP has that --slug")?;
    // Memberships are row-protected: the tenant is set for this transaction only.
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(tenant_id.to_string())
        .execute(&mut *tx)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO isp.users (id, email, display_name, password_hash) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (email) DO NOTHING",
    )
    .bind(id)
    .bind(&email)
    .bind(&name)
    .bind(&hash)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(format!("an account for {email} already exists").into());
    }
    sqlx::query(
        "INSERT INTO isp.memberships (tenant_id, user_id, role_key) VALUES ($1, $2, 'owner')",
    )
    .bind(tenant_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.audit_log (tenant_id, actor_user_id, acting_as_platform, action, outcome, target_type, target_id, details) \
         VALUES ($1, NULL, true, 'tenant.owner_create', 'success', 'user', $2, jsonb_build_object('email', $3::text, 'via', 'isp-migrate'))",
    )
    .bind(tenant_id)
    .bind(id.to_string())
    .bind(&email)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    println!(
        "created owner {email} ({id}) for {slug}; they must set up two-step sign-in at first login"
    );
    Ok(())
}

async fn create_platform_admin(pool: &PgPool, args: &[String]) -> AnyResult<()> {
    let email = normalise_email(&flag(args, "--email").ok_or("--email is required")?)
        .map_err(|e| e.to_string())?;
    let name = validate_display_name(&flag(args, "--name").ok_or("--name is required")?)
        .map_err(|e| e.to_string())?;
    let password = std::env::var("ISP_ADMIN_PASSWORD")
        .map_err(|_| "set ISP_ADMIN_PASSWORD (not a command-line argument)")?;
    validate_new_password(&password).map_err(|e| e.to_string())?;
    let hash = tokio::task::spawn_blocking(move || hash_blocking(&password))
        .await?
        .map_err(|e| e.to_string())?;

    let id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO isp.users (id, email, display_name, password_hash, is_platform_staff) VALUES ($1, $2, $3, $4, true) \
         ON CONFLICT (email) DO NOTHING",
    )
    .bind(id)
    .bind(&email)
    .bind(&name)
    .bind(&hash)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(format!("an account for {email} already exists").into());
    }
    // The first administrator holds every platform permission, including
    // managing the rest of the team.
    sqlx::query(
        "INSERT INTO isp.platform_staff_permissions (user_id, permission_key) \
         SELECT $1, key FROM isp.platform_permissions",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.audit_log (actor_user_id, acting_as_platform, action, outcome, target_type, target_id, details) \
         VALUES (NULL, true, 'platform.admin_create', 'success', 'user', $1, jsonb_build_object('email', $2::text, 'via', 'isp-migrate'))",
    )
    .bind(id.to_string())
    .bind(&email)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    println!(
        "created platform admin {email} ({id}); they must set up two-step sign-in at first login"
    );
    Ok(())
}
