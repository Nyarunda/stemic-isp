//! A router the platform talks to: connects on demand, logs in, shares one
//! session between callers, and backs off when the router is unreachable.
//!
//! * One session per router, reused by every caller; reconnects happen one
//!   at a time.
//! * After a failure, further attempts wait 1 s, 2 s, 4 s ... up to 60 s,
//!   and callers get `Error::Backoff` immediately instead of piling up.
//!   Rejected credentials back off for 5 minutes so the platform does not
//!   trip the router's own login protection.
//! * Commands are never retried: when a session drops, the failing call
//!   reports it and the next call reconnects.

use crate::authentication::{login, Password};
use crate::capabilities::{self, Capabilities};
use crate::command::Command;
use crate::connection::{Connection, ConnectionConfig, ReplyStream, Response};
use crate::error::{Error, Result};
use crate::tls::{self, TlsTrust};
use crate::transport::connect_tcp;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// How the API session travels over the network.
#[derive(Debug, Clone)]
pub enum Transport {
    /// API-SSL (normally port 8729) with the router's certificate validated.
    Tls(TlsTrust),
    /// Plain API (port 8728): the password crosses the network unencrypted.
    /// Only for the mock router and isolated laboratory networks.
    InsecurePlaintext,
}

#[derive(Debug, Clone)]
pub struct RouterConfig {
    /// `host:port`, for example `10.10.0.1:8729`.
    pub address: String,
    pub transport: Transport,
    /// Name checked against the certificate; defaults to the host in
    /// `address`. Ignored for pinned certificates.
    pub server_name: Option<String>,
    pub username: String,
    pub password: Password,
    pub connect_timeout: Duration,
    pub login_timeout: Duration,
    /// Permit the obsolete pre-6.43 challenge login.
    pub allow_legacy_login: bool,
    pub connection: ConnectionConfig,
}

impl RouterConfig {
    /// A router reached over API-SSL, trusted as `trust` says.
    pub fn new(
        address: impl Into<String>,
        username: impl Into<String>,
        password: Password,
        trust: TlsTrust,
    ) -> Self {
        Self {
            address: address.into(),
            transport: Transport::Tls(trust),
            server_name: None,
            username: username.into(),
            password,
            connect_timeout: Duration::from_secs(5),
            login_timeout: Duration::from_secs(10),
            allow_legacy_login: false,
            connection: ConnectionConfig::default(),
        }
    }

    /// The same router over the plain API. The password is sent in clear:
    /// use only with the mock router or an isolated laboratory network.
    pub fn insecure_plaintext(
        address: impl Into<String>,
        username: impl Into<String>,
        password: Password,
    ) -> Self {
        Self {
            transport: Transport::InsecurePlaintext,
            ..Self::new(address, username, password, TlsTrust::PublicRoots)
        }
    }
}

/// Connects and logs in once, without backoff handling.
pub async fn connect(config: &RouterConfig) -> Result<Connection> {
    let stream = connect_tcp(&config.address, config.connect_timeout).await?;
    let connection = match &config.transport {
        Transport::InsecurePlaintext => {
            tracing::warn!(router = %config.address, "plain RouterOS API: credentials are not encrypted");
            Connection::new(stream, config.connection.clone())
        }
        Transport::Tls(trust) => {
            let name = tls::server_name(config.server_name.as_deref().unwrap_or(&config.address))?;
            let tls = tls::connect(
                stream,
                tls::client_config(trust)?,
                name,
                config.connect_timeout,
            )
            .await?;
            Connection::new(tls, config.connection.clone())
        }
    };
    tokio::time::timeout(
        config.login_timeout,
        login(
            &connection,
            &config.username,
            &config.password,
            config.allow_legacy_login,
        ),
    )
    .await
    .map_err(|_| Error::Timeout(config.login_timeout))??;
    Ok(connection)
}

const BASE_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
const AUTH_BACKOFF: Duration = Duration::from_secs(300);

pub(crate) fn backoff_for(failures: u32, error: &Error) -> Duration {
    if matches!(
        error,
        Error::AuthenticationFailed | Error::LegacyLoginRefused
    ) {
        return AUTH_BACKOFF;
    }
    let shift = failures.saturating_sub(1).min(16);
    BASE_BACKOFF.saturating_mul(1 << shift).min(MAX_BACKOFF)
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    failures: u32,
    retry_at: Option<Instant>,
}

/// How long discovered capabilities are reused before asking the router again.
pub const CAPABILITY_TTL: Duration = Duration::from_secs(3600);

/// A managed router: one shared session, reconnect with backoff.
pub struct Router {
    config: RouterConfig,
    state: Mutex<State>,
    capabilities: Mutex<Option<(Instant, Arc<Capabilities>)>>,
}

impl std::fmt::Debug for Router {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Router")
            .field("address", &self.config.address)
            .finish_non_exhaustive()
    }
}

impl Router {
    pub fn new(config: RouterConfig) -> Self {
        Self {
            config,
            state: Mutex::new(State::default()),
            capabilities: Mutex::new(None),
        }
    }

    pub fn address(&self) -> &str {
        &self.config.address
    }

    /// The live session, connecting first if needed.
    pub async fn connection(&self) -> Result<Connection> {
        let mut state = self.state.lock().await;
        if let Some(connection) = &state.connection {
            if !connection.is_closed() {
                return Ok(connection.clone());
            }
            state.connection = None;
        }
        if let Some(retry_at) = state.retry_at {
            let now = Instant::now();
            if retry_at > now {
                return Err(Error::Backoff(retry_at - now));
            }
        }
        match connect(&self.config).await {
            Ok(connection) => {
                if state.failures > 0 {
                    tracing::info!(router = %self.config.address, failures = state.failures, "router reachable again");
                }
                state.failures = 0;
                state.retry_at = None;
                state.connection = Some(connection.clone());
                Ok(connection)
            }
            Err(error) => {
                state.failures = state.failures.saturating_add(1);
                let wait = backoff_for(state.failures, &error);
                state.retry_at = Some(Instant::now() + wait);
                tracing::warn!(router = %self.config.address, %error, ?wait, "router connection failed");
                Err(error)
            }
        }
    }

    /// Runs a command on the shared session.
    pub async fn execute(&self, command: &Command) -> Result<Response> {
        let connection = self.connection().await?;
        let result = connection.execute(command).await;
        if let Err(error) = &result {
            if error.is_connection_lost() {
                self.forget(&connection).await;
            }
        }
        result
    }

    /// Starts a streaming command on the shared session.
    pub async fn stream(&self, command: &Command) -> Result<ReplyStream> {
        self.connection().await?.stream(command).await
    }

    /// Drops the session so the next call reconnects.
    async fn forget(&self, failed: &Connection) {
        let mut state = self.state.lock().await;
        if state
            .connection
            .as_ref()
            .is_some_and(|c| c.is_closed() || c.same_session(failed))
        {
            state.connection = None;
        }
    }

    /// The router's capabilities, discovered on first use and cached for
    /// [`CAPABILITY_TTL`] (an upgrade or reboot is picked up after that, or
    /// immediately with [`Router::refresh_capabilities`]).
    pub async fn capabilities(&self) -> Result<Arc<Capabilities>> {
        let mut cached = self.capabilities.lock().await;
        if let Some((at, caps)) = cached.as_ref() {
            if at.elapsed() < CAPABILITY_TTL {
                return Ok(caps.clone());
            }
        }
        let connection = self.connection().await?;
        let caps = match capabilities::discover(&connection).await {
            Ok(caps) => Arc::new(caps),
            Err(error) => {
                if error.is_connection_lost() {
                    self.forget(&connection).await;
                }
                return Err(error);
            }
        };
        *cached = Some((Instant::now(), caps.clone()));
        Ok(caps)
    }

    /// Discards cached capabilities so the next call asks the router again.
    pub async fn refresh_capabilities(&self) {
        *self.capabilities.lock().await = None;
    }

    /// Consecutive failed connection attempts.
    pub async fn failures(&self) -> u32 {
        self.state.lock().await.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_to_a_cap_and_auth_failures_wait_longer() {
        let io = || Error::Closed;
        assert_eq!(backoff_for(1, &io()), Duration::from_secs(1));
        assert_eq!(backoff_for(2, &io()), Duration::from_secs(2));
        assert_eq!(backoff_for(4, &io()), Duration::from_secs(8));
        assert_eq!(backoff_for(10, &io()), MAX_BACKOFF);
        assert_eq!(backoff_for(u32::MAX, &io()), MAX_BACKOFF);
        assert_eq!(backoff_for(1, &Error::AuthenticationFailed), AUTH_BACKOFF);
    }
}
