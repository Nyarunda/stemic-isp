//! API-SSL (port 8729) over rustls: no OpenSSL, no `unsafe`, certificates
//! always validated.
//!
//! Three ways to trust a router, per router:
//!
//! * [`TlsTrust::PublicRoots`]: the router has a certificate from a public
//!   CA (Mozilla root list) for its hostname.
//! * [`TlsTrust::CustomCa`]: a CA you control (for example one per ISP)
//!   signed the router's certificate; hostname or IP is checked.
//! * [`TlsTrust::PinnedCertificate`]: the router's own (usually self-signed)
//!   certificate, identified by the SHA-256 of its DER encoding. This is the
//!   common MikroTik case: create a certificate on the router, record its
//!   fingerprint once, and any other certificate is refused. Handshake
//!   signatures are still verified against the pinned certificate.
//!
//! RouterOS's legacy anonymous (no-certificate) API-SSL mode is not
//! supported: it cannot authenticate the router.

use crate::error::{Error, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, ConnectionCommon, DigitallySignedStruct, SideData,
    SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::future::poll_fn;
use std::io::{self, Read, Write};
use std::ops::DerefMut;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// How the router's certificate is trusted.
#[derive(Debug, Clone)]
pub enum TlsTrust {
    PublicRoots,
    CustomCa(Vec<CertificateDer<'static>>),
    PinnedCertificate([u8; 32]),
}

impl TlsTrust {
    /// One or more PEM `CERTIFICATE` blocks of a CA you control.
    pub fn custom_ca_pem(pem: &[u8]) -> Result<Self> {
        let certs = CertificateDer::pem_slice_iter(pem)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Tls(format!("invalid CA PEM: {e}")))?;
        if certs.is_empty() {
            return Err(Error::Tls("no certificate in CA PEM".into()));
        }
        Ok(Self::CustomCa(certs))
    }

    /// A SHA-256 certificate fingerprint as hex, with or without `:`
    /// separators (as RouterOS and `openssl x509 -fingerprint` print it).
    pub fn pinned_sha256(fingerprint: &str) -> Result<Self> {
        let hex: String = fingerprint
            .chars()
            .filter(|c| !matches!(c, ':' | ' '))
            .collect();
        let invalid = || Error::Tls("fingerprint must be 64 hex digits (SHA-256)".into());
        if hex.len() != 64 {
            return Err(invalid());
        }
        let mut out = [0_u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2).ok_or_else(invalid)?, 16)
                .map_err(|_| invalid())?;
        }
        Ok(Self::PinnedCertificate(out))
    }
}

/// The ring provider: the same one sqlx already compiles, pure Rust plus
/// ring's audited assembly, no C toolchain. rustls marks it deprecated only
/// because it lacks post-quantum key exchange; RouterOS does not offer that
/// either, so nothing is lost today. Switching to aws-lc-rs is a one-line
/// change here if routers and policy require it.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Builds a client configuration (TLS 1.2 and 1.3) for `trust`.
pub fn client_config(trust: &TlsTrust) -> Result<Arc<ClientConfig>> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?;
    let config = match trust {
        TlsTrust::PublicRoots => {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        TlsTrust::CustomCa(certs) => {
            let mut roots = rustls::RootCertStore::empty();
            for cert in certs {
                roots
                    .add(cert.clone())
                    .map_err(|e| Error::Tls(format!("unusable CA certificate: {e}")))?;
            }
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        TlsTrust::PinnedCertificate(fingerprint) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedVerifier {
                fingerprint: *fingerprint,
                provider,
            }))
            .with_no_client_auth(),
    };
    Ok(Arc::new(config))
}

/// Accepts exactly one certificate, by SHA-256 fingerprint, and checks that
/// the handshake was signed with its key.
#[derive(Debug)]
struct PinnedVerifier {
    fingerprint: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let actual: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if actual == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// The SHA-256 fingerprint of a DER certificate, as lowercase hex.
pub fn fingerprint_sha256(cert_der: &[u8]) -> String {
    Sha256::digest(cert_der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The server name to check: an IP address or DNS name, from `host` or
/// `host:port` / `[v6]:port`.
pub fn server_name(address: &str) -> Result<ServerName<'static>> {
    let host = if let Some(rest) = address.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h).unwrap_or(rest)
    } else if address.matches(':').count() == 1 {
        address.split_once(':').map(|(h, _)| h).unwrap_or(address)
    } else {
        address
    };
    ServerName::try_from(host.to_string())
        .map_err(|_| Error::Tls(format!("invalid server name {host:?}")))
}

/// Connects TLS over an established stream within `timeout`.
pub async fn connect<IO>(
    io: IO,
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
    timeout: Duration,
) -> Result<TlsStream<IO, ClientConnection>>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let conn = ClientConnection::new(config, name).map_err(|e| Error::Tls(e.to_string()))?;
    let mut stream = TlsStream::new(io, conn);
    match tokio::time::timeout(timeout, stream.handshake()).await {
        Err(_) => Err(Error::Timeout(timeout)),
        Ok(Err(error)) => Err(tls_error(error)),
        Ok(Ok(())) => Ok(stream),
    }
}

/// Reports certificate and protocol failures as `Error::Tls`.
fn tls_error(error: io::Error) -> Error {
    match error
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
    {
        Some(tls) => Error::Tls(tls.to_string()),
        None => Error::Io(error),
    }
}

/// A TLS stream over any async byte stream, for either side (the client
/// here; the server side in tests).
pub struct TlsStream<IO, C> {
    io: IO,
    conn: C,
    shutdown: bool,
}

struct SyncReader<'a, 'b, IO> {
    io: &'a mut IO,
    cx: &'a mut Context<'b>,
}

impl<IO: AsyncRead + Unpin> Read for SyncReader<'_, '_, IO> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut read_buf = ReadBuf::new(buf);
        match Pin::new(&mut *self.io).poll_read(self.cx, &mut read_buf) {
            Poll::Ready(Ok(())) => Ok(read_buf.filled().len()),
            Poll::Ready(Err(e)) => Err(e),
            Poll::Pending => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}

struct SyncWriter<'a, 'b, IO> {
    io: &'a mut IO,
    cx: &'a mut Context<'b>,
}

impl<IO: AsyncWrite + Unpin> Write for SyncWriter<'_, '_, IO> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match Pin::new(&mut *self.io).poll_write(self.cx, buf) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match Pin::new(&mut *self.io).poll_flush(self.cx) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}

impl<IO, C, SD> TlsStream<IO, C>
where
    IO: AsyncRead + AsyncWrite + Unpin,
    C: DerefMut<Target = ConnectionCommon<SD>> + Unpin,
    SD: SideData,
{
    pub fn new(io: IO, conn: C) -> Self {
        Self {
            io,
            conn,
            shutdown: false,
        }
    }

    pub fn connection(&self) -> &C {
        &self.conn
    }

    /// Drives the handshake to completion.
    pub async fn handshake(&mut self) -> io::Result<()> {
        poll_fn(|cx| self.poll_handshake(cx)).await
    }

    /// Reads TLS records from the socket and processes them.
    fn read_io(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let n = match self.conn.read_tls(&mut SyncReader {
            io: &mut self.io,
            cx,
        }) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Poll::Pending,
            Err(e) => return Poll::Ready(Err(e)),
        };
        if let Err(error) = self.conn.process_new_packets() {
            // Send the alert describing the failure, best effort.
            let _ = self.write_io(cx);
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::InvalidData, error)));
        }
        Poll::Ready(Ok(n))
    }

    /// Writes pending TLS records to the socket.
    fn write_io(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        match self.conn.write_tls(&mut SyncWriter {
            io: &mut self.io,
            cx,
        }) {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }

    /// Writes everything rustls has queued.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.conn.wants_write() {
            if ready!(self.write_io(cx))? == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_handshake(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            ready!(self.poll_drain(cx))?;
            ready!(Pin::new(&mut self.io).poll_flush(cx))?;
            if !self.conn.is_handshaking() {
                return Poll::Ready(Ok(()));
            }
            if ready!(self.read_io(cx))? == 0 {
                return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
            }
        }
    }
}

impl<IO, C, SD> AsyncRead for TlsStream<IO, C>
where
    IO: AsyncRead + AsyncWrite + Unpin,
    C: DerefMut<Target = ConnectionCommon<SD>> + Unpin,
    SD: SideData,
{
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            match this.conn.reader().read(buf.initialize_unfilled()) {
                // Ok(0) is a clean close (close_notify received).
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
            // Flush anything rustls wants to send (alerts, key updates).
            if this.conn.wants_write() {
                if let Poll::Ready(Err(e)) = this.poll_drain(cx) {
                    return Poll::Ready(Err(e));
                }
            }
            // After the socket reports EOF, the reader above returns either
            // a clean close or UnexpectedEof, so this loop ends.
            ready!(this.read_io(cx))?;
        }
    }
}

impl<IO, C, SD> AsyncWrite for TlsStream<IO, C>
where
    IO: AsyncRead + AsyncWrite + Unpin,
    C: DerefMut<Target = ConnectionCommon<SD>> + Unpin,
    SD: SideData,
{
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let mut written = 0;
        loop {
            written += this.conn.writer().write(&buf[written..])?;
            let mut blocked = false;
            while this.conn.wants_write() {
                match this.write_io(cx) {
                    Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                    Poll::Ready(Ok(_)) => {}
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => {
                        blocked = true;
                        break;
                    }
                }
            }
            if written == buf.len() {
                return Poll::Ready(Ok(written));
            }
            if blocked {
                // The socket is full; the waker is registered by write_io.
                return if written == 0 {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(written))
                };
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.conn.writer().flush()?;
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.shutdown {
            this.conn.send_close_notify();
            this.shutdown = true;
        }
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_parse_in_common_formats() {
        let hex = "d933183f88b416a4305ce5c92b61392c86bf6b0a0552aa58adb82ca8689d9b21";
        let colons = hex
            .as_bytes()
            .chunks(2)
            .map(|c| std::str::from_utf8(c).unwrap().to_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        let a = TlsTrust::pinned_sha256(hex).unwrap();
        let b = TlsTrust::pinned_sha256(&colons).unwrap();
        match (a, b) {
            (TlsTrust::PinnedCertificate(a), TlsTrust::PinnedCertificate(b)) => assert_eq!(a, b),
            _ => panic!("expected pins"),
        }
        assert!(TlsTrust::pinned_sha256("abcd").is_err());
        assert!(TlsTrust::pinned_sha256(&"zz".repeat(32)).is_err());
    }

    #[test]
    fn server_names_from_addresses() {
        assert!(matches!(
            server_name("10.0.0.1:8729").unwrap(),
            ServerName::IpAddress(_)
        ));
        assert!(matches!(
            server_name("[2001:db8::1]:8729").unwrap(),
            ServerName::IpAddress(_)
        ));
        assert!(matches!(
            server_name("router.isp.co.ke:8729").unwrap(),
            ServerName::DnsName(_)
        ));
        assert!(matches!(
            server_name("router.isp.co.ke").unwrap(),
            ServerName::DnsName(_)
        ));
        assert!(server_name("bad name:8729").is_err());
    }

    #[test]
    fn ca_pem_must_contain_a_certificate() {
        assert!(TlsTrust::custom_ca_pem(b"not pem").is_err());
        assert!(client_config(&TlsTrust::PublicRoots).is_ok());
    }
}
