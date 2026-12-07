//! Router reachability probe (Phase 3E).
//!
//! Answers "can the platform talk to this router right now, and if not, at
//! which step does it fail?" without changing anything on the router. The
//! probe walks three steps and stops at the depth the caller asks for:
//!
//! 1. [`Depth::Tcp`]: open a TCP connection to the API port.
//! 2. [`Depth::Tls`]: complete the TLS handshake and validate the router's
//!    certificate (public CA, own CA or pinned fingerprint). No credentials
//!    are sent.
//! 3. [`Depth::Login`]: log in with the stored credentials, then close the
//!    session. No other command is sent.
//!
//! Properties the rest of the platform relies on:
//!
//! * Read-only and bounded: every step has its own timeout and the whole
//!   probe has a hard deadline, so a silent router cannot hold a worker.
//! * The report holds step timings and a classified failure, never a
//!   password, a certificate, a banner or any router-supplied text.
//! * A login probe is a real login. Repeated wrong passwords trip the
//!   router's own login protection, so a rejected login is reported as
//!   [`Failure::AuthenticationRejected`] and callers must not probe with
//!   credentials again until they have been fixed (the managed
//!   [`crate::Router`] backs off five minutes for the same reason). Use
//!   [`Depth::Tls`] for routine health checks.
//! * Probes use their own short-lived connection and never touch the
//!   shared session or backoff state of a [`crate::Router`].

use crate::authentication::login;
use crate::client::{RouterConfig, Transport};
use crate::connection::Connection;
use crate::error::Error;
use crate::tls;
use crate::transport::connect_tcp;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

/// How far the probe goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Depth {
    /// The port accepts connections.
    Tcp,
    /// The router presents a certificate we trust (TLS transports only; for
    /// the plain test transport this equals [`Depth::Tcp`]).
    Tls,
    /// The stored credentials are accepted.
    Login,
}

/// The step that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Tcp,
    Tls,
    Login,
}

/// Why a probe failed, classified so operators and the UI can act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Nothing is listening on the port, or a firewall sent a reset.
    Refused,
    /// No answer within the step's timeout (firewall drop, router down,
    /// tunnel down).
    TimedOut,
    /// The network or host cannot be reached (no route).
    Unreachable,
    /// The router's certificate is not the one we trust: wrong fingerprint,
    /// unknown CA, expired, or the name does not match.
    CertificateRejected,
    /// The TLS handshake failed for another reason (protocol mismatch, the
    /// port speaks plain API, connection reset mid-handshake).
    TlsFailed,
    /// The router rejected the credentials.
    AuthenticationRejected,
    /// The router only offers the obsolete pre-6.43 login, which is off.
    LegacyLoginRefused,
    /// The router answered, but not with RouterOS API data.
    ProtocolError,
    /// Any other I/O failure.
    Io,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Every requested step succeeded.
    Reachable,
    /// A step failed.
    Failed { stage: Stage, failure: Failure },
}

/// What a probe found. Timings are for the steps that succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub outcome: Outcome,
    pub depth: Depth,
    pub tcp: Option<Duration>,
    pub tls: Option<Duration>,
    pub login: Option<Duration>,
    /// Wall time of the whole probe.
    pub elapsed: Duration,
}

impl Report {
    pub fn is_reachable(&self) -> bool {
        self.outcome == Outcome::Reachable
    }
}

/// Hard ceiling for one probe, whatever the per-step timeouts add up to.
pub const MAX_PROBE: Duration = Duration::from_secs(30);

fn classify_io(kind: ErrorKind) -> Failure {
    match kind {
        ErrorKind::ConnectionRefused
        | ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted => Failure::Refused,
        ErrorKind::TimedOut | ErrorKind::WouldBlock => Failure::TimedOut,
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => {
            Failure::Unreachable
        }
        _ => Failure::Io,
    }
}

fn classify(stage: Stage, error: &Error) -> Failure {
    match error {
        Error::Timeout(_) => Failure::TimedOut,
        Error::Io(e) if stage == Stage::Tls => match classify_io(e.kind()) {
            // A reset or early EOF during the handshake is a TLS problem
            // (typically a plain-API port), not a closed port.
            Failure::Refused | Failure::Io => Failure::TlsFailed,
            other => other,
        },
        Error::Io(e) => classify_io(e.kind()),
        Error::Tls(message) => {
            // rustls reports certificate problems as "invalid peer
            // certificate: ..." and unknown issuers the same way.
            if message.contains("certificate") {
                Failure::CertificateRejected
            } else {
                Failure::TlsFailed
            }
        }
        Error::AuthenticationFailed => Failure::AuthenticationRejected,
        Error::LegacyLoginRefused => Failure::LegacyLoginRefused,
        Error::Codec(_) | Error::Protocol(_) | Error::Fatal(_) | Error::Trap(_) => {
            Failure::ProtocolError
        }
        Error::Closed => {
            if stage == Stage::Tls {
                Failure::TlsFailed
            } else {
                Failure::ProtocolError
            }
        }
        _ => Failure::Io,
    }
}

/// Probes `config` up to `depth`. Never panics and never returns an error:
/// every failure is a [`Report`].
pub async fn probe(config: &RouterConfig, depth: Depth) -> Report {
    let started = Instant::now();
    let mut report = Report {
        outcome: Outcome::Reachable,
        depth,
        tcp: None,
        tls: None,
        login: None,
        elapsed: Duration::ZERO,
    };
    let deadline = config
        .connect_timeout
        .saturating_add(config.login_timeout)
        .min(MAX_PROBE);
    let result = tokio::time::timeout(deadline, steps(config, depth, &mut report)).await;
    report.outcome = match result {
        Ok(Ok(())) => Outcome::Reachable,
        Ok(Err((stage, failure))) => Outcome::Failed { stage, failure },
        // The deadline hit while a step was running: blame the next step.
        Err(_) => {
            let stage = if report.tcp.is_none() {
                Stage::Tcp
            } else if report.tls.is_none() && matches!(config.transport, Transport::Tls(_)) {
                Stage::Tls
            } else {
                Stage::Login
            };
            Outcome::Failed {
                stage,
                failure: Failure::TimedOut,
            }
        }
    };
    report.elapsed = started.elapsed();
    report
}

async fn steps(
    config: &RouterConfig,
    depth: Depth,
    report: &mut Report,
) -> Result<(), (Stage, Failure)> {
    let begun = Instant::now();
    let stream = connect_tcp(&config.address, config.connect_timeout)
        .await
        .map_err(|e| (Stage::Tcp, classify(Stage::Tcp, &e)))?;
    report.tcp = Some(begun.elapsed());
    if depth == Depth::Tcp {
        return Ok(());
    }

    let connection = match &config.transport {
        Transport::InsecurePlaintext => {
            if depth == Depth::Tls {
                return Ok(());
            }
            Connection::new(stream, config.connection.clone())
        }
        Transport::Tls(trust) => {
            let begun = Instant::now();
            let name = tls::server_name(config.server_name.as_deref().unwrap_or(&config.address))
                .map_err(|e| (Stage::Tls, classify(Stage::Tls, &e)))?;
            let config_tls =
                tls::client_config(trust).map_err(|e| (Stage::Tls, classify(Stage::Tls, &e)))?;
            let stream = tls::connect(stream, config_tls, name, config.connect_timeout)
                .await
                .map_err(|e| (Stage::Tls, classify(Stage::Tls, &e)))?;
            report.tls = Some(begun.elapsed());
            if depth == Depth::Tls {
                return Ok(());
            }
            Connection::new(stream, config.connection.clone())
        }
    };

    let begun = Instant::now();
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
    .map_err(|_| (Stage::Login, Failure::TimedOut))?
    .map_err(|e| (Stage::Login, classify(Stage::Login, &e)))?;
    report.login = Some(begun.elapsed());
    // Dropping the connection closes the session; no other command was sent.
    drop(connection);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn io_error(kind: ErrorKind) -> Error {
        Error::Io(io::Error::from(kind))
    }

    #[test]
    fn io_errors_are_classified_by_step() {
        assert_eq!(
            classify(Stage::Tcp, &io_error(ErrorKind::ConnectionRefused)),
            Failure::Refused
        );
        assert_eq!(
            classify(Stage::Tcp, &io_error(ErrorKind::HostUnreachable)),
            Failure::Unreachable
        );
        assert_eq!(
            classify(Stage::Tcp, &io_error(ErrorKind::NetworkUnreachable)),
            Failure::Unreachable
        );
        assert_eq!(
            classify(Stage::Tcp, &Error::Timeout(Duration::from_secs(1))),
            Failure::TimedOut
        );
        assert_eq!(
            classify(Stage::Tcp, &io_error(ErrorKind::PermissionDenied)),
            Failure::Io
        );
        // A reset during the handshake means the port does not speak TLS.
        assert_eq!(
            classify(Stage::Tls, &io_error(ErrorKind::ConnectionReset)),
            Failure::TlsFailed
        );
        assert_eq!(
            classify(Stage::Tls, &io_error(ErrorKind::UnexpectedEof)),
            Failure::TlsFailed
        );
        assert_eq!(
            classify(Stage::Tls, &io_error(ErrorKind::HostUnreachable)),
            Failure::Unreachable
        );
    }

    #[test]
    fn tls_and_login_errors_are_classified() {
        let tls = |text: &str| classify(Stage::Tls, &Error::Tls(text.into()));
        assert_eq!(
            tls("invalid peer certificate: UnknownIssuer"),
            Failure::CertificateRejected
        );
        assert_eq!(
            tls("invalid peer certificate: ApplicationVerificationFailure"),
            Failure::CertificateRejected
        );
        assert_eq!(tls("received corrupt message"), Failure::TlsFailed);
        assert_eq!(
            classify(Stage::Login, &Error::AuthenticationFailed),
            Failure::AuthenticationRejected
        );
        assert_eq!(
            classify(Stage::Login, &Error::LegacyLoginRefused),
            Failure::LegacyLoginRefused
        );
        assert_eq!(
            classify(Stage::Login, &Error::Protocol("x".into())),
            Failure::ProtocolError
        );
        assert_eq!(
            classify(Stage::Login, &Error::Closed),
            Failure::ProtocolError
        );
        assert_eq!(classify(Stage::Tls, &Error::Closed), Failure::TlsFailed);
    }

    #[test]
    fn depths_are_ordered() {
        assert!(Depth::Tcp < Depth::Tls && Depth::Tls < Depth::Login);
    }
}
