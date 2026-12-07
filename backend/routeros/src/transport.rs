//! Network transport.
//!
//! Plain TCP for now (API port 8728). API-SSL (8729) with certificate
//! validation is the next increment; until then the plain transport is for
//! laboratory routers and the mock router only, because the login password
//! crosses the network unencrypted.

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
