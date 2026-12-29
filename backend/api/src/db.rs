//! Database access helpers, including the request scope that row-level
//! security policies read.
//!
//! The scope is always applied with `set_config(..., true)`: it lasts only
//! for the current transaction, so a pooled connection never carries one
//! request's identity into the next. All four settings are written in a
//! single round trip.

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Who the current transaction acts for. Built only from a validated session
/// (see `auth`), from a verified platform-staff check, or by internal workers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub user_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
    pub platform_staff: bool,
    pub system_worker: bool,
}

impl Scope {
    pub fn user(user_id: Uuid) -> Self {
        Self {
            user_id: Some(user_id),
            ..Self::default()
        }
    }

    /// Internal background work (outbox relay, key rotation). Never built from
    /// request input.
    pub fn system_worker() -> Self {
        Self {
            system_worker: true,
            ..Self::default()
        }
    }
}

pub async fn apply_scope(conn: &mut PgConnection, scope: &Scope) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT set_config('app.user_id', $1, true), \
                set_config('app.tenant_id', $2, true), \
                set_config('app.platform_staff', $3, true), \
                set_config('app.system_worker', $4, true)",
    )
    .bind(scope.user_id.map(|id| id.to_string()).unwrap_or_default())
    .bind(scope.tenant_id.map(|id| id.to_string()).unwrap_or_default())
    .bind(if scope.platform_staff { "on" } else { "" })
    .bind(if scope.system_worker { "on" } else { "" })
    .execute(conn)
    .await?;
    Ok(())
}

/// Begins a transaction with `scope` applied.
pub async fn begin_scoped(
    pool: &PgPool,
    scope: &Scope,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    apply_scope(&mut tx, scope).await?;
    Ok(tx)
}

/// Longest any one database statement may run before Postgres cancels it, so a
/// slow query cannot hold a connection (and every request behind it) forever.
/// `DB_STATEMENT_TIMEOUT_MS` overrides it; the value is kept between 1 second
/// and 5 minutes, and anything unreadable falls back to the default.
pub fn statement_timeout_ms(raw: Option<&str>) -> u64 {
    const DEFAULT: u64 = 30_000;
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(DEFAULT, |v| v.clamp(1_000, 300_000))
}

#[cfg(test)]
mod statement_timeout_tests {
    use super::statement_timeout_ms;

    #[test]
    fn default_and_bounds() {
        assert_eq!(statement_timeout_ms(None), 30_000);
        assert_eq!(statement_timeout_ms(Some("abc")), 30_000);
        assert_eq!(statement_timeout_ms(Some("5")), 1_000);
        assert_eq!(statement_timeout_ms(Some("999999999")), 300_000);
        assert_eq!(statement_timeout_ms(Some(" 12000 ")), 12_000);
    }
}
