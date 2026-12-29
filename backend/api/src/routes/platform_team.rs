//! The platform team roster: shifts, leave and the weekly on-call plan of our own support staff.
//! This is for the platform operator's team, never for an ISP or its customers. Everyone on the
//! platform team can look (they hold `platform.tenants.read`); changing it needs `platform.staff.manage`.

use axum::extract::{Path, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::auth::{AuthContext, ClientMeta, PlatformPermission};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const BUSINESS_TZ: &str = "Africa/Nairobi";

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Member {
    pub user_id: Uuid,
    pub name: String,
    pub shift: String,
    pub title: String,
    /// leave, off_today, available or off_shift.
    pub status: String,
    pub leave_until: Option<String>,
    pub leave_note: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Day {
    pub day_of_week: i32,
    pub off_user_id: Option<Uuid>,
    pub forward_to_user_id: Option<Uuid>,
    pub cover_user_id: Option<Uuid>,
    pub notes: String,
}

#[derive(Serialize)]
pub struct Team {
    /// 0 = Sunday, in Nairobi.
    pub today: i32,
    pub members: Vec<Member>,
    pub schedule: Vec<Day>,
}

const MEMBERS_SQL: &str = "\
WITH t AS (SELECT (now() AT TIME ZONE $1)::date AS today, \
                  (now() AT TIME ZONE $1)::time AS clock, \
                  extract(dow FROM (now() AT TIME ZONE $1))::int AS dow) \
SELECT u.id AS user_id, \
       coalesce(nullif(u.display_name, ''), u.username, u.email, 'Staff') AS name, \
       coalesce(s.shift, 'day') AS shift, coalesce(s.title, '') AS title, \
       CASE \
         WHEN l.id IS NOT NULL THEN 'leave' \
         WHEN o.day_of_week IS NOT NULL THEN 'off_today' \
         WHEN (coalesce(s.shift, 'day') = 'day' AND t.clock >= time '08:00' AND t.clock < time '19:00') \
           OR (s.shift = 'night' AND t.clock >= time '15:00' AND t.clock < time '23:00') THEN 'available' \
         ELSE 'off_shift' END AS status, \
       to_char(l.ends_on, 'YYYY-MM-DD') AS leave_until, \
       l.note AS leave_note \
  FROM isp.users u \
  CROSS JOIN t \
  LEFT JOIN isp.platform_shifts s ON s.user_id = u.id \
  LEFT JOIN LATERAL (SELECT x.id, x.ends_on, x.note FROM isp.platform_leave x \
                      WHERE x.user_id = u.id AND x.cancelled_at IS NULL AND x.starts_on <= t.today \
                        AND (x.ends_on IS NULL OR x.ends_on >= t.today) \
                      ORDER BY x.starts_on DESC LIMIT 1) l ON true \
  LEFT JOIN isp.platform_oncall_days o ON o.day_of_week = t.dow AND o.off_user_id = u.id \
 WHERE u.is_platform_staff AND u.status = 'active' \
 ORDER BY name, u.id \
 LIMIT 200";

async fn load(tx: &mut sqlx::PgConnection) -> ApiResult<Team> {
    let members = sqlx::query_as::<_, Member>(MEMBERS_SQL)
        .bind(BUSINESS_TZ)
        .fetch_all(&mut *tx)
        .await?;
    let schedule = sqlx::query_as::<_, Day>(
        "SELECT d.n AS day_of_week, o.off_user_id, o.forward_to_user_id, o.cover_user_id, \
                coalesce(o.notes, '') AS notes \
           FROM generate_series(0, 6) AS d(n) \
           LEFT JOIN isp.platform_oncall_days o ON o.day_of_week = d.n \
          ORDER BY d.n",
    )
    .fetch_all(&mut *tx)
    .await?;
    let today: i32 = sqlx::query_scalar("SELECT extract(dow FROM (now() AT TIME ZONE $1))::int")
        .bind(BUSINESS_TZ)
        .fetch_one(&mut *tx)
        .await?;
    Ok(Team {
        today,
        members,
        schedule,
    })
}

pub async fn get_team(State(state): State<AppState>, ctx: AuthContext) -> ApiResult<Json<Team>> {
    ctx.require_platform(PlatformPermission::TenantsRead)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    let team = load(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(team))
}

async fn require_member(tx: &mut sqlx::PgConnection, user_id: Uuid) -> ApiResult<()> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM isp.users WHERE id = $1 AND is_platform_staff AND status = 'active'",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    found.map(|_| ()).ok_or(ApiError::NotFound)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberUpdate {
    pub shift: String,
    #[serde(default)]
    pub title: String,
}

pub async fn update_member(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(user_id): Path<Uuid>,
    Json(request): Json<MemberUpdate>,
) -> ApiResult<Json<Team>> {
    ctx.require_platform(PlatformPermission::StaffManage)?;
    if !matches!(request.shift.as_str(), "day" | "night") {
        return Err(bad("shift is day or night"));
    }
    let title = request.title.trim();
    if title.chars().count() > 60 {
        return Err(bad("the title is at most 60 characters"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    require_member(&mut tx, user_id).await?;
    sqlx::query(
        "INSERT INTO isp.platform_shifts (user_id, shift, title) VALUES ($1, $2, $3) \
         ON CONFLICT (user_id) DO UPDATE SET shift = EXCLUDED.shift, title = EXCLUDED.title, updated_at = now()",
    )
    .bind(user_id)
    .bind(&request.shift)
    .bind(title)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.team_member_update", Outcome::Success)
            .actor(ctx.user_id)
            .target("user", user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "shift": request.shift })),
    )
    .await?;
    let team = load(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(team))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaveRequest {
    /// Last day of leave, `YYYY-MM-DD`; empty for until it is ended.
    pub until: Option<String>,
    #[serde(default)]
    pub note: String,
}

pub async fn start_leave(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(user_id): Path<Uuid>,
    Json(request): Json<LeaveRequest>,
) -> ApiResult<Json<Team>> {
    ctx.require_platform(PlatformPermission::StaffManage)?;
    let note = request.note.trim();
    if note.chars().count() > 120 {
        return Err(bad("the note is at most 120 characters"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    require_member(&mut tx, user_id).await?;
    let today: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE $1)::date, 'YYYY-MM-DD')")
            .bind(BUSINESS_TZ)
            .fetch_one(&mut *tx)
            .await?;
    if let Some(until) = request.until.as_deref().filter(|u| !u.is_empty()) {
        let valid: Option<bool> = sqlx::query_scalar(
            "SELECT CASE WHEN $1 ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' THEN $1::date >= $2::date END",
        )
        .bind(until)
        .bind(&today)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| bad("dates look like 2026-01-31"))?;
        if valid != Some(true) {
            return Err(bad("choose today or a later day"));
        }
    }
    // One open leave at a time: starting again replaces it.
    sqlx::query(
        "UPDATE isp.platform_leave SET cancelled_at = now() WHERE user_id = $1 AND cancelled_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO isp.platform_leave (user_id, starts_on, ends_on, note, created_by) \
         VALUES ($1, $2::date, NULLIF($3, '')::date, $4, $5)",
    )
    .bind(user_id)
    .bind(&today)
    .bind(request.until.as_deref().unwrap_or(""))
    .bind(note)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.team_leave_start", Outcome::Success)
            .actor(ctx.user_id)
            .target("user", user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "has_end": request.until.as_deref().is_some_and(|u| !u.is_empty()) })),
    )
    .await?;
    let team = load(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(team))
}

pub async fn end_leave(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(user_id): Path<Uuid>,
) -> ApiResult<Json<Team>> {
    ctx.require_platform(PlatformPermission::StaffManage)?;
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    require_member(&mut tx, user_id).await?;
    sqlx::query(
        "UPDATE isp.platform_leave SET cancelled_at = now() WHERE user_id = $1 AND cancelled_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.team_leave_end", Outcome::Success)
            .actor(ctx.user_id)
            .target("user", user_id)
            .ip(meta.ip.as_deref()),
    )
    .await?;
    let team = load(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(team))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DayUpdate {
    pub off_user_id: Option<Uuid>,
    pub forward_to_user_id: Option<Uuid>,
    pub cover_user_id: Option<Uuid>,
    #[serde(default)]
    pub notes: String,
}

pub async fn update_day(
    State(state): State<AppState>,
    meta: ClientMeta,
    ctx: AuthContext,
    Path(day): Path<i32>,
    Json(request): Json<DayUpdate>,
) -> ApiResult<Json<Team>> {
    ctx.require_platform(PlatformPermission::StaffManage)?;
    if !(0..=6).contains(&day) {
        return Err(bad("the day is 0 (Sunday) to 6 (Saturday)"));
    }
    let notes = request.notes.trim();
    if notes.chars().count() > 120 {
        return Err(bad("the note is at most 120 characters"));
    }
    let mut tx = db::begin_scoped(&state.pool, &ctx.platform_scope()).await?;
    for id in [
        request.off_user_id,
        request.forward_to_user_id,
        request.cover_user_id,
    ]
    .into_iter()
    .flatten()
    {
        require_member(&mut tx, id).await?;
    }
    if request.off_user_id.is_some() && request.off_user_id == request.forward_to_user_id {
        return Err(bad("calls cannot be forwarded to the person who is off"));
    }
    sqlx::query(
        "INSERT INTO isp.platform_oncall_days (day_of_week, off_user_id, forward_to_user_id, cover_user_id, notes, updated_by) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (day_of_week) DO UPDATE SET off_user_id = EXCLUDED.off_user_id, \
           forward_to_user_id = EXCLUDED.forward_to_user_id, cover_user_id = EXCLUDED.cover_user_id, \
           notes = EXCLUDED.notes, updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(day)
    .bind(request.off_user_id)
    .bind(request.forward_to_user_id)
    .bind(request.cover_user_id)
    .bind(notes)
    .bind(ctx.user_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("platform.team_schedule_update", Outcome::Success)
            .actor(ctx.user_id)
            .ip(meta.ip.as_deref())
            .details(json!({ "day_of_week": day })),
    )
    .await?;
    let team = load(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(team))
}
