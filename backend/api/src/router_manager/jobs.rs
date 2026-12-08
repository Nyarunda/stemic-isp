//! Scheduled read harness. Explicit mock targets only; the executable does
//! not construct or run this scheduler. No arbitrary transport or commands.

use std::collections::BTreeMap;

use tokio::task::JoinSet;

use super::adaptive;
use super::*;
use crate::db::Scope;

const MAX_TARGETS: usize = 1000;
const PER_TENANT: usize = 100;
const MAX_ATTEMPTS: i32 = 5;

fn scope(tenant: Uuid) -> Scope {
    Scope {
        tenant_id: Some(tenant),
        system_worker: true,
        ..Scope::default()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub published: usize,
    pub discarded: usize,
    pub skipped: usize,
    pub failed: usize,
    pub attempted_tenants: usize,
    pub low_resource: bool,
    /// Completed traversals of the configured tenant list, not device reads.
    pub rotation: u64,
    pub configured_tenants: usize,
    pub configured_targets: usize,
    pub next_tenant_offset: usize,
}

pub struct Scheduler {
    state: AppState,
    targets: Vec<(Uuid, Vec<MockTarget>)>,
    cursor: usize,
    rotation: u64,
    target_count: usize,
    worker: Uuid,
    force_low_resource: bool,
}

impl Scheduler {
    /// A bounded, explicitly supplied synthetic target set. No inventory
    /// discovery and no use of registered management addresses.
    pub fn new(state: AppState, targets: Vec<MockTarget>) -> ApiResult<Self> {
        if targets.len() > MAX_TARGETS {
            return Err(ApiError::Unavailable);
        }
        let target_count = targets.len();
        let mut grouped: BTreeMap<Uuid, Vec<MockTarget>> = BTreeMap::new();
        for target in targets {
            let group = grouped.entry(target.tenant).or_default();
            if group.len() >= PER_TENANT || group.iter().any(|item| item.router == target.router) {
                return Err(ApiError::Conflict("invalid mock target set".into()));
            }
            group.push(target);
        }
        Ok(Self {
            state,
            targets: grouped.into_iter().collect(),
            cursor: 0,
            rotation: 0,
            target_count,
            worker: Uuid::new_v4(),
            force_low_resource: false,
        })
    }

    /// Idempotent explicit enrollment; never called by the API executable.
    pub async fn enroll(&self) -> ApiResult<()> {
        for (tenant, targets) in &self.targets {
            for target in targets {
                let mut tx = db::begin_scoped(&self.state.pool, &scope(*tenant)).await?;
                short_transaction(&mut tx).await?;
                let status: String = sqlx::query_scalar("SELECT isp.router_job_enroll($1)")
                    .bind(target.router)
                    .fetch_one(&mut *tx)
                    .await?;
                match status.as_str() {
                    "enrolled" | "existing" | "archived" => tx.commit().await?,
                    "missing" => return Err(ApiError::NotFound),
                    _ => return Err(ApiError::Unavailable),
                }
            }
        }
        Ok(())
    }

    /// Explicit mock harness override; not an API or production setting.
    pub fn set_low_resource(&mut self, enabled: bool) {
        self.force_low_resource = enabled;
    }

    /// One bounded round-robin turn, preserving local headroom for manual
    /// reads. The shared database lease still limits all reads globally.
    /// JoinSet aborts children if the harness is cancelled.
    pub async fn tick(&mut self) -> TickReport {
        let pool = &self.state.pool;
        let busy = (pool.size() as usize).saturating_sub(pool.num_idle());
        let (budget, low_resource) = adaptive::admission(
            self.force_low_resource,
            self.state.router_read_slots.available_permits(),
            pool.options().get_max_connections() as usize,
            busy,
        );
        let count = self.targets.len().min(budget);
        let mut report = TickReport {
            attempted_tenants: count,
            low_resource,
            configured_tenants: self.targets.len(),
            configured_targets: self.target_count,
            ..TickReport::default()
        };
        let mut tasks = JoinSet::new();
        for _ in 0..count {
            let (tenant, targets) = self.targets[self.cursor].clone();
            self.cursor = (self.cursor + 1) % self.targets.len();
            if self.cursor == 0 {
                self.rotation = self.rotation.saturating_add(1);
            }
            let state = self.state.clone();
            let worker = self.worker;
            tasks.spawn(
                async move { process(&state, tenant, &targets, worker, low_resource).await },
            );
        }
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(Some(true))) => report.published += 1,
                Ok(Ok(Some(false))) => report.discarded += 1,
                Ok(Ok(None)) => report.skipped += 1,
                _ => report.failed += 1,
            }
        }
        report.rotation = self.rotation;
        report.next_tenant_offset = self.cursor;
        report
    }

    /// Explicit lab runner; dropping the future cancels in-flight reads.
    /// No sleeps with a held SQL connection or read slot.
    pub async fn run(&mut self) {
        let mut timer = tokio::time::interval(StdDuration::from_secs(5));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if self.tick().await.failed > 0 {
                tracing::warn!("mock router scheduler tick failed");
            }
        }
    }
}

#[derive(sqlx::FromRow)]
struct Candidate {
    router_id: Uuid,
    revision: i64,
    tls_fingerprint: String,
    attempt_count: i32,
}

struct Work {
    router: Uuid,
    revision: i64,
    pin: String,
    claim: Uuid,
    captured: OffsetDateTime,
    deadline: Instant,
    attempt: i32,
    previous: Option<ReadObservation>,
    low_resource: bool,
}

struct ClaimedRead {
    work: Work,
    prepared: Result<PreparedRead, ReadFailure>,
}

async fn tenant_lock(conn: &mut PgConnection, tenant: Uuid) -> ApiResult<bool> {
    // Same short tenant lock as edits and manual reads; never across I/O.
    let locked =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 1937011369))")
            .bind(tenant.to_string())
            .fetch_one(conn)
            .await?;
    Ok(locked)
}

async fn active(conn: &mut PgConnection, tenant: Uuid) -> ApiResult<bool> {
    let active = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM isp.tenants WHERE id=$1 AND status='active')",
    )
    .bind(tenant)
    .fetch_one(conn)
    .await?;
    Ok(active)
}

async fn maintenance(conn: &mut PgConnection, tenant: Uuid) -> ApiResult<()> {
    // Expired leases are terminal or retryable; no immediate replay.
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE isp.router_jobs SET state=CASE WHEN attempt_count>=5 OR retry_deadline<=now() \
         THEN 'terminal' ELSE 'retry_wait' END, last_result='lease_expired', \
         due_at=now()+(CASE WHEN attempt_count<=1 THEN 149 WHEN attempt_count=2 THEN 240 ELSE 270 END \
         +get_byte(uuid_send(claim_id),0)%30)*interval '1 second', updated_at=now(), \
         claim_id=NULL,worker_id=NULL,lease_until=NULL \
         WHERE tenant_id=$1 AND state='leased' AND lease_until<=clock_timestamp() RETURNING router_id",
    )
    .bind(tenant)
    .fetch_all(&mut *conn)
    .await?;
    for router in expired {
        audit::record(
            &mut *conn,
            &AuditEvent::new("routers.job_expired", Outcome::Failure)
                .tenant(tenant)
                .target("router", router),
        )
        .await?;
    }
    // Do not pretend a still-leased retired job has drained. Completion or
    // expiry removes its claim. Retired devices cannot be claimed again.
    let retired: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE isp.router_jobs j SET state='cancelled',last_result='retired',updated_at=now() \
         FROM isp.routers r WHERE j.tenant_id=$1 AND r.tenant_id=j.tenant_id AND r.id=j.router_id \
         AND r.retired_at IS NOT NULL AND j.state NOT IN ('leased','cancelled') RETURNING j.router_id",
    )
    .bind(tenant)
    .fetch_all(&mut *conn)
    .await?;
    for router in retired {
        audit::record(
            &mut *conn,
            &AuditEvent::new("routers.job_retired", Outcome::Success)
                .tenant(tenant)
                .target("router", router),
        )
        .await?;
    }
    // A new revision may recover a terminal trust/credential failure.
    // The shared manual observation cooldown still applies before I/O.
    sqlx::query(
        "UPDATE isp.router_jobs j SET state='queued',router_revision=r.revision, \
         trust_revision=r.revision,attempt_count=0,due_at=now(),updated_at=now(), \
         retry_deadline=now()+interval '24 hours',last_result='revision_changed' \
         FROM isp.routers r WHERE j.tenant_id=$1 AND r.tenant_id=j.tenant_id AND r.id=j.router_id \
         AND r.retired_at IS NULL AND j.state NOT IN ('leased','cancelled') AND j.router_revision<>r.revision",
    )
    .bind(tenant)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE isp.router_jobs SET state='terminal',updated_at=now() \
         WHERE tenant_id=$1 AND state IN ('queued','retry_wait') AND retry_deadline<=now()",
    )
    .bind(tenant)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn begin(
    state: &AppState,
    tenant: Uuid,
    targets: &[MockTarget],
    worker: Uuid,
    low_resource: bool,
) -> ApiResult<Option<ClaimedRead>> {
    let mut tx = db::begin_scoped(&state.pool, &scope(tenant)).await?;
    short_transaction(&mut tx).await?;
    if !tenant_lock(&mut tx, tenant).await? || !active(&mut tx, tenant).await? {
        return Ok(None);
    }
    maintenance(&mut tx, tenant).await?;
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM isp.router_jobs WHERE tenant_id=$1 AND state='leased')",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await?;
    if busy {
        tx.commit().await?;
        return Ok(None);
    }
    let ids: Vec<Uuid> = targets.iter().map(|target| target.router).collect();
    let candidates = sqlx::query_as::<_, Candidate>(
        "SELECT j.router_id,r.revision,r.tls_fingerprint,j.attempt_count \
         FROM isp.router_jobs j JOIN isp.routers r ON (r.tenant_id,r.id)=(j.tenant_id,j.router_id) \
         WHERE j.tenant_id=$1 AND j.router_id=ANY($2) AND j.state IN ('queued','retry_wait') \
         AND j.due_at<=clock_timestamp() AND j.attempt_count<5 AND r.retired_at IS NULL \
         ORDER BY j.due_at,j.router_id LIMIT 8 FOR UPDATE OF j,r SKIP LOCKED",
    )
    .bind(tenant)
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    for candidate in candidates {
        let router = candidate.router_id;
        let now: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let mut prior_sample = None;
        if let Some(previous) = latest(&mut tx, tenant, router).await? {
            let attempt = previous.attempt;
            let due = attempt.captured_at + retry_delay(attempt.observation_id, attempt.complete);
            if now < due {
                sqlx::query(
                    "UPDATE isp.router_jobs SET due_at=$3 WHERE tenant_id=$1 AND router_id=$2",
                )
                .bind(tenant)
                .bind(router)
                .bind(due)
                .execute(&mut *tx)
                .await?;
                continue;
            }
            // Compare only a recent complete current-revision attempt.
            // Failed latest attempts must not borrow stability from last good.
            if attempt.complete
                && attempt.current_sample
                && attempt.captured_at <= now
                && attempt.captured_at + Duration::minutes(10) >= now
            {
                prior_sample = sample_from_attempt(&attempt);
            }
        }
        let claim_id = Uuid::new_v4();
        let deadline = Instant::now() + StdDuration::from_secs(30);
        match claim(&mut tx, router, claim_id).await {
            Ok(()) => {}
            Err(ApiError::RateLimited) => continue,
            Err(ApiError::Unavailable) => break,
            Err(error) => return Err(error),
        }
        let target = targets
            .iter()
            .find(|target| target.router == router)
            .ok_or(ApiError::NotFound)?;
        let mut mock_state = state.clone();
        mock_state.router_mock = Some(target.clone());
        let prepared = prepare_read(
            &mock_state,
            &mut tx,
            tenant,
            router,
            &candidate.tls_fingerprint,
        )
        .await;
        sqlx::query(
            "UPDATE isp.router_jobs SET state='leased',attempt_count=attempt_count+1, \
             claim_id=$3,worker_id=$4,lease_until=$5::timestamptz+interval '45 seconds',updated_at=now() \
             WHERE tenant_id=$1 AND router_id=$2",
        )
        .bind(tenant)
        .bind(router)
        .bind(claim_id)
        .bind(worker)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("routers.job_claim", Outcome::Success)
                .tenant(tenant)
                .target("router", router),
        )
        .await?;
        tx.commit().await?;
        return Ok(Some(ClaimedRead {
            work: Work {
                router,
                revision: candidate.revision,
                pin: candidate.tls_fingerprint,
                claim: claim_id,
                captured: now,
                deadline,
                attempt: candidate.attempt_count + 1,
                previous: prior_sample,
                low_resource,
            },
            prepared,
        }));
    }
    tx.commit().await?;
    Ok(None)
}

fn sample_from_attempt(attempt: &Observation) -> Option<ReadObservation> {
    Some(ReadObservation {
        cpu_percent: attempt.cpu_percent?,
        memory_percent: attempt.memory_percent?,
        version_major: attempt.version_major?,
        version_minor: attempt.version_minor?,
        version_patch: attempt.version_patch?,
        interface_count: attempt.interface_count?,
        package_count: attempt.package_count?,
    })
}

async fn process(
    state: &AppState,
    tenant: Uuid,
    targets: &[MockTarget],
    worker: Uuid,
    low_resource: bool,
) -> ApiResult<Option<bool>> {
    let Ok(_permit) = state.router_read_slots.try_acquire() else {
        return Ok(None);
    };
    let Some(ClaimedRead { work, prepared }) =
        begin(state, tenant, targets, worker, low_resource).await?
    else {
        return Ok(None);
    };
    // Phase B: no SQL connection or transaction.
    let result = read(prepared, work.deadline).await;
    let finished = finish(state, tenant, &work, worker, result).await;
    if !matches!(&finished, Ok(Some(true))) && abandon(state, tenant, &work, worker).await.is_err()
    {
        tracing::warn!("mock router job cleanup failed; lease will expire");
    }
    finished
}

async fn finish(
    state: &AppState,
    tenant: Uuid,
    work: &Work,
    worker: Uuid,
    result: Result<ReadObservation, ReadFailure>,
) -> ApiResult<Option<bool>> {
    let mut tx = db::begin_scoped(&state.pool, &scope(tenant)).await?;
    short_transaction(&mut tx).await?;
    if !tenant_lock(&mut tx, tenant).await? {
        tx.rollback().await?;
        return Ok(Some(false));
    }
    let current: Option<(i64, String)> = sqlx::query_as(
        "SELECT revision,tls_fingerprint FROM isp.routers WHERE tenant_id=$1 AND id=$2 \
         AND retired_at IS NULL FOR UPDATE NOWAIT",
    )
    .bind(tenant)
    .bind(work.router)
    .fetch_optional(&mut *tx)
    .await?;
    let job_live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM isp.router_jobs WHERE tenant_id=$1 AND router_id=$2 \
         AND state='leased' AND claim_id=$3 AND worker_id=$4 AND lease_until>clock_timestamp())",
    )
    .bind(tenant)
    .bind(work.router)
    .bind(work.claim)
    .bind(worker)
    .fetch_one(&mut *tx)
    .await?;
    let owned: bool = sqlx::query_scalar("SELECT isp.router_read_finish($1,$2)")
        .bind(work.router)
        .bind(work.claim)
        .fetch_one(&mut *tx)
        .await?;
    if !job_live || !owned {
        // No publication and no update to a successor's job.
        tx.rollback().await?;
        return Ok(Some(false));
    }
    let valid = active(&mut tx, tenant).await?
        && current
            .as_ref()
            .is_some_and(|(revision, pin)| *revision == work.revision && pin == &work.pin);
    let code = if valid {
        result.as_ref().err().map_or("ok", |failure| failure.code())
    } else {
        "discarded"
    };
    if valid {
        publish(
            &mut tx,
            tenant,
            work.router,
            work.revision,
            work.captured,
            result,
            result
                .ok()
                .and_then(|value| adaptive::slow_reason(value, work.low_resource)),
        )
        .await?;
    }
    let complete = valid && result.is_ok();
    let terminal = !valid
        || result
            .as_ref()
            .err()
            .is_some_and(|failure| adaptive::permanent_failure(*failure))
        || work.attempt >= MAX_ATTEMPTS;
    let next = if complete {
        "queued"
    } else if terminal {
        "terminal"
    } else {
        "retry_wait"
    };
    // The manual cooldown uses the actual observation ID. Schedule no
    // earlier than its maximum, so a tick need not spin on the cooldown.
    let seconds = match result {
        Ok(value) if complete => {
            adaptive::success_seconds(value, work.previous, work.low_resource, work.claim)
        }
        _ => adaptive::failure_seconds(work.attempt, work.claim, work.low_resource),
    };
    sqlx::query(
        "UPDATE isp.router_jobs SET state=$5,last_result=$6,due_at=clock_timestamp()+$7*interval '1 second', \
         updated_at=now(),attempt_count=CASE WHEN $8 THEN 0 ELSE attempt_count END, \
         retry_deadline=CASE WHEN $8 THEN now()+interval '24 hours' ELSE retry_deadline END, \
         claim_id=NULL,worker_id=NULL,lease_until=NULL \
         WHERE tenant_id=$1 AND router_id=$2 AND claim_id=$3 AND worker_id=$4",
    )
    .bind(tenant)
    .bind(work.router)
    .bind(work.claim)
    .bind(worker)
    .bind(next)
    .bind(code)
    .bind(seconds as f64)
    .bind(complete)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new(
            "routers.job_result",
            if complete {
                Outcome::Success
            } else {
                Outcome::Failure
            },
        )
        .tenant(tenant)
        .target("router", work.router)
        .details(serde_json::json!({"result": code})),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(valid))
}

/// I/O has ended. Abandon only the exact unexpired job/worker claim without
/// taking tenant or router locks. On failure, lease expiry is the fallback.
async fn abandon(state: &AppState, tenant: Uuid, work: &Work, worker: Uuid) -> ApiResult<()> {
    let mut tx = db::begin_scoped(&state.pool, &scope(tenant)).await?;
    short_transaction(&mut tx).await?;
    let delay = adaptive::failure_seconds(work.attempt, work.claim, work.low_resource);
    let changed = sqlx::query(
        "UPDATE isp.router_jobs SET state=CASE WHEN attempt_count>=5 OR retry_deadline<=now() \
         THEN 'terminal' ELSE 'retry_wait' END,last_result='discarded', \
         due_at=clock_timestamp()+$5*interval '1 second',updated_at=now(), \
         claim_id=NULL,worker_id=NULL,lease_until=NULL \
         WHERE tenant_id=$1 AND router_id=$2 AND state='leased' AND claim_id=$3 \
         AND worker_id=$4 AND lease_until>clock_timestamp()",
    )
    .bind(tenant)
    .bind(work.router)
    .bind(work.claim)
    .bind(worker)
    .bind(delay as f64)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 1 {
        let _: bool = sqlx::query_scalar("SELECT isp.router_read_finish($1,$2)")
            .bind(work.router)
            .bind(work.claim)
            .fetch_one(&mut *tx)
            .await?;
        audit::record(
            &mut tx,
            &AuditEvent::new("routers.job_abandoned", Outcome::Failure)
                .tenant(tenant)
                .target("router", work.router)
                .details(serde_json::json!({"result": "discarded"})),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
