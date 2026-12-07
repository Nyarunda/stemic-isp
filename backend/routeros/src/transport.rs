//! TCP connection set-up. TLS (API-SSL) is layered on top by [`crate::tls`];
//! the plain API is only for the mock router and isolated laboratories.

use crate::error::{Error, Result};
use std::time::Duration;
use tokio::net::TcpStream;

/// Opens a TCP connection to `address` (`host:port`) within `timeout`.
pub async fn connect_tcp(address: &str, timeout: Duration) -> Result<TcpStream> {
    let stream = tokio::time::timeout(timeout, TcpStream::connect(address))
        .await
        .map_err(|_| Error::Timeout(timeout))??;
    // Commands are small and latency-sensitive.
    stream.set_nodelay(true)?;
    Ok(stream)
}
