//! Network incidents from router health data already in the database.
//!
//! Read-only: this never contacts a router and never starts monitoring. A
//! bounded pass reads the latest observation of each router, counts every new
//! observation once, and opens an incident after three bad observations that
//! span five minutes, or resolves it after two good ones. Incident rows, the
//! ticket text and the audit details hold only ids, the router's name and a
//! kind: no address, credential, fingerprint or router error text.

use serde_json::json;
use sqlx::{PgConnection, PgPool};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::db::{self, Scope};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const BATCH: i64 = 200;
const OPEN_AFTER: i32 = 3;
const OPEN_SPAN: Duration = Duration::minutes(5);
const RESOLVE_AFTER: i32 = 2;
/// Older observations are never counted: they say nothing about now.
const RECENT_MINUTES: i32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unreachable,
    Degraded,
    Overloaded,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Unreachable => "unreachable",
            Kind::Degraded => "degraded",
            Kind::Overloaded => "overloaded",
        }
    }
    fn from_key(key: &str) -> Option<Kind> {
        Some(match key {
            "unreachable" => Kind::Unreachable,
            "degraded" => Kind::Degraded,
            "overloaded" => Kind::Overloaded,
            _ => return None,
        })
    }
    fn phrase(self) -> &'static str {
        match self {
            Kind::Unreachable => "not answering",
            Kind::Degraded => "answering with errors",
            Kind::Overloaded => "running with high CPU or memory",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Good,
    Bad(Kind),
    /// Says nothing about the router's health (for example a blocked read).
    Skip,
}

/// What one observation says. CPU or memory at 85% or more is overload.
pub fn classify(result: &str, cpu: Option<i16>, memory: Option<i16>) -> Class {
    match result {
        "ok" => {
            if cpu.is_some_and(|c| c >= 85) || memory.is_some_and(|m| m >= 85) {
                Class::Bad(Kind::Overloaded)
            } else {
                Class::Good
            }
        }
        "timeout" | "unavailable" => Class::Bad(Kind::Unreachable),
        "tls" | "authentication" | "invalid_reply" => Class::Bad(Kind::Degraded),
        _ => Class::Skip,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tracker {
    pub bad_kind: Option<Kind>,
    pub bad_count: i32,
    pub first_bad_at: Option<OffsetDateTime>,
    pub good_count: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// Still bad: refresh an open incident of this kind, opening it when due.
    Bad(Kind, bool),
    Resolve,
}

/// Applies one new observation to the counter.
pub fn step(mut t: Tracker, class: Class, at: OffsetDateTime) -> (Tracker, Action) {
    match class {
        Class::Skip => (t, Action::None),
        Class::Good => {
            t.good_count += 1;
            t.bad_kind = None;
            t.bad_count = 0;
            t.first_bad_at = None;
            let action = if t.good_count >= RESOLVE_AFTER {
                Action::Resolve
            } else {
                Action::None
            };
            (t, action)
        }
        Class::Bad(kind) => {
            if t.bad_kind == Some(kind) {
                t.bad_count += 1;
            } else {
                t.bad_kind = Some(kind);
                t.bad_count = 1;
                t.first_bad_at = Some(at);
            }
            t.good_count = 0;
            let due = t.bad_count >= OPEN_AFTER
                && t.first_bad_at.is_some_and(|first| at - first >= OPEN_SPAN);
            (t, Action::Bad(kind, due))
        }
    }
}

#[derive(sqlx::FromRow)]
struct Pending {
    tenant_id: Uuid,
    router_id: Uuid,
    observation_id: Uuid,
    captured_at: OffsetDateTime,
    result: String,
    cpu_percent: Option<i16>,
    memory_percent: Option<i16>,
}

const SCAN_SQL: &str = "\
SELECT r.tenant_id, r.id AS router_id, o.observation_id, o.captured_at, o.result, \
       o.cpu_percent, o.memory_percent \
  FROM isp.routers r \
  JOIN isp.router_observations o ON (o.tenant_id, o.router_id) = (r.tenant_id, r.id) \
  LEFT JOIN isp.network_incident_tracker t ON (t.tenant_id, t.router_id) = (r.tenant_id, r.id) \
 WHERE r.retired_at IS NULL AND o.router_revision = r.revision \
   AND o.captured_at > now() - make_interval(mins => $2) \
   AND o.observation_id IS DISTINCT FROM t.last_observation_id \
 ORDER BY o.captured_at, r.id LIMIT $1";

/// One bounded pass. Returns how many observations were counted.
pub async fn run(state: &AppState) -> ApiResult<u64> {
    let mut tx = db::begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let pending: Vec<Pending> = sqlx::query_as(SCAN_SQL)
        .bind(BATCH)
        .bind(RECENT_MINUTES)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut counted = 0;
    for p in pending {
        if apply(&state.pool, &p).await? {
            counted += 1;
        }
    }
    Ok(counted)
}

async fn apply(pool: &PgPool, p: &Pending) -> ApiResult<bool> {
    let scope = Scope {
        tenant_id: Some(p.tenant_id),
        system_worker: true,
        ..Scope::default()
    };
    let mut tx = db::begin_scoped(pool, &scope).await?;
    sqlx::query(
        "INSERT INTO isp.network_incident_tracker (tenant_id, router_id) VALUES ($1, $2) \
         ON CONFLICT DO NOTHING",
    )
    .bind(p.tenant_id)
    .bind(p.router_id)
    .execute(&mut *tx)
    .await?;
    // Lock the counter so two passes cannot count the same observation twice.
    let row: (
        Option<Uuid>,
        Option<String>,
        i32,
        Option<OffsetDateTime>,
        i32,
    ) = sqlx::query_as(
        "SELECT last_observation_id, bad_kind, bad_count, first_bad_at, good_count \
           FROM isp.network_incident_tracker WHERE tenant_id = $1 AND router_id = $2 FOR UPDATE",
    )
    .bind(p.tenant_id)
    .bind(p.router_id)
    .fetch_one(&mut *tx)
    .await?;
    if row.0 == Some(p.observation_id) {
        return Ok(false);
    }
    let tracker = Tracker {
        bad_kind: row.1.as_deref().and_then(Kind::from_key),
        bad_count: row.2,
        first_bad_at: row.3,
        good_count: row.4,
    };
    let class = classify(&p.result, p.cpu_percent, p.memory_percent);
    let (next, action) = step(tracker, class, p.captured_at);
    sqlx::query(
        "UPDATE isp.network_incident_tracker SET last_observation_id = $3, bad_kind = $4, \
             bad_count = $5, first_bad_at = $6, good_count = $7, updated_at = now() \
          WHERE tenant_id = $1 AND router_id = $2",
    )
    .bind(p.tenant_id)
    .bind(p.router_id)
    .bind(p.observation_id)
    .bind(next.bad_kind.map(Kind::key))
    .bind(next.bad_count)
    .bind(next.first_bad_at)
    .bind(next.good_count)
    .execute(&mut *tx)
    .await?;
    match action {
        Action::None => {}
        Action::Bad(kind, due) => {
            sqlx::query(
                "UPDATE isp.network_incidents SET last_seen_at = now(), observations = observations + 1 \
                  WHERE tenant_id = $1 AND router_id = $2 AND kind = $3 AND state = 'open'",
            )
            .bind(p.tenant_id)
            .bind(p.router_id)
            .bind(kind.key())
            .execute(&mut *tx)
            .await?;
            if due {
                open(&mut tx, p, kind).await?;
            }
        }
        Action::Resolve => resolve(&mut tx, p).await?,
    }
    tx.commit().await?;
    Ok(true)
}

async fn open(conn: &mut PgConnection, p: &Pending, kind: Kind) -> ApiResult<()> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO isp.network_incidents (tenant_id, router_id, kind, observations) \
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(p.tenant_id)
    .bind(p.router_id)
    .bind(kind.key())
    .bind(OPEN_AFTER)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(id) = id else {
        return Ok(()); // already open
    };
    audit::record(
        conn,
        &AuditEvent::new("network.incident.opened", Outcome::Success)
            .tenant(p.tenant_id)
            .target("network_incident", id)
            .details(json!({ "kind": kind.key() })),
    )
    .await?;
    let automatic: bool = sqlx::query_scalar(
        "SELECT coalesce((SELECT incident_tickets FROM isp.ticket_sla_settings WHERE tenant_id = $1), true)",
    )
    .bind(p.tenant_id)
    .fetch_one(&mut *conn)
    .await?;
    if automatic {
        open_ticket(conn, p.tenant_id, id, None).await?;
    }
    if kind == Kind::Unreachable {
        text_support(conn, p, id, "down").await?;
    }
    Ok(())
}

async fn resolve(conn: &mut PgConnection, p: &Pending) -> ApiResult<()> {
    let resolved: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
        "UPDATE isp.network_incidents SET state = 'resolved', resolved_at = now(), last_seen_at = now() \
          WHERE tenant_id = $1 AND router_id = $2 AND state = 'open' RETURNING id, ticket_id, kind",
    )
    .bind(p.tenant_id)
    .bind(p.router_id)
    .fetch_all(&mut *conn)
    .await?;
    for (id, ticket, incident_kind) in resolved {
        if incident_kind == "unreachable" {
            text_support(conn, p, id, "up").await?;
        }
        if let Some(ticket) = ticket {
            // Only a note; staff close the ticket. A closed ticket is left alone.
            sqlx::query(
                "INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, visibility, body) \
                 SELECT $1, $2, 'system', 'public', \
                        'Router checks have been healthy again, so the incident is resolved. Close this ticket when you are satisfied.' \
                  WHERE EXISTS (SELECT 1 FROM isp.tickets WHERE tenant_id = $1 AND id = $2 \
                                AND source = 'system' AND status <> 'closed')",
            )
            .bind(p.tenant_id)
            .bind(ticket)
            .execute(&mut *conn)
            .await?;
        }
        audit::record(
            conn,
            &AuditEvent::new("network.incident.resolved", Outcome::Success)
                .tenant(p.tenant_id)
                .target("network_incident", id),
        )
        .await?;
    }
    Ok(())
}

/// Opens one support ticket for an incident and links it. `actor` is the staff
/// member who asked; `None` is the worker's automatic ticket. Returns the ticket
/// id, or `None` when no Connection category exists or a ticket is already linked.
pub async fn open_ticket(
    conn: &mut PgConnection,
    tenant: Uuid,
    incident: Uuid,
    actor: Option<Uuid>,
) -> ApiResult<Option<Uuid>> {
    let info: Option<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT i.router_id, r.name, i.kind, i.ticket_id FROM isp.network_incidents i \
           JOIN isp.routers r ON (r.tenant_id, r.id) = (i.tenant_id, i.router_id) \
          WHERE i.tenant_id = $1 AND i.id = $2 FOR UPDATE OF i",
    )
    .bind(tenant)
    .bind(incident)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((router, name, kind, existing)) = info else {
        return Err(ApiError::NotFound);
    };
    if existing.is_some() {
        return Ok(None);
    }
    let kind =
        Kind::from_key(&kind).ok_or_else(|| ApiError::Internal("bad incident kind".into()))?;
    sqlx::query("SELECT isp.seed_ticket_categories()")
        .execute(&mut *conn)
        .await?;
    let category: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.ticket_categories WHERE tenant_id = $1 AND name = 'Connection' AND active",
    )
    .bind(tenant)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(category) = category else {
        return Ok(None);
    };
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let subject = format!("Router incident: {name} is {}", kind.phrase());
    let message = format!(
        "The router {name} has been {} in its recent checks. Open Routers to see its latest status. {}",
        kind.phrase(),
        if actor.is_some() {
            "This ticket was opened from the incident."
        } else {
            "This ticket was opened automatically."
        }
    );
    let number: i64 = sqlx::query_scalar("SELECT isp.next_ticket_number()")
        .fetch_one(&mut *conn)
        .await?;
    let priority = if kind == Kind::Unreachable {
        "high"
    } else {
        "normal"
    };
    let ticket: Uuid = sqlx::query_scalar(
        "INSERT INTO isp.tickets (tenant_id, number, subject, priority, category_id, source, router_id, created_by_user_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
    )
    .bind(tenant)
    .bind(number)
    .bind(&subject)
    .bind(priority)
    .bind(category)
    .bind(if actor.is_some() { "staff" } else { "system" })
    .bind(router)
    .bind(actor)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO isp.ticket_messages (tenant_id, ticket_id, author_kind, author_user_id, visibility, body) \
         VALUES ($1, $2, $3, $4, 'public', $5)",
    )
    .bind(tenant)
    .bind(ticket)
    .bind(if actor.is_some() { "staff" } else { "system" })
    .bind(actor)
    .bind(&message)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO isp.ticket_events (tenant_id, ticket_id, kind, actor_user_id) VALUES ($1, $2, 'created', $3)",
    )
    .bind(tenant)
    .bind(ticket)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE isp.network_incidents SET ticket_id = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(incident)
        .bind(ticket)
        .execute(&mut *conn)
        .await?;
    let mut event = AuditEvent::new("network.incident.ticket", Outcome::Success)
        .tenant(tenant)
        .target("network_incident", incident)
        .details(json!({ "ticket_id": ticket, "automatic": actor.is_none() }));
    if let Some(actor) = actor {
        event = event.actor(actor);
    }
    audit::record(conn, &event).await?;
    Ok(Some(ticket))
}

/// One text to the ISP's support line when a site stops answering and when it is back. The line is
/// the ticket escalation number; nothing is queued unless the ISP has SMS on and a number set. The
/// text names the router, never a credential, and the notice table's key drops repeats.
async fn text_support(
    conn: &mut PgConnection,
    p: &Pending,
    incident: Uuid,
    state: &str,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO isp.sms_notices (tenant_id, kind, event_ref, phone, body) \
         SELECT $1::uuid, 'network_alert', 'incident:' || $2::text || ':' || $4::text, \
                s.escalation_phone, \
                CASE WHEN $4 = 'down' \
                     THEN 'Stemic: site ' || left(r.name, 40) || ' is not answering. Customers there may be offline.' \
                     ELSE 'Stemic: site ' || left(r.name, 40) || ' is back online.' END \
           FROM isp.ticket_sla_settings s \
           JOIN isp.sms_settings st ON st.tenant_id = s.tenant_id AND st.enabled \
           JOIN isp.routers r ON r.tenant_id = s.tenant_id AND r.id = $3 \
          WHERE s.tenant_id = $1 AND s.escalation_phone IS NOT NULL \
         ON CONFLICT (tenant_id, kind, event_ref) DO NOTHING",
    )
    .bind(p.tenant_id)
    .bind(incident)
    .bind(p.router_id)
    .bind(state)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minutes: i64) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH + Duration::minutes(minutes)
    }

    #[test]
    fn classes_follow_the_result_and_the_85_percent_line() {
        assert_eq!(classify("ok", Some(10), Some(20)), Class::Good);
        assert_eq!(
            classify("ok", Some(85), Some(20)),
            Class::Bad(Kind::Overloaded)
        );
        assert_eq!(
            classify("ok", Some(10), Some(90)),
            Class::Bad(Kind::Overloaded)
        );
        assert_eq!(
            classify("timeout", None, None),
            Class::Bad(Kind::Unreachable)
        );
        assert_eq!(
            classify("unavailable", None, None),
            Class::Bad(Kind::Unreachable)
        );
        assert_eq!(classify("tls", None, None), Class::Bad(Kind::Degraded));
        assert_eq!(
            classify("authentication", None, None),
            Class::Bad(Kind::Degraded)
        );
        assert_eq!(
            classify("invalid_reply", None, None),
            Class::Bad(Kind::Degraded)
        );
        assert_eq!(classify("blocked", None, None), Class::Skip);
    }

    #[test]
    fn opens_only_after_three_bad_reads_spanning_five_minutes() {
        let bad = Class::Bad(Kind::Unreachable);
        let (t, a) = step(Tracker::default(), bad, at(0));
        assert_eq!(a, Action::Bad(Kind::Unreachable, false));
        let (t, a) = step(t, bad, at(2));
        assert_eq!(a, Action::Bad(Kind::Unreachable, false));
        // Three reads but only four minutes: not yet.
        let (t, a) = step(t, bad, at(4));
        assert_eq!(a, Action::Bad(Kind::Unreachable, false));
        let (_, a) = step(t, bad, at(5));
        assert_eq!(a, Action::Bad(Kind::Unreachable, true));
    }

    #[test]
    fn a_change_of_kind_restarts_the_count_and_skips_change_nothing() {
        let (t, _) = step(Tracker::default(), Class::Bad(Kind::Unreachable), at(0));
        let (t, _) = step(t, Class::Bad(Kind::Unreachable), at(3));
        let (same, a) = step(t, Class::Skip, at(4));
        assert_eq!((same, a), (t, Action::None));
        let (t, a) = step(t, Class::Bad(Kind::Degraded), at(6));
        assert_eq!(t.bad_count, 1);
        assert_eq!(a, Action::Bad(Kind::Degraded, false));
    }

    #[test]
    fn two_good_reads_resolve_and_one_does_not() {
        let (t, _) = step(Tracker::default(), Class::Bad(Kind::Unreachable), at(0));
        let (t, a) = step(t, Class::Good, at(1));
        assert_eq!(a, Action::None);
        assert_eq!(t.bad_count, 0);
        let (t, a) = step(t, Class::Good, at(2));
        assert_eq!(a, Action::Resolve);
        // A bad read in between starts the good count over.
        let (t, _) = step(t, Class::Bad(Kind::Overloaded), at(3));
        assert_eq!(t.good_count, 0);
    }
}
