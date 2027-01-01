//! "Back up now" for platform staff. The API only records the request; the server's own script runs the dump
//! (see migration 74 and deploy/docker/backup-watch.sh). Nothing here touches the database owner or the dumps.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::ApiResult;
use crate::state::AppState;

/// A request nobody picked up after this long means the server script is not running.
const UNPICKED_SECONDS: i64 = 15 * 60;
/// A run that has not finished after this long is given up on so a new one can be asked for.
const STUCK_SECONDS: i64 = 2 * 3600;

/// id, state, asked-at text, seconds since asked, seconds it took, bytes, who asked.
type Row = (
    uuid::Uuid,
    String,
    String,
    i64,
    Option<i64>,
    Option<i64>,
    String,
);

async fn list(tx: &mut sqlx::PgConnection) -> ApiResult<Vec<Value>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT b.id, b.state, to_char(b.requested_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
                floor(extract(epoch FROM now() - b.requested_at))::bigint, \
                floor(extract(epoch FROM b.finished_at - b.started_at))::bigint, \
                b.bytes, coalesce(u.display_name, '') \
           FROM isp.backup_requests b LEFT JOIN isp.users u ON u.id = b.requested_by \
          ORDER BY b.requested_at DESC LIMIT 10",
    )
    .fetch_all(tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, state, requested_at, age, took, bytes, by)| {
            let unpicked = state == "requested" && age > UNPICKED_SECONDS;
            json!({ "id": id, "state": state, "requested_at": requested_at, "age_seconds": age,
                    "took_seconds": took, "bytes": bytes, "requested_by": by, "unpicked": unpicked })
        })
        .collect())
}

pub async fn get(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Value>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let items = list(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(json!({
        "items": items,
        "note": "A request is carried out by the backup script on the server. If it stays waiting, the script is not scheduled.",
    })))
}

pub async fn request(
    State(state): State<AppState>,
    ctx: AuthContext,
    meta: ClientMeta,
) -> ApiResult<(StatusCode, Json<Value>)> {
    ctx.require_platform(PlatformPermission::StaffManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    // Give up on a request that was never picked up or never finished, so one stuck row cannot block backups forever.
    sqlx::query(
        "UPDATE isp.backup_requests SET state = 'failed', finished_at = now() \
          WHERE (state = 'requested' AND requested_at < now() - make_interval(secs => $1)) \
             OR (state = 'running' AND started_at < now() - make_interval(secs => $2))",
    )
    .bind(UNPICKED_SECONDS as f64)
    .bind(STUCK_SECONDS as f64)
    .execute(&mut *tx)
    .await?;
    // A second request while one is active hits the unique index and is answered as a conflict.
    let id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO isp.backup_requests (requested_by) VALUES ($1) RETURNING id",
    )
    .bind(ctx.user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.backup_requested", Outcome::Success)
            .actor(ctx.user_id)
            .target("backup_request", id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    let items = list(&mut tx).await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "items": items })),
    ))
}
