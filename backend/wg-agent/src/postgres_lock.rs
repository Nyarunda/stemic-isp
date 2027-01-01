//! Dedicated PostgreSQL session and cancellation-safe dry-run supervision.
//! No pool, reconnect, router dial, kernel operation or executable wiring.

use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection, PgConnection};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::host_lock::{HostFileLease, HostLockError};
use crate::{
    AgentError, DatabaseLease, InterfaceIdentity, Lease, LockBackend, CALL_DEADLINE,
    GATEWAY_LOCK_KEY, HOST_LOCK_NAME,
};

mod credentials;
mod desired_reader;
pub use desired_reader::PgDesiredReader;
pub mod epoch_verifier;

const VERIFY_SQL: &str = r#"
SELECT pg_backend_pid() = $1::int4,
       NOT pg_is_in_recovery(),
       current_setting('transaction_read_only') = 'off',
       (SELECT count(*) FROM pg_catalog.pg_locks
        WHERE locktype = 'advisory' AND granted
          AND pid = $1::int4
          AND database = (SELECT oid FROM pg_catalog.pg_database
                          WHERE datname = current_database())
          AND classid = ($2::int4)::oid AND objid = ($3::int4)::oid
          AND objsubid = 2 AND mode = 'ExclusiveLock') = 1
"#;

fn bound(deadline: Duration) -> Duration {
    deadline.min(CALL_DEADLINE)
}

fn verify_facts(facts: (bool, bool, bool, bool)) -> Result<(), AgentError> {
    let (same_backend, primary, read_write, holds_lock) = facts;
    if !same_backend || !holds_lock {
        return Err(AgentError::LockLost);
    }
    if !primary || !read_write {
        return Err(AgentError::DatabaseNotPrimary);
    }
    Ok(())
}

trait Session: Send + 'static {
    fn verify(&mut self) -> impl Future<Output = Result<(), AgentError>> + Send;
    fn release(self) -> impl Future<Output = Result<(), AgentError>> + Send;
}

struct PgSession {
    connection: PgConnection,
    pid: i32,
}

impl PgSession {
    async fn acquire(options: PgConnectOptions) -> Result<Self, AgentError> {
        let mut connection = options
            .connect()
            .await
            .map_err(|_| AgentError::DatabaseUnavailable)?;
        // The client deadline bounds the complete connect/acquire sequence.
        // lock_timeout is defense in depth; try-advisory-lock never waits.
        for statement in [
            "SET statement_timeout = '4s'",
            "SET lock_timeout = '3s'",
            "SET tcp_keepalives_idle = 30",
            "SET tcp_keepalives_interval = 10",
            "SET tcp_keepalives_count = 3",
        ] {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .map_err(|_| AgentError::DatabaseUnavailable)?;
        }
        let rows = sqlx::query_as::<_, (i32, bool, bool)>(
            "SELECT pg_backend_pid(), NOT pg_is_in_recovery(), \
             current_setting('transaction_read_only') = 'off'",
        )
        .fetch_all(&mut connection)
        .await
        .map_err(|_| AgentError::DatabaseUnavailable)?;
        let [(pid, primary, read_write)] = rows.as_slice() else {
            return Err(AgentError::DatabaseUnavailable);
        };
        if *pid <= 0 || !primary || !read_write {
            return Err(AgentError::DatabaseNotPrimary);
        }
        let (key1, key2) = GATEWAY_LOCK_KEY;
        let acquired =
            sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1::int4, $2::int4)")
                .bind(key1)
                .bind(key2)
                .fetch_all(&mut connection)
                .await
                .map_err(|_| AgentError::DatabaseUnavailable)?;
        match acquired.as_slice() {
            [true] => {}
            [false] => return Err(AgentError::DatabaseBusy),
            _ => return Err(AgentError::DatabaseUnavailable),
        }
        let mut session = Self {
            connection,
            pid: *pid,
        };
        session.verify().await?;
        Ok(session)
    }
}

impl Session for PgSession {
    async fn verify(&mut self) -> Result<(), AgentError> {
        let (key1, key2) = GATEWAY_LOCK_KEY;
        let rows = sqlx::query_as::<_, (bool, bool, bool, bool)>(VERIFY_SQL)
            .bind(self.pid)
            .bind(key1)
            .bind(key2)
            .fetch_all(&mut self.connection)
            .await
            .map_err(|_| AgentError::LockLost)?;
        let [facts] = rows.as_slice() else {
            return Err(AgentError::LockLost);
        };
        verify_facts(*facts)
    }

    async fn release(mut self) -> Result<(), AgentError> {
        // Never attempt to unlock a replacement backend or a standby.
        self.verify().await?;
        let (key1, key2) = GATEWAY_LOCK_KEY;
        let rows = sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock($1::int4, $2::int4)")
            .bind(key1)
            .bind(key2)
            .fetch_all(&mut self.connection)
            .await
            .map_err(|_| AgentError::CleanupUncertain)?;
        if rows.as_slice() != [true] {
            return Err(AgentError::CleanupUncertain);
        }
        self.connection
            .close()
            .await
            .map_err(|_| AgentError::CleanupUncertain)
    }
}

type Reply = oneshot::Sender<Result<(), AgentError>>;

enum Request {
    Verify(Reply),
    Release(Reply),
}

/// The actor owns both the original connection and a strong host-guard
/// reference. Even caller cancellation cannot release the last host
/// descriptor while the task still exists. No detached task on Drop.
async fn actor<S, F, H>(
    connect: F,
    host: Arc<H>,
    ready: Reply,
    mut requests: mpsc::Receiver<Request>,
) where
    S: Session,
    F: Future<Output = Result<S, AgentError>> + Send,
    H: Send + Sync + 'static,
{
    let _host_guard = host;
    let mut session = match connect.await {
        Ok(session) => session,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    while let Some(request) = requests.recv().await {
        match request {
            Request::Verify(reply) => {
                let result = session.verify().await;
                let failed = result.is_err();
                if reply.send(result).is_err() || failed {
                    return;
                }
            }
            Request::Release(reply) => {
                let _ = reply.send(session.release().await);
                return;
            }
        }
    }
}

pub struct PostgresLease {
    requests: mpsc::Sender<Request>,
    task: Option<JoinHandle<()>>,
    stopped: bool,
}

impl PostgresLease {
    async fn start<S, F, H>(
        connect: F,
        host: Arc<H>,
        deadline: Duration,
    ) -> Result<Self, AgentError>
    where
        S: Session,
        F: Future<Output = Result<S, AgentError>> + Send + 'static,
        H: Send + Sync + 'static,
    {
        if deadline.is_zero() {
            return Err(AgentError::Timeout);
        }
        let (requests, receiver) = mpsc::channel(1);
        let (ready, result) = oneshot::channel();
        let task = tokio::spawn(actor(connect, host, ready, receiver));
        let mut lease = Self {
            requests,
            task: Some(task),
            stopped: false,
        };
        let error = match timeout(bound(deadline), result).await {
            Ok(Ok(Ok(()))) => return Ok(lease),
            Ok(Ok(Err(error))) => error,
            Ok(Err(_)) => AgentError::DatabaseUnavailable,
            Err(_) => AgentError::Timeout,
        };
        lease.abort_and_join(CALL_DEADLINE).await?;
        Err(error)
    }

    async fn join(&mut self, deadline: Duration, abort: bool) -> Result<(), AgentError> {
        let Some(task) = self.task.as_mut() else {
            return Ok(());
        };
        if abort {
            task.abort();
        }
        match timeout(bound(deadline), task).await {
            Ok(result) => {
                self.task = None;
                match result {
                    Ok(()) => Ok(()),
                    Err(error) if abort && error.is_cancelled() => Ok(()),
                    Err(_) => Err(AgentError::CleanupUncertain),
                }
            }
            Err(_) => Err(AgentError::CleanupUncertain),
        }
    }

    async fn abort_and_join(&mut self, deadline: Duration) -> Result<(), AgentError> {
        self.stopped = true;
        self.join(deadline, true).await
    }

    async fn request(&self, release: bool, deadline: Duration) -> Result<(), AgentError> {
        if deadline.is_zero() {
            return Err(AgentError::Timeout);
        }
        let (reply, response) = oneshot::channel();
        let request = if release {
            Request::Release(reply)
        } else {
            Request::Verify(reply)
        };
        // One deadline covers queue submission and the response.
        timeout(bound(deadline), async {
            self.requests
                .send(request)
                .await
                .map_err(|_| AgentError::LockLost)?;
            response.await.map_err(|_| AgentError::LockLost)?
        })
        .await
        .map_err(|_| AgentError::Timeout)?
    }
}

impl Lease for PostgresLease {
    async fn verify(&mut self, deadline: Duration) -> Result<(), AgentError> {
        if self.stopped {
            return Err(AgentError::Stopped);
        }
        // Cancellation while awaiting is itself a permanent stop.
        self.stopped = true;
        match self.request(false, deadline).await {
            Ok(()) => {
                self.stopped = false;
                Ok(())
            }
            Err(error) => {
                self.abort_and_join(CALL_DEADLINE).await?;
                Err(error)
            }
        }
    }
}

impl DatabaseLease for PostgresLease {
    async fn release(mut self, deadline: Duration) -> Result<(), AgentError> {
        if self.stopped {
            return self.abort_and_join(CALL_DEADLINE).await;
        }
        self.stopped = true;
        if let Err(error) = self.request(true, deadline).await {
            self.abort_and_join(CALL_DEADLINE).await?;
            return Err(error);
        }
        self.join(CALL_DEADLINE, false).await
    }
}

impl Drop for PostgresLease {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            // Drop cannot await. The task retains the host guard until it
            // actually terminates, even if this handle is dropped.
            task.abort();
        }
    }
}

struct SharedHost(Mutex<HostFileLease>);

pub struct HostLease(Arc<SharedHost>);

fn host_error(error: HostLockError) -> AgentError {
    match error {
        HostLockError::Busy => AgentError::HostBusy,
        HostLockError::Timeout => AgentError::Timeout,
        HostLockError::Stopped => AgentError::Stopped,
        _ => AgentError::HostInvalid,
    }
}

impl Lease for HostLease {
    async fn verify(&mut self, deadline: Duration) -> Result<(), AgentError> {
        self.0
             .0
            .lock()
            .map_err(|_| AgentError::LockLost)?
            .verify(deadline)
            .map_err(host_error)
    }
}

/// Only an injected identity; no actual interface observation. A caller
/// must explicitly construct this lab backend; main never constructs it.
pub struct LabLockBackend {
    host: Weak<SharedHost>,
    observation: InterfaceIdentity,
    started: bool,
}

impl LabLockBackend {
    pub fn new(observation: InterfaceIdentity) -> Self {
        Self {
            host: Weak::new(),
            observation,
            started: false,
        }
    }
}

impl LockBackend for LabLockBackend {
    type HostLease = HostLease;
    type DatabaseLease = PostgresLease;

    async fn try_host_lock(
        &mut self,
        name: &'static str,
        deadline: Duration,
    ) -> Result<HostLease, AgentError> {
        if self.started || name != HOST_LOCK_NAME {
            return Err(AgentError::Stopped);
        }
        self.started = true;
        let host = Arc::new(SharedHost(Mutex::new(
            HostFileLease::try_acquire(deadline).map_err(host_error)?,
        )));
        self.host = Arc::downgrade(&host);
        Ok(HostLease(host))
    }

    async fn try_database_lock(
        &mut self,
        key: (i32, i32),
        deadline: Duration,
    ) -> Result<PostgresLease, AgentError> {
        if key != GATEWAY_LOCK_KEY {
            return Err(AgentError::InvalidOperation);
        }
        let host = self.host.upgrade().ok_or(AgentError::LockLost)?;
        // Consuming the weak reference prevents a second DB acquisition
        // through this backend, even after a failed attempt.
        self.host = Weak::new();
        let start = std::time::Instant::now();
        host.0
            .lock()
            .map_err(|_| AgentError::LockLost)?
            .verify(deadline)
            .map_err(host_error)?;
        let options = credentials::load()?;
        let remaining = bound(deadline)
            .checked_sub(start.elapsed())
            .ok_or(AgentError::Timeout)?;
        PostgresLease::start(PgSession::acquire(options), host, remaining).await
    }

    async fn observe_interface(
        &mut self,
        name: &str,
        deadline: Duration,
    ) -> Result<InterfaceIdentity, AgentError> {
        if deadline.is_zero() {
            return Err(AgentError::Timeout);
        }
        if name != self.observation.name {
            return Err(AgentError::ForeignInterface);
        }
        Ok(InterfaceIdentity {
            name: self.observation.name.clone(),
            namespace: self.observation.namespace,
            index: self.observation.index,
            kind: self.observation.kind,
            public_key: self.observation.public_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct FakeSession {
        stall: bool,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for FakeSession {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    impl Session for FakeSession {
        async fn verify(&mut self) -> Result<(), AgentError> {
            if self.stall {
                std::future::pending::<()>().await;
            }
            Ok(())
        }

        async fn release(self) -> Result<(), AgentError> {
            Ok(())
        }
    }

    #[test]
    fn verification_refuses_pid_mismatch_standby_read_only_and_missing_lock() {
        assert_eq!(verify_facts((true, true, true, true)), Ok(()));
        for facts in [(false, true, true, true), (true, true, true, false)] {
            assert_eq!(verify_facts(facts), Err(AgentError::LockLost));
        }
        for facts in [(true, false, true, true), (true, true, false, true)] {
            assert_eq!(verify_facts(facts), Err(AgentError::DatabaseNotPrimary));
        }
        assert!(VERIFY_SQL.contains("objsubid = 2"));
    }

    #[tokio::test]
    async fn timeout_joins_task_before_releasing_host_reference() {
        let host = Arc::new(());
        let dropped = Arc::new(AtomicBool::new(false));
        let session = FakeSession {
            stall: true,
            dropped: dropped.clone(),
        };
        let Ok(mut lease) =
            PostgresLease::start(async { Ok(session) }, host.clone(), CALL_DEADLINE).await
        else {
            panic!("mock acquisition failed");
        };
        assert_eq!(Arc::strong_count(&host), 2);
        assert_eq!(
            lease.verify(Duration::from_millis(20)).await,
            Err(AgentError::Timeout)
        );
        assert!(dropped.load(Ordering::SeqCst));
        assert!(lease.task.is_none());
        assert_eq!(Arc::strong_count(&host), 1);
        assert_eq!(lease.verify(CALL_DEADLINE).await, Err(AgentError::Stopped));
        assert_eq!(lease.release(CALL_DEADLINE).await, Ok(()));
    }

    #[tokio::test]
    async fn normal_release_joins_task_and_releases_host_reference() {
        let host = Arc::new(());
        let dropped = Arc::new(AtomicBool::new(false));
        let session = FakeSession {
            stall: false,
            dropped: dropped.clone(),
        };
        let Ok(mut lease) =
            PostgresLease::start(async { Ok(session) }, host.clone(), CALL_DEADLINE).await
        else {
            panic!("mock acquisition failed");
        };
        assert_eq!(lease.verify(CALL_DEADLINE).await, Ok(()));
        assert_eq!(lease.release(CALL_DEADLINE).await, Ok(()));
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(Arc::strong_count(&host), 1);
    }

    #[tokio::test]
    async fn cancelled_verification_stops_and_shutdown_joins() {
        let host = Arc::new(());
        let dropped = Arc::new(AtomicBool::new(false));
        let session = FakeSession {
            stall: true,
            dropped: dropped.clone(),
        };
        let Ok(mut lease) =
            PostgresLease::start(async { Ok(session) }, host.clone(), CALL_DEADLINE).await
        else {
            panic!("mock acquisition failed");
        };
        assert!(
            timeout(Duration::from_millis(20), lease.verify(CALL_DEADLINE))
                .await
                .is_err()
        );
        assert_eq!(lease.verify(CALL_DEADLINE).await, Err(AgentError::Stopped));
        assert_eq!(lease.release(CALL_DEADLINE).await, Ok(()));
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(Arc::strong_count(&host), 1);
    }

    #[tokio::test]
    async fn remote_lock_can_remain_busy_after_local_acquisition_timeout() {
        // Simulates a server that still owns a lock after the client
        // socket closed. No actual PostgreSQL connection is involved.
        let remote = Arc::new(AtomicBool::new(false));
        let host = Arc::new(());
        let server = remote.clone();
        let result = PostgresLease::start(
            async move {
                server.store(true, Ordering::SeqCst);
                std::future::pending::<Result<FakeSession, AgentError>>().await
            },
            host.clone(),
            Duration::from_millis(20),
        )
        .await;
        assert!(matches!(result, Err(AgentError::Timeout)));
        assert_eq!(Arc::strong_count(&host), 1);
        assert!(remote.load(Ordering::SeqCst));
        let server = remote.clone();
        let result = PostgresLease::start(
            async move {
                if server.load(Ordering::SeqCst) {
                    return Err(AgentError::DatabaseBusy);
                }
                Ok(FakeSession {
                    stall: false,
                    dropped: Arc::new(AtomicBool::new(false)),
                })
            },
            host.clone(),
            CALL_DEADLINE,
        )
        .await;
        assert!(matches!(result, Err(AgentError::DatabaseBusy)));
        assert_eq!(Arc::strong_count(&host), 1);
        remote.store(false, Ordering::SeqCst);
        let Ok(lease) = PostgresLease::start(
            async {
                Ok(FakeSession {
                    stall: false,
                    dropped: Arc::new(AtomicBool::new(false)),
                })
            },
            host.clone(),
            CALL_DEADLINE,
        )
        .await
        else {
            panic!("fresh run should acquire after remote session ends");
        };
        assert_eq!(lease.release(CALL_DEADLINE).await, Ok(()));
    }

    #[tokio::test]
    async fn cancelled_acquisition_cannot_leave_connection_task_authorized() {
        let host = Arc::new(());
        let result = PostgresLease::start(
            std::future::pending::<Result<FakeSession, AgentError>>(),
            host.clone(),
            Duration::from_millis(20),
        )
        .await;
        assert!(matches!(result, Err(AgentError::Timeout)));
        assert_eq!(Arc::strong_count(&host), 1);
    }
}
