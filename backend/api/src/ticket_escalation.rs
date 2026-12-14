//! One-time SLA escalation. A bounded pass finds open tickets past their
//! target and raises each one level at a time: level 1 at the first breach
//! (timeline event, flag), level 2 when it is a full resolution target past
//! due (timeline event and a text to the ISP's escalation contact). A level
//! is applied by a compare-and-set on the previous level, so a doubled or
//! restarted pass cannot repeat it. Escalation never changes the assignee,
//! priority or status. Texts carry only the ticket number.

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::db::{self, Scope};
use crate::error::ApiResult;
use crate::state::AppState;

const BATCH: i64 = 200;

const DUE_SQL: &str = "\
SELECT tenant_id, id, escalation_level, target FROM ( \
    SELECT t.tenant_id, t.id, t.escalation_level, \
           CASE WHEN now() >= LEAST(CASE WHEN t.first_responded_at IS NULL THEN t.first_response_due_at END, \
                                    t.resolution_due_at) + make_interval(mins => m.res_min) \
                THEN 2 ELSE 1 END AS target, \
           LEAST(CASE WHEN t.first_responded_at IS NULL THEN t.first_response_due_at END, \
                 t.resolution_due_at) AS breach_at \
      FROM isp.tickets t \
      CROSS JOIN LATERAL isp.sla_minutes(t.tenant_id, t.priority) m \
     WHERE t.status IN ('open', 'in_progress') AND t.escalation_level < 2 \
       AND (t.resolution_due_at < now() \
            OR (t.first_responded_at IS NULL AND t.first_response_due_at < now()))) x \
 WHERE target > escalation_level \
 ORDER BY breach_at, id LIMIT $1";

/// Raises every ticket that is due. Returns how many were raised.
pub async fn run(state: &AppState) -> ApiResult<u64> {
    let mut tx = db::begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let due: Vec<(Uuid, Uuid, i16, i32)> = sqlx::query_as(DUE_SQL)
        .bind(BATCH)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut raised = 0;
    for (tenant, ticket, from, target) in due {
        if raise(&state.pool, tenant, ticket, from, target as i16).await? {
            raised += 1;
        }
    }
    Ok(raised)
}

async fn raise(pool: &PgPool, tenant: Uuid, ticket: Uuid, from: i16, to: i16) -> ApiResult<bool> {
    let scope = Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(pool, &scope).await?;
    let updated: Option<(i64, i32)> = sqlx::query_as(
        "UPDATE isp.tickets SET escalation_level = $4, escalated_at = now() \
          WHERE tenant_id = $1 AND id = $2 AND escalation_level = $3 \
            AND status IN ('open', 'in_progress') \
        RETURNING number, reopened_count",
    )
    .bind(tenant)
    .bind(ticket)
    .bind(from)
    .bind(to)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((number, reopened)) = updated else {
        return Ok(false);
    };
    for (level, kind) in [(1, "sla_breached"), (2, "escalated")] {
        if from < level && to >= level {
            sqlx::query(
                "INSERT INTO isp.ticket_events (tenant_id, ticket_id, kind, from_value, to_value) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(tenant)
            .bind(ticket)
            .bind(kind)
            .bind((level - 1).to_string())
            .bind(level.to_string())
            .execute(&mut *tx)
            .await?;
        }
    }
    if to >= 2 {
        // One text per ticket and reopening; the notice table's key drops repeats.
        // Only when the ISP has SMS switched on and a contact set; the sender,
        // credentials and daily cap are checked when it is sent, like any notice.
        sqlx::query(
            "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body) \
             SELECT $1::uuid, 'ticket_escalation', 'ticket:' || $2::text || ':' || $4::text, \
                    s.escalation_phone, \
                    'Stemic: support ticket #' || $3::text || ' is well past its target. Open Support to review.' \
               FROM isp.ticket_sla_settings s \
               JOIN isp.sms_settings st ON st.tenant_id = s.tenant_id AND st.enabled \
              WHERE s.tenant_id = $1 AND s.escalation_phone IS NOT NULL \
             ON CONFLICT (tenant_id, kind, event_ref) DO NOTHING",
        )
        .bind(tenant)
        .bind(ticket)
        .bind(number)
        .bind(reopened)
        .execute(&mut *tx)
        .await?;
    }
    audit::record(
        &mut tx,
        &AuditEvent::new("ticket.sla_escalated", Outcome::Success)
            .tenant(tenant)
            .target("ticket", ticket)
            .details(json!({ "level": to })),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
