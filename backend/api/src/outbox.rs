//! Transactional outbox.
//!
//! [`enqueue`] writes an event in the caller's transaction, so the event
//! exists if and only if the business change committed. [`relay_once`]
//! claims pending events (`FOR UPDATE SKIP LOCKED`, so several relays can run
//! safely) and hands each to a [`Consumer`] in the same transaction that
//! records it in `processed_events`:
//!
//! * crash before COMMIT: nothing is recorded; the event is delivered again;
//! * duplicate delivery: the `(consumer, event_id)` key already exists, so
//!   the consumer's effect is skipped.
//!
//! Effects inside PostgreSQL therefore happen exactly once. External effects
//! (SMS, router commands) must also carry the event id as their own
//! idempotency key; delivery itself is at least once.

use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::future::Future;
use std::pin::Pin;
use uuid::Uuid;

use crate::db::{begin_scoped, Scope};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Retry back-off ceiling for failed events.
const MAX_BACKOFF_SECONDS: i32 = 300;

pub async fn enqueue(
    conn: &mut PgConnection,
    tenant_id: Option<Uuid>,
    topic: &str,
    payload: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO isp.outbox_events (id, tenant_id, topic, payload) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(tenant_id)
    .bind(topic)
    .bind(&payload)
    .execute(conn)
    .await?;
    Ok(id)
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct OutboxEvent {
    pub id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub topic: String,
    pub payload: Value,
    pub attempts: i32,
}

pub trait Consumer: Send + Sync {
    /// Stable name; part of the de-duplication key.
    fn name(&self) -> &'static str;

    /// Applies the event's effect using `conn` (the relay's transaction).
    fn handle<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        event: &'a OutboxEvent,
    ) -> BoxFuture<'a, Result<(), String>>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelayStats {
    pub claimed: usize,
    pub processed: usize,
    pub duplicates: usize,
    pub failed: usize,
}

/// Claims up to `batch` events in one transaction, so a crash at any point is
/// rolled back as a whole.
pub async fn claim(conn: &mut PgConnection, batch: i64) -> Result<Vec<OutboxEvent>, sqlx::Error> {
    sqlx::query_as::<_, OutboxEvent>(
        "SELECT id, tenant_id, topic, payload, attempts FROM isp.outbox_events \
         WHERE published_at IS NULL AND available_at <= now() \
         ORDER BY available_at, created_at LIMIT $1 FOR UPDATE SKIP LOCKED",
    )
    .bind(batch)
    .fetch_all(conn)
    .await
}

/// Delivers one claimed event to `consumer` exactly once, inside `conn`'s
/// transaction. Returns `Ok(false)` if it had already been processed.
pub async fn deliver(
    conn: &mut PgConnection,
    consumer: &dyn Consumer,
    event: &OutboxEvent,
) -> Result<bool, String> {
    let first_time = sqlx::query(
        "INSERT INTO isp.processed_events (consumer, event_id, tenant_id) VALUES ($1, $2, $3) \
         ON CONFLICT (consumer, event_id) DO NOTHING",
    )
    .bind(consumer.name())
    .bind(event.id)
    .bind(event.tenant_id)
    .execute(&mut *conn)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected()
        == 1;
    if first_time {
        consumer.handle(&mut *conn, event).await?;
    }
    sqlx::query(
        "UPDATE isp.outbox_events SET published_at = now(), attempts = attempts + 1 WHERE id = $1",
    )
    .bind(event.id)
    .execute(&mut *conn)
    .await
    .map_err(|e| e.to_string())?;
    Ok(first_time)
}

pub async fn relay_once(
    pool: &PgPool,
    consumer: &dyn Consumer,
    batch: i64,
) -> Result<RelayStats, sqlx::Error> {
    let mut tx = begin_scoped(pool, &Scope::system_worker()).await?;
    let events = claim(&mut tx, batch).await?;
    let mut stats = RelayStats {
        claimed: events.len(),
        ..RelayStats::default()
    };
    for event in &events {
        // A savepoint per event: one failing event does not undo the others.
        sqlx::query("SAVEPOINT outbox_event")
            .execute(&mut *tx)
            .await?;
        match deliver(&mut tx, consumer, event).await {
            Ok(true) => {
                stats.processed += 1;
                sqlx::query("RELEASE SAVEPOINT outbox_event")
                    .execute(&mut *tx)
                    .await?;
            }
            Ok(false) => {
                stats.duplicates += 1;
                sqlx::query("RELEASE SAVEPOINT outbox_event")
                    .execute(&mut *tx)
                    .await?;
            }
            Err(error) => {
                stats.failed += 1;
                sqlx::query("ROLLBACK TO SAVEPOINT outbox_event")
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "UPDATE isp.outbox_events SET attempts = attempts + 1, last_error = left($2, 2000), \
                         available_at = now() + make_interval(secs => least(power(2, attempts + 1), $3)) \
                     WHERE id = $1",
                )
                .bind(event.id)
                .bind(&error)
                .bind(f64::from(MAX_BACKOFF_SECONDS))
                .execute(&mut *tx)
                .await?;
                tracing::warn!(event_id = %event.id, topic = %event.topic, "outbox delivery failed; will retry");
            }
        }
    }
    tx.commit().await?;
    Ok(stats)
}
