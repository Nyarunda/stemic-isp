//! Encrypted credential storage per ISP (envelope encryption, migration 0007).
//!
//! Values are sealed with the ISP's active data key; data keys are stored
//! wrapped by the master keyring. Plaintext never reaches the browser: the
//! API offers write and list, while reads are for internal use only (for
//! example, connecting to a router in Phase 2).

use isp_secrets::{open, seal, Key, Keyring};
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::db::{begin_scoped, Scope};
use crate::error::{ApiError, ApiResult};

fn dek_aad(tenant_id: Uuid, version: i32) -> Vec<u8> {
    format!("dek:{tenant_id}:{version}").into_bytes()
}

fn secret_aad(tenant_id: Uuid, name: &str) -> Vec<u8> {
    format!("secret:{tenant_id}:{name}").into_bytes()
}

fn to_u32(version: i32) -> ApiResult<u32> {
    u32::try_from(version).map_err(|_| ApiError::Internal("negative key version".into()))
}

fn to_i32(version: u32) -> ApiResult<i32> {
    i32::try_from(version).map_err(|_| ApiError::Internal("key version too large".into()))
}

/// Only the canonical router UUID namespace is reserved. Preserve legacy
/// generic names such as router.main.
pub fn is_router_secret(name: &str) -> bool {
    name.strip_prefix("router.")
        .and_then(|value| Uuid::parse_str(value).ok().map(|id| (value, id)))
        .is_some_and(|(value, id)| value == id.to_string())
}

pub fn validate_name(name: &str) -> ApiResult<()> {
    let bytes = name.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= 100
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if valid {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "secret names use lowercase letters, digits, '.', '_' and '-'".into(),
        ))
    }
}

/// The ISP's active data key, created on first use.
async fn active_data_key(
    conn: &mut PgConnection,
    keyring: &Keyring,
    tenant_id: Uuid,
) -> ApiResult<(i32, Key)> {
    // Serialize first-key creation across all credential writers for this ISP.
    // A separate advisory lock namespace avoids upgrading a shared tenant lock.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1937011370))")
        .bind(tenant_id.to_string())
        .execute(&mut *conn)
        .await?;
    let existing: Option<(i32, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT version, wrapped_key, kek_version FROM isp.tenant_data_keys \
         WHERE tenant_id = $1 AND retired_at IS NULL",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((version, wrapped, kek_version)) = existing {
        let key =
            keyring.unwrap_key(to_u32(kek_version)?, &wrapped, &dek_aad(tenant_id, version))?;
        return Ok((version, key));
    }
    let version = 1;
    let key = Key::generate();
    let (kek_version, wrapped) = keyring.wrap(&key, &dek_aad(tenant_id, version))?;
    sqlx::query(
        "INSERT INTO isp.tenant_data_keys (tenant_id, version, wrapped_key, kek_version) VALUES ($1, $2, $3, $4)",
    )
    .bind(tenant_id)
    .bind(version)
    .bind(&wrapped)
    .bind(to_i32(kek_version)?)
    .execute(&mut *conn)
    .await?;
    Ok((version, key))
}

/// Stores (or replaces) a secret. The connection must carry the ISP's scope.
pub async fn put(
    conn: &mut PgConnection,
    keyring: &Keyring,
    tenant_id: Uuid,
    name: &str,
    value: &[u8],
) -> ApiResult<()> {
    validate_name(name)?;
    if value.is_empty() || value.len() > 8192 {
        return Err(ApiError::BadRequest(
            "secret value must be 1 to 8192 bytes".into(),
        ));
    }
    let (version, key) = active_data_key(conn, keyring, tenant_id).await?;
    let sealed = seal(&key, value, &secret_aad(tenant_id, name))?;
    sqlx::query(
        "INSERT INTO isp.secrets (tenant_id, id, name, ciphertext, dek_version) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (tenant_id, name) DO UPDATE \
         SET ciphertext = EXCLUDED.ciphertext, dek_version = EXCLUDED.dek_version, updated_at = now()",
    )
    .bind(tenant_id)
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(&sealed)
    .bind(version)
    .execute(conn)
    .await?;
    Ok(())
}

/// Decrypts a secret for internal use. Never return this to a browser.
pub async fn get(
    conn: &mut PgConnection,
    keyring: &Keyring,
    tenant_id: Uuid,
    name: &str,
) -> ApiResult<Option<Vec<u8>>> {
    let row: Option<(Vec<u8>, i32, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT s.ciphertext, s.dek_version, k.wrapped_key, k.kek_version \
         FROM isp.secrets s JOIN isp.tenant_data_keys k ON k.tenant_id = s.tenant_id AND k.version = s.dek_version \
         WHERE s.tenant_id = $1 AND s.name = $2",
    )
    .bind(tenant_id)
    .bind(name)
    .fetch_optional(conn)
    .await?;
    let Some((ciphertext, dek_version, wrapped, kek_version)) = row else {
        return Ok(None);
    };
    let key = keyring.unwrap_key(
        to_u32(kek_version)?,
        &wrapped,
        &dek_aad(tenant_id, dek_version),
    )?;
    Ok(Some(open(&key, &ciphertext, &secret_aad(tenant_id, name))?))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct SecretSummary {
    pub name: String,
    pub dek_version: i32,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

pub async fn list(conn: &mut PgConnection, tenant_id: Uuid) -> ApiResult<Vec<SecretSummary>> {
    Ok(sqlx::query_as::<_, SecretSummary>(
        "SELECT name, dek_version, updated_at FROM isp.secrets WHERE tenant_id = $1 AND name !~ '^router[.][0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12} ORDER BY name",
    )
    .bind(tenant_id)
    .fetch_all(conn)
    .await?)
}

/// Master key rotation: re-wraps every data key that is not yet wrapped by the
/// keyring's active master key. Secrets themselves are not re-encrypted.
/// Returns the number of data keys re-wrapped.
pub async fn rotate_master_key(pool: &PgPool, keyring: &Keyring) -> ApiResult<u64> {
    let active = to_i32(keyring.active_version())?;
    let mut tx = begin_scoped(pool, &Scope::system_worker()).await?;
    let keys: Vec<(Uuid, i32, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT tenant_id, version, wrapped_key, kek_version FROM isp.tenant_data_keys \
         WHERE kek_version <> $1 FOR UPDATE",
    )
    .bind(active)
    .fetch_all(&mut *tx)
    .await?;
    let mut rewrapped = 0;
    for (tenant_id, version, wrapped, kek_version) in keys {
        let (new_version, new_wrapped) =
            keyring.rewrap(to_u32(kek_version)?, &wrapped, &dek_aad(tenant_id, version))?;
        sqlx::query(
            "UPDATE isp.tenant_data_keys SET wrapped_key = $3, kek_version = $4 WHERE tenant_id = $1 AND version = $2",
        )
        .bind(tenant_id)
        .bind(version)
        .bind(&new_wrapped)
        .bind(to_i32(new_version)?)
        .execute(&mut *tx)
        .await?;
        rewrapped += 1;
    }
    tx.commit().await?;
    Ok(rewrapped)
}
 ORDER BY name",
    )
    .bind(tenant_id)
    .fetch_all(conn)
    .await?)
}

/// Master key rotation: re-wraps every data key that is not yet wrapped by the
/// keyring's active master key. Secrets themselves are not re-encrypted.
/// Returns the number of data keys re-wrapped.
pub async fn rotate_master_key(pool: &PgPool, keyring: &Keyring) -> ApiResult<u64> {
    let active = to_i32(keyring.active_version())?;
    let mut tx = begin_scoped(pool, &Scope::system_worker()).await?;
    let keys: Vec<(Uuid, i32, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT tenant_id, version, wrapped_key, kek_version FROM isp.tenant_data_keys \
         WHERE kek_version <> $1 FOR UPDATE",
    )
    .bind(active)
    .fetch_all(&mut *tx)
    .await?;
    let mut rewrapped = 0;
    for (tenant_id, version, wrapped, kek_version) in keys {
        let (new_version, new_wrapped) =
            keyring.rewrap(to_u32(kek_version)?, &wrapped, &dek_aad(tenant_id, version))?;
        sqlx::query(
            "UPDATE isp.tenant_data_keys SET wrapped_key = $3, kek_version = $4 WHERE tenant_id = $1 AND version = $2",
        )
        .bind(tenant_id)
        .bind(version)
        .bind(&new_wrapped)
        .bind(to_i32(new_version)?)
        .execute(&mut *tx)
        .await?;
        rewrapped += 1;
    }
    tx.commit().await?;
    Ok(rewrapped)
}
