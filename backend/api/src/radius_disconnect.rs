//! Sends queued Disconnect-Requests to routers. Off unless the operator starts it
//! (`RADIUS_DISCONNECT_WORKER=1`). One UDP packet per request, sent only to the
//! address an owner saved for that router, signed with that router's own secret.
//! A disconnect is safe to repeat, so a lost reply is retried a few times. It has
//! never met a real router.

use std::net::SocketAddr;
use std::time::Duration;

use sqlx::PgConnection;
use tokio::net::UdpSocket;
use uuid::Uuid;

use crate::db::{begin_scoped, Scope};
use crate::error::ApiResult;
use crate::radius_coa::{disconnect_request, read_reply, Reply};
use crate::router_config::nas_identifier;
use crate::secrets_store;
use crate::state::AppState;

const PER_PASS: i64 = 20;
const MAX_ATTEMPTS: i32 = 3;
const WAIT: Duration = Duration::from_secs(3);

pub fn secret_name(router: Uuid) -> String {
    format!("radius.coa.{router}")
}

/// One bounded pass over waiting requests. Returns how many were finished (answered or given up).
pub async fn run_pass(state: &AppState) -> ApiResult<usize> {
    let mut tx = begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT tenant_id, id FROM isp.radius_disconnects WHERE state = 'pending' \
          ORDER BY created_at LIMIT $1",
    )
    .bind(PER_PASS)
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;
    let mut finished = 0;
    for (tenant, id) in due {
        match send_one(state, tenant, id).await {
            Ok(true) => finished += 1,
            Ok(false) => {}
            // Never log addresses, secrets or packets, only that it failed.
            Err(error) => tracing::warn!(%error, %id, "disconnect request failed"),
        }
    }
    Ok(finished)
}

async fn set_state(
    conn: &mut PgConnection,
    tenant: Uuid,
    id: Uuid,
    state: &str,
    attempts: i32,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE isp.radius_disconnects SET state = $3, attempts = $4, updated_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND state = 'pending'",
    )
    .bind(tenant)
    .bind(id)
    .bind(state)
    .bind(attempts)
    .execute(conn)
    .await?;
    Ok(())
}

async fn send_one(state: &AppState, tenant: Uuid, id: Uuid) -> ApiResult<bool> {
    let mut tx = begin_scoped(
        &state.pool,
        &Scope {
            tenant_id: Some(tenant),
            system_worker: true,
            ..Scope::default()
        },
    )
    .await?;
    let row: Option<(Uuid, String, i32, Option<String>)> = sqlx::query_as(
        "SELECT d.router_id, d.session_id, d.attempts, c.account_number \
           FROM isp.radius_disconnects d \
      LEFT JOIN isp.customers c ON c.tenant_id = d.tenant_id AND c.id = d.customer_id \
          WHERE d.tenant_id = $1 AND d.id = $2 AND d.state = 'pending' FOR UPDATE OF d SKIP LOCKED",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((router, session, attempts, account)) = row else {
        tx.rollback().await?;
        return Ok(false);
    };
    let target: Option<(String, i32)> = sqlx::query_as(
        "SELECT host, port FROM isp.router_coa WHERE tenant_id = $1 AND router_id = $2 AND enabled",
    )
    .bind(tenant)
    .bind(router)
    .fetch_optional(&mut *tx)
    .await?;
    let secret =
        secrets_store::get(&mut tx, &state.config.keyring, tenant, &secret_name(router)).await?;
    let (Some((host, port)), Some(secret)) = (target, secret) else {
        set_state(&mut tx, tenant, id, "no_target", attempts).await?;
        tx.commit().await?;
        return Ok(true);
    };
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        set_state(&mut tx, tenant, id, "failed", attempts).await?;
        tx.commit().await?;
        return Ok(true);
    };
    let nas = nas_identifier(tenant, router);
    let identifier = Uuid::new_v4().as_bytes()[0];
    let Ok(packet) = disconnect_request(identifier, &secret, account.as_deref(), &session, &nas)
    else {
        set_state(&mut tx, tenant, id, "failed", attempts).await?;
        tx.commit().await?;
        return Ok(true);
    };
    // The transaction is held while waiting (at most a few seconds) so two workers
    // cannot send the same request twice at once.
    let outcome = exchange(addr, &packet, &secret).await;
    let attempts = attempts + 1;
    let (new_state, done) = match outcome {
        Some(Reply::Ack) => ("acked", true),
        Some(Reply::Nak) => ("refused", true),
        None if attempts >= MAX_ATTEMPTS => ("failed", true),
        None => ("pending", false),
    };
    if done {
        set_state(&mut tx, tenant, id, new_state, attempts).await?;
    } else {
        sqlx::query(
            "UPDATE isp.radius_disconnects SET attempts = $3, updated_at = now() \
              WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(id)
        .bind(attempts)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(done)
}

async fn exchange(addr: SocketAddr, packet: &[u8], secret: &[u8]) -> Option<Reply> {
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket.connect(addr).await.ok()?;
    socket.send(packet).await.ok()?;
    let mut buf = [0_u8; 4096];
    let n = tokio::time::timeout(WAIT, socket.recv(&mut buf))
        .await
        .ok()?
        .ok()?;
    read_reply(packet, &buf[..n], secret)
}
