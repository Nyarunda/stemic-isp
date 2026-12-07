//! RouterOS v7 REST adapter (Phase 2G).
//!
//! RouterOS 7.1 and later expose the whole configuration tree as JSON over
//! HTTPS under `/rest`. This module is a second way to reach such a router;
//! the binary API in [`crate::client`] stays the primary protocol and REST is
//! used for operations the platform asks for explicitly and, through
//! [`Gateway`], when the binary API cannot be reached.
//!
//! Design, matching the native engine:
//!
//! * Own small HTTP/1.1 client over the same rustls adapter: certificates are
//!   always validated ([`TlsTrust`]: public CA, own CA or pinned fingerprint)
//!   and the password is only sent after the handshake succeeded. Plain HTTP
//!   exists only as [`RestConfig::insecure_plaintext`] for the mock router and
//!   isolated laboratories.
//! * One connection per request (`Connection: close`): no stale keep-alive
//!   connections, nothing shared between callers, and a bounded number of
//!   requests in flight per router.
//! * Everything is bounded: header size, response body (both announced and
//!   chunked), request body, time per request. Compressed responses and
//!   redirects are refused; nothing is retried.
//! * Credentials travel only in the `Authorization` header, are never put in
//!   a URL, and never appear in `Debug` output, errors or logs.
//! * Failures map onto the engine's [`Error`]: HTTP 401 is
//!   [`Error::AuthenticationFailed`] (and backs off for five minutes so the
//!   router's login protection is not tripped), other HTTP errors are
//!   [`Error::Trap`] with the router's own message, unreachable routers back
//!   off exactly like the binary client.

use crate::authentication::Password;
use crate::capabilities::{
    self, Capabilities, INTERFACE_PROPERTIES, PACKAGE_PROPERTIES, RESOURCE_PROPERTIES,
    ROUTERBOARD_PROPERTIES,
};
use crate::client::{backoff_for, Router, Transport};
use crate::error::{CommandError, Error, Result, Trap};
use crate::response::Row;
use crate::tls::{self, TlsTrust};
use crate::transport::connect_tcp;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rustls::pki_types::ServerName;
use rustls::ClientConfig;
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, Semaphore};
use tokio::time::Instant;

/// Largest response head (status line and headers) accepted.
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
/// Longest chunk-size line (hex size and extensions).
const MAX_CHUNK_LINE: usize = 128;
/// Longest trailer block after the last chunk.
const MAX_TRAILER_BYTES: usize = 8 * 1024;
const MAX_PATH_BYTES: usize = 512;
const MAX_QUERY_PARAMETERS: usize = 32;
/// Error text taken from the router is cut to this many characters.
const MAX_MESSAGE_CHARS: usize = 256;

/// HTTP methods RouterOS REST understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Read a menu or one item.
    Get,
    /// Run a command (`.../add`, `.../print`, `/system/reboot`, ...).
    Post,
    /// Create an item.
    Put,
    /// Change an item.
    Patch,
    /// Remove an item.
    Delete,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }

    fn sends_body(self) -> bool {
        matches!(self, Method::Post | Method::Put | Method::Patch)
    }
}

#[derive(Debug, Clone)]
pub struct RestConfig {
    /// `host:port` of the router's `www-ssl` service, for example
    /// `10.10.0.1:443`.
    pub address: String,
    pub transport: Transport,
    /// Name checked against the certificate; defaults to the host in
    /// `address`. Ignored for pinned certificates.
    pub server_name: Option<String>,
    pub username: String,
    pub password: Password,
    pub connect_timeout: Duration,
    /// Time allowed for one whole request, including waiting for a free slot.
    pub request_timeout: Duration,
    /// Largest response body accepted.
    pub max_response_bytes: usize,
    /// Largest request body sent.
    pub max_request_bytes: usize,
    /// Requests in flight per router.
    pub max_concurrent: usize,
}

impl RestConfig {
    /// A router reached over HTTPS, trusted as `trust` says.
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
            request_timeout: Duration::from_secs(30),
            max_response_bytes: 4 * 1024 * 1024,
            max_request_bytes: 256 * 1024,
            max_concurrent: 4,
        }
    }

    /// The same router over plain HTTP. The password is sent in clear: use
    /// only with the mock router or an isolated laboratory network.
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

/// The `Authorization` header value; never printed.
struct Authorization(String);

impl fmt::Debug for Authorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Authorization(<redacted>)")
    }
}

#[derive(Default)]
struct Backoff {
    failures: u32,
    retry_at: Option<Instant>,
}

/// A REST client for one router.
pub struct RestClient {
    config: RestConfig,
    authorization: Authorization,
    tls: Option<(Arc<ClientConfig>, ServerName<'static>)>,
    permits: Semaphore,
    backoff: Mutex<Backoff>,
}

impl fmt::Debug for RestClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestClient")
            .field("address", &self.config.address)
            .finish_non_exhaustive()
    }
}

impl RestClient {
    /// Validates the configuration; makes no network connection.
    pub fn new(config: RestConfig) -> Result<Self> {
        let invalid = |reason: &'static str| Error::Command(CommandError::InvalidRest(reason));
        if config.username.is_empty() || config.username.contains(':') {
            return Err(invalid("username must be non-empty and contain no ':'"));
        }
        if config.address.is_empty()
            || config
                .address
                .bytes()
                .any(|b| !b.is_ascii_graphic() || matches!(b, b'/' | b'@' | b'?' | b'#'))
        {
            return Err(invalid("address must be host:port"));
        }
        if config.max_concurrent == 0 || config.max_response_bytes == 0 {
            return Err(invalid("limits must be greater than zero"));
        }
        let tls = match &config.transport {
            Transport::InsecurePlaintext => None,
            Transport::Tls(trust) => {
                let name =
                    tls::server_name(config.server_name.as_deref().unwrap_or(&config.address))?;
                Some((tls::client_config(trust)?, name))
            }
        };
        let credentials = format!("{}:{}", config.username, config.password.expose());
        let authorization = Authorization(format!("Basic {}", STANDARD.encode(credentials)));
        Ok(Self {
            permits: Semaphore::new(config.max_concurrent),
            config,
            authorization,
            tls,
            backoff: Mutex::new(Backoff::default()),
        })
    }

    pub fn address(&self) -> &str {
        &self.config.address
    }

    /// Sends one request and returns the decoded JSON reply (`Value::Null`
    /// for an empty reply such as the one to `DELETE`).
    ///
    /// `path` is the menu path without `/rest`, for example
    /// `/ip/address/*1`; `query` entries become URL parameters (filters such
    /// as `("type", "ether")` or `(".proplist", "name,type")`).
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value> {
        let target = build_target(path, query)?;
        let payload = match body {
            None => None,
            Some(_) if !method.sends_body() => {
                return Err(CommandError::InvalidRest("this method takes no body").into());
            }
            Some(value) => {
                let bytes = serde_json::to_vec(value)
                    .map_err(|_| CommandError::InvalidRest("body cannot be serialised"))?;
                if bytes.len() > self.config.max_request_bytes {
                    return Err(CommandError::BodyTooLarge {
                        limit: self.config.max_request_bytes,
                    }
                    .into());
                }
                Some(bytes)
            }
        };
        self.check_backoff().await?;

        let timeout = self.config.request_timeout;
        let outcome = tokio::time::timeout(timeout, async {
            let _permit = self.permits.acquire().await.map_err(|_| Error::Closed)?;
            self.round_trip(method, &target, payload.as_deref()).await
        })
        .await
        .unwrap_or(Err(Error::Timeout(timeout)));

        self.record(&outcome).await;
        let raw = outcome?;
        interpret(raw.status, &raw.body)
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.request(Method::Get, path, query, None).await
    }

    /// Runs a command such as `/ip/address/add` or `/system/script/run`.
    pub async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::Post, path, &[], Some(body)).await
    }

    /// Creates an item in a menu.
    pub async fn put(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::Put, path, &[], Some(body)).await
    }

    /// Changes the item at `path` (`/ip/address/*1`).
    pub async fn patch(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::Patch, path, &[], Some(body)).await
    }

    /// Removes the item at `path`.
    pub async fn delete(&self, path: &str) -> Result<Value> {
        self.request(Method::Delete, path, &[], None).await
    }

    /// Reads a menu as rows, asking only for `proplist` and applying
    /// equality `filters` on the router.
    pub async fn print(
        &self,
        path: &str,
        proplist: &[&str],
        filters: &[(&str, &str)],
    ) -> Result<Vec<Row>> {
        let joined = proplist.join(",");
        let mut query: Vec<(&str, &str)> = filters.to_vec();
        if !proplist.is_empty() {
            query.push((".proplist", joined.as_str()));
        }
        rows_from_json(&self.get(path, &query).await?)
    }

    async fn check_backoff(&self) -> Result<()> {
        let state = self.backoff.lock().await;
        match state.retry_at {
            Some(retry_at) if retry_at > Instant::now() => {
                Err(Error::Backoff(retry_at - Instant::now()))
            }
            _ => Ok(()),
        }
    }

    /// Learns from a finished request: a router that is unreachable or
    /// rejects the credentials is left alone for a while.
    async fn record(&self, outcome: &Result<RawResponse>) {
        let failure = match outcome {
            Ok(raw) if raw.status == 401 => Some(Error::AuthenticationFailed),
            Ok(_) => None,
            Err(
                Error::Io(_)
                | Error::Tls(_)
                | Error::Timeout(_)
                | Error::Closed
                | Error::Protocol(_),
            ) => Some(Error::Closed),
            Err(_) => return,
        };
        let mut state = self.backoff.lock().await;
        match failure {
            None => *state = Backoff::default(),
            Some(error) => {
                state.failures = state.failures.saturating_add(1);
                let wait = backoff_for(state.failures, &error);
                state.retry_at = Some(Instant::now() + wait);
                tracing::warn!(router = %self.config.address, ?wait, "REST request failed; backing off");
            }
        }
    }

    async fn round_trip(
        &self,
        method: Method,
        target: &str,
        body: Option<&[u8]>,
    ) -> Result<RawResponse> {
        let request = self.build_request(method, target, body);
        let limit = self.config.max_response_bytes;
        let stream = connect_tcp(&self.config.address, self.config.connect_timeout).await?;
        match &self.tls {
            None => {
                tracing::warn!(router = %self.config.address, "plain HTTP: credentials are not encrypted");
                let mut stream = stream;
                exchange(&mut stream, &request, limit).await
            }
            Some((config, name)) => {
                let mut stream = tls::connect(
                    stream,
                    config.clone(),
                    name.clone(),
                    self.config.connect_timeout,
                )
                .await?;
                exchange(&mut stream, &request, limit).await
            }
        }
    }

    fn build_request(&self, method: Method, target: &str, body: Option<&[u8]>) -> Vec<u8> {
        let mut out = Vec::with_capacity(320 + body.map_or(0, <[u8]>::len));
        out.extend_from_slice(
            format!(
                "{} {} HTTP/1.1\r\nHost: {}\r\n",
                method.as_str(),
                target,
                self.config.address
            )
            .as_bytes(),
        );
        out.extend_from_slice(
            b"Accept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\nUser-Agent: stemic-isp\r\nAuthorization: ",
        );
        out.extend_from_slice(self.authorization.0.as_bytes());
        out.extend_from_slice(b"\r\n");
        match body {
            Some(body) => {
                out.extend_from_slice(
                    format!(
                        "Content-Type: application/json\r\nContent-Length: {}\r\n",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
            None if method.sends_body() => out.extend_from_slice(b"Content-Length: 0\r\n"),
            None => {}
        }
        out.extend_from_slice(b"\r\n");
        if let Some(body) = body {
            out.extend_from_slice(body);
        }
        out
    }
}

struct RawResponse {
    status: u16,
    body: Vec<u8>,
}

async fn exchange<IO>(io: &mut IO, request: &[u8], max_body: usize) -> Result<RawResponse>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    io.write_all(request).await?;
    io.flush().await?;
    read_response(io, max_body).await
}

/// Reads at most one chunk from `io` onto `buf`; zero means end of stream.
async fn read_more<R: AsyncRead + Unpin>(io: &mut R, buf: &mut Vec<u8>) -> Result<usize> {
    let mut chunk = [0_u8; 8192];
    let n = io.read(&mut chunk).await?;
    buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
    Ok(n)
}

async fn read_response<R: AsyncRead + Unpin>(io: &mut R, max_body: usize) -> Result<RawResponse> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let head = loop {
        if let Some(head) = parse_head(&buf)? {
            break head;
        }
        if buf.len() >= MAX_HEAD_BYTES {
            return Err(Error::Protocol("response header too large".into()));
        }
        if read_more(io, &mut buf).await? == 0 {
            return Err(if buf.is_empty() {
                Error::Closed
            } else {
                Error::Protocol("response header truncated".into())
            });
        }
    };
    buf.drain(..head.end);
    let status = head.status;
    if status == 204 || status == 304 {
        return Ok(RawResponse {
            status,
            body: Vec::new(),
        });
    }

    let body = if head.chunked {
        let mut body = Vec::new();
        loop {
            let mut consumed = 0;
            let done = decode_chunks(&buf, &mut consumed, &mut body, max_body)?;
            buf.drain(..consumed);
            if done {
                break;
            }
            if read_more(io, &mut buf).await? == 0 {
                return Err(Error::Protocol("response truncated".into()));
            }
        }
        body
    } else if let Some(length) = head.content_length {
        if length > max_body {
            return Err(Error::ResponseTooLarge(max_body));
        }
        while buf.len() < length {
            if read_more(io, &mut buf).await? == 0 {
                return Err(Error::Protocol("response truncated".into()));
            }
        }
        buf.truncate(length);
        buf
    } else {
        // No framing: the body ends when the router closes the connection.
        loop {
            if buf.len() > max_body {
                return Err(Error::ResponseTooLarge(max_body));
            }
            match read_more(io, &mut buf).await {
                Ok(0) => break,
                Ok(_) => {}
                // A close without TLS close_notify ends an unframed body too;
                // truncated JSON is caught when it is parsed.
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(error) => return Err(error),
            }
        }
        if buf.len() > max_body {
            return Err(Error::ResponseTooLarge(max_body));
        }
        buf
    };
    Ok(RawResponse { status, body })
}

struct Head {
    status: u16,
    /// Length of the head including the blank line.
    end: usize,
    content_length: Option<usize>,
    chunked: bool,
}

/// Parses the response head, or `None` when more bytes are needed.
fn parse_head(buf: &[u8]) -> Result<Option<Head>> {
    let protocol = |text: &str| Error::Protocol(text.to_string());
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut response = httparse::Response::new(&mut headers);
    let end = match response.parse(buf) {
        Ok(httparse::Status::Complete(end)) => end,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(error) => return Err(Error::Protocol(format!("malformed HTTP response: {error}"))),
    };
    let status = response
        .code
        .ok_or_else(|| protocol("response has no status"))?;
    if status < 200 {
        return Err(protocol("unexpected interim HTTP response"));
    }
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for header in response.headers.iter() {
        let value = std::str::from_utf8(header.value)
            .map_err(|_| protocol("non-text HTTP header"))?
            .trim();
        if header.name.eq_ignore_ascii_case("content-length") {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(protocol("invalid Content-Length"));
            }
            let length: usize = value
                .parse()
                .map_err(|_| protocol("invalid Content-Length"))?;
            if content_length.is_some_and(|previous| previous != length) {
                return Err(protocol("conflicting Content-Length headers"));
            }
            content_length = Some(length);
        } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
            if value.eq_ignore_ascii_case("chunked") {
                chunked = true;
            } else {
                return Err(protocol("unsupported Transfer-Encoding"));
            }
        } else if header.name.eq_ignore_ascii_case("content-encoding")
            && !value.eq_ignore_ascii_case("identity")
        {
            return Err(protocol("compressed responses are not supported"));
        }
    }
    if chunked && content_length.is_some() {
        return Err(protocol("both chunked and Content-Length"));
    }
    Ok(Some(Head {
        status,
        end,
        content_length,
        chunked,
    }))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Decodes the complete chunks found in `buf`, appending to `body`.
/// `consumed` is advanced past everything that was decoded. Returns `true`
/// once the terminating chunk and trailers were read. The body never grows
/// past `max_body`, and a chunk larger than what is left is refused as soon
/// as its size line is seen.
fn decode_chunks(
    buf: &[u8],
    consumed: &mut usize,
    body: &mut Vec<u8>,
    max_body: usize,
) -> Result<bool> {
    let protocol = |text: &str| Error::Protocol(text.to_string());
    loop {
        let rest = buf.get(*consumed..).unwrap_or_default();
        let Some(line_end) = find(rest, b"\r\n") else {
            if rest.len() > MAX_CHUNK_LINE {
                return Err(protocol("chunk size line too long"));
            }
            return Ok(false);
        };
        let line = rest.get(..line_end).unwrap_or_default();
        let digits = line.split(|&b| b == b';').next().unwrap_or(line);
        if digits.is_empty() || digits.len() > 16 || !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(protocol("invalid chunk size"));
        }
        let size = std::str::from_utf8(digits)
            .ok()
            .and_then(|text| u64::from_str_radix(text, 16).ok())
            .ok_or_else(|| protocol("invalid chunk size"))?;
        let data_start = line_end + 2;

        if size == 0 {
            let after = rest.get(data_start..).unwrap_or_default();
            if after.starts_with(b"\r\n") {
                *consumed += data_start + 2;
                return Ok(true);
            }
            if let Some(position) = find(after, b"\r\n\r\n") {
                *consumed += data_start + position + 4;
                return Ok(true);
            }
            if after.len() > MAX_TRAILER_BYTES {
                return Err(protocol("trailer too large"));
            }
            return Ok(false);
        }

        let size = usize::try_from(size).map_err(|_| Error::ResponseTooLarge(max_body))?;
        if size > max_body.saturating_sub(body.len()) {
            return Err(Error::ResponseTooLarge(max_body));
        }
        let data_end = data_start + size;
        let Some(frame) = rest.get(data_start..data_end + 2) else {
            return Ok(false);
        };
        let (data, terminator) = frame.split_at(size);
        if terminator != b"\r\n" {
            return Err(protocol("chunk not terminated"));
        }
        body.extend_from_slice(data);
        *consumed += data_end + 2;
    }
}

/// Turns a finished HTTP exchange into JSON or an engine error.
fn interpret(status: u16, body: &[u8]) -> Result<Value> {
    match status {
        200..=299 => {
            if body.iter().all(u8::is_ascii_whitespace) {
                Ok(Value::Null)
            } else {
                serde_json::from_slice(body)
                    .map_err(|_| Error::Protocol("router sent invalid JSON".into()))
            }
        }
        401 => Err(Error::AuthenticationFailed),
        300..=399 => Err(Error::Protocol(format!(
            "unexpected redirect (HTTP {status}); redirects are not followed"
        ))),
        _ => Err(Error::Trap(trap_from(status, body))),
    }
}

/// RouterOS reports failures as `{"error":400,"message":"Bad Request",
/// "detail":"failure: already have such address"}`; the detail is what an
/// operator needs. Categories follow the binary API: 0 missing item,
/// 1 argument failure, 4 general failure.
fn trap_from(status: u16, body: &[u8]) -> Trap {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    let field = |name: &str| {
        parsed
            .as_ref()
            .and_then(|value| value.get(name))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let message = field("detail")
        .or_else(|| field("message"))
        .map(|text| {
            text.chars()
                .filter(|c| !c.is_control())
                .take(MAX_MESSAGE_CHARS)
                .collect::<String>()
        })
        .unwrap_or_else(|| format!("HTTP {status}"));
    let category = match status {
        404 => 0,
        400 => 1,
        _ => 4,
    };
    Trap {
        category: Some(category),
        message,
    }
}

fn percent_encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b',') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

/// `/rest` + `path` + `?query`, validated and encoded.
fn build_target(path: &str, query: &[(&str, &str)]) -> Result<String> {
    let valid_path = path.len() > 1
        && path.len() <= MAX_PATH_BYTES
        && path.starts_with('/')
        && !path.ends_with('/')
        && path
            .split('/')
            .skip(1)
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'*'));
    if !valid_path {
        return Err(CommandError::InvalidPath.into());
    }
    if query.len() > MAX_QUERY_PARAMETERS {
        return Err(CommandError::InvalidRest("too many query parameters").into());
    }
    let mut target = format!("/rest{path}");
    for (index, (name, value)) in query.iter().enumerate() {
        let valid_name = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !valid_name {
            return Err(CommandError::InvalidName(name.chars().take(64).collect()).into());
        }
        target.push(if index == 0 { '?' } else { '&' });
        target.push_str(name);
        target.push('=');
        percent_encode(value, &mut target);
    }
    Ok(target)
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn row_from_object(value: &Value) -> Result<Row> {
    let Value::Object(map) = value else {
        return Err(Error::Protocol("expected a JSON object".into()));
    };
    Ok(Row::from_pairs(map.iter().filter_map(|(name, value)| {
        scalar_text(value).map(|text| (name.clone(), text.into_bytes()))
    })))
}

/// Converts a REST reply into rows like the binary API returns: an array
/// becomes one row per item, a single object (a singleton menu such as
/// `/system/resource`) one row, `null` none. Values become text; RouterOS
/// already reports most of them as strings.
pub fn rows_from_json(value: &Value) -> Result<Vec<Row>> {
    match value {
        Value::Array(items) => items.iter().map(row_from_object).collect(),
        Value::Object(_) => Ok(vec![row_from_object(value)?]),
        Value::Null => Ok(Vec::new()),
        _ => Err(Error::Protocol("expected a JSON object or array".into())),
    }
}

/// Capability discovery over REST: the same four read-only requests as
/// [`capabilities::discover`], and the same result.
pub async fn discover(client: &RestClient) -> Result<Capabilities> {
    let (resource, routerboard, packages, interfaces) = tokio::join!(
        client.print("/system/resource", RESOURCE_PROPERTIES, &[]),
        client.print("/system/routerboard", ROUTERBOARD_PROPERTIES, &[]),
        client.print("/system/package", PACKAGE_PROPERTIES, &[]),
        client.print("/interface", INTERFACE_PROPERTIES, &[]),
    );
    let resource = resource?;
    let resource = resource
        .first()
        .ok_or_else(|| Error::Protocol("empty /system/resource reply".into()))?;
    // CHR and x86 have no RouterBOARD menu; that is not an error.
    let routerboard = match routerboard {
        Ok(rows) => rows.into_iter().next(),
        Err(Error::Trap(_)) => None,
        Err(error) => return Err(error),
    };
    capabilities::from_rows(resource, routerboard.as_ref(), &packages?, &interfaces?)
}

/// Which protocol a router is being reached with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// The binary API (port 8728/8729): always preferred.
    Binary,
    /// The REST API (RouterOS 7.1 and later).
    Rest,
}

/// The outcome of [`Gateway::select`].
#[derive(Debug, Clone)]
pub struct Selection {
    pub protocol: Protocol,
    pub capabilities: Arc<Capabilities>,
}

/// How long capabilities learned over REST are reused.
const REST_CAPABILITY_TTL: Duration = Duration::from_secs(60);

/// Whether a binary-API failure means the router could not be reached that
/// way (so REST is worth trying) as opposed to being a verdict about the
/// credentials or the router's behaviour.
fn can_fall_back(error: &Error) -> bool {
    matches!(
        error,
        Error::Io(_)
            | Error::Tls(_)
            | Error::Timeout(_)
            | Error::Closed
            | Error::Fatal(_)
            | Error::Backoff(_)
    )
}

/// One router reachable by both protocols. The binary API is used whenever
/// it works; REST takes over only when the binary session cannot be
/// established and the router offers REST (RouterOS 7.1 or later). Wrong
/// credentials are never "fixed" by switching protocol.
pub struct Gateway {
    binary: Router,
    rest: Option<RestClient>,
    rest_capabilities: Mutex<Option<(Instant, Arc<Capabilities>)>>,
}

impl fmt::Debug for Gateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gateway")
            .field("binary", &self.binary)
            .field("rest", &self.rest)
            .finish()
    }
}

impl Gateway {
    pub fn new(binary: Router, rest: Option<RestClient>) -> Self {
        Self {
            binary,
            rest,
            rest_capabilities: Mutex::new(None),
        }
    }

    pub fn binary(&self) -> &Router {
        &self.binary
    }

    pub fn rest(&self) -> Option<&RestClient> {
        self.rest.as_ref()
    }

    /// Chooses the protocol for the next operation and returns the router's
    /// capabilities as seen through it.
    pub async fn select(&self) -> Result<Selection> {
        let error = match self.binary.capabilities().await {
            Ok(capabilities) => {
                return Ok(Selection {
                    protocol: Protocol::Binary,
                    capabilities,
                });
            }
            Err(error) => error,
        };
        let Some(rest) = self.rest.as_ref().filter(|_| can_fall_back(&error)) else {
            return Err(error);
        };
        match self.capabilities_over_rest(rest).await {
            Ok(capabilities) if capabilities.has_rest_api() => Ok(Selection {
                protocol: Protocol::Rest,
                capabilities,
            }),
            Ok(_) => Err(error),
            Err(rest_error) => {
                tracing::warn!(router = %self.binary.address(), %rest_error, "REST fallback failed");
                Err(error)
            }
        }
    }

    async fn capabilities_over_rest(&self, rest: &RestClient) -> Result<Arc<Capabilities>> {
        let mut cached = self.rest_capabilities.lock().await;
        if let Some((at, capabilities)) = cached.as_ref() {
            if at.elapsed() < REST_CAPABILITY_TTL {
                return Ok(capabilities.clone());
            }
        }
        let capabilities = Arc::new(discover(rest).await?);
        *cached = Some((Instant::now(), capabilities.clone()));
        Ok(capabilities)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn targets_are_validated_and_encoded() {
        assert_eq!(
            build_target("/ip/address/*1A", &[]).unwrap(),
            "/rest/ip/address/*1A"
        );
        assert_eq!(
            build_target(
                "/interface",
                &[("type", "ether"), (".proplist", "name,type")]
            )
            .unwrap(),
            "/rest/interface?type=ether&.proplist=name,type"
        );
        assert_eq!(
            build_target("/ip/firewall/filter", &[("comment", "a b&c=d/é")]).unwrap(),
            "/rest/ip/firewall/filter?comment=a%20b%26c%3Dd%2F%C3%A9"
        );
        for bad in [
            "",
            "/",
            "ip/address",
            "/ip/address/",
            "/ip//address",
            "/ip/../system",
            "/ip/./address",
            "/ip/address?x=1",
            "/ip/addr ess",
            "/ip/address\r\nX: y",
            "/ip/%2e%2e",
        ] {
            assert!(
                matches!(
                    build_target(bad, &[]),
                    Err(Error::Command(CommandError::InvalidPath))
                ),
                "{bad:?}"
            );
        }
        assert!(build_target("/x", &[("bad name", "v")]).is_err());
        assert!(build_target("/x", &[("a\r\nb", "v")]).is_err());
        let many: Vec<(&str, &str)> = (0..33).map(|_| ("a", "b")).collect();
        assert!(build_target("/x", &many).is_err());
    }

    #[test]
    fn head_parsing() {
        assert!(parse_head(b"HTTP/1.1 200 OK\r\nContent-Le")
            .unwrap()
            .is_none());
        let head = parse_head(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello")
            .unwrap()
            .unwrap();
        assert_eq!(
            (head.status, head.end, head.content_length),
            (200, 38, Some(5))
        );
        assert!(!head.chunked);
        let head = parse_head(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n")
            .unwrap()
            .unwrap();
        assert!(head.chunked);

        for bad in [
            &b"HTTP/1.1 100 Continue\r\n\r\n"[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n",
            b"garbage\r\n\r\n",
        ] {
            assert!(
                parse_head(bad).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        // identity encoding is harmless
        assert!(
            parse_head(b"HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\n\r\n")
                .unwrap()
                .is_some()
        );
    }

    fn decode(wire: &[u8], max: usize) -> Result<(bool, Vec<u8>, usize)> {
        let mut body = Vec::new();
        let mut consumed = 0;
        let done = decode_chunks(wire, &mut consumed, &mut body, max)?;
        Ok((done, body, consumed))
    }

    #[test]
    fn chunked_bodies() {
        let (done, body, used) =
            decode(b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n", 100).unwrap();
        assert!(done);
        assert_eq!(body, b"hello world");
        assert_eq!(used, 32);

        // Trailers are skipped.
        let (done, body, _) = decode(b"1\r\na\r\n0\r\nX-Trailer: 1\r\n\r\n", 100).unwrap();
        assert!(done);
        assert_eq!(body, b"a");

        // Every prefix is "need more data", never an error, and resuming
        // from `consumed` yields the same result.
        let wire = b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        for cut in 0..wire.len() {
            let (done, body, used) = decode(&wire[..cut], 100).unwrap();
            assert!(!done, "cut {cut}");
            assert!(body.len() <= 5);
            assert!(used <= cut);
        }

        // Hostile input.
        for bad in [
            &b"zz\r\nab\r\n"[..],
            b"\r\n",
            b"1\r\nabX\r\n",
            b"11111111111111111\r\n",
        ] {
            assert!(
                decode(bad, 100).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert!(matches!(
            decode(b"6\r\nabcdef\r\n", 5),
            Err(Error::ResponseTooLarge(5))
        ));
        // The size is checked before the data arrives.
        assert!(matches!(
            decode(b"ffffffff\r\n", 1000),
            Err(Error::ResponseTooLarge(1000))
        ));
        // An endless size line is cut off.
        assert!(decode(&[b'1'; 200], 100).is_err());
        // An endless trailer is cut off.
        let mut trailer = b"0\r\n".to_vec();
        trailer.extend(vec![b'x'; 9000]);
        assert!(decode(&trailer, 100).is_err());
    }

    #[test]
    fn replies_become_json_or_errors() {
        assert_eq!(interpret(200, br#"{"a":"b"}"#).unwrap(), json!({"a": "b"}));
        assert_eq!(interpret(201, b"[]").unwrap(), json!([]));
        assert_eq!(interpret(204, b"").unwrap(), Value::Null);
        assert_eq!(interpret(200, b" \r\n").unwrap(), Value::Null);
        assert!(matches!(
            interpret(200, b"{not json"),
            Err(Error::Protocol(_))
        ));
        assert!(matches!(
            interpret(401, b"{}"),
            Err(Error::AuthenticationFailed)
        ));
        assert!(matches!(interpret(301, b""), Err(Error::Protocol(_))));

        let Err(Error::Trap(trap)) = interpret(
            400,
            br#"{"error":400,"message":"Bad Request","detail":"failure: already have such address"}"#,
        ) else {
            panic!("expected a trap");
        };
        assert_eq!(trap.category, Some(1));
        assert_eq!(trap.message, "failure: already have such address");

        let Err(Error::Trap(trap)) = interpret(404, br#"{"error":404,"message":"Not Found"}"#)
        else {
            panic!("expected a trap");
        };
        assert_eq!(
            (trap.category, trap.message.as_str()),
            (Some(0), "Not Found")
        );

        let Err(Error::Trap(trap)) = interpret(500, b"<html>oops</html>") else {
            panic!("expected a trap");
        };
        assert_eq!(
            (trap.category, trap.message.as_str()),
            (Some(4), "HTTP 500")
        );

        let long = format!(r#"{{"detail":"{}\u0007"}}"#, "x".repeat(1000));
        let Err(Error::Trap(trap)) = interpret(400, long.as_bytes()) else {
            panic!("expected a trap");
        };
        assert_eq!(trap.message.chars().count(), MAX_MESSAGE_CHARS);
    }

    #[test]
    fn json_becomes_rows() {
        let rows = rows_from_json(&json!([
            {".id": "*1", "name": "ether1", "running": true, "mtu": 1500, "comment": null},
            {".id": "*2", "name": "ether2", "nested": {"a": 1}}
        ]))
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get(".id"), Some("*1"));
        assert_eq!(rows[0].get("running"), Some("true"));
        assert_eq!(rows[0].get("mtu"), Some("1500"));
        assert_eq!(rows[0].get("comment"), None);
        assert_eq!(rows[1].get("nested"), Some(r#"{"a":1}"#));

        assert_eq!(
            rows_from_json(&json!({"version": "7.16"})).unwrap()[0].get("version"),
            Some("7.16")
        );
        assert!(rows_from_json(&Value::Null).unwrap().is_empty());
        assert!(rows_from_json(&json!("text")).is_err());
        assert!(rows_from_json(&json!([1])).is_err());
    }

    #[test]
    fn configuration_is_validated_and_secrets_stay_hidden() {
        let config = |user: &str, address: &str| {
            RestConfig::insecure_plaintext(address, user, Password::new("p@ss:word"))
        };
        assert!(RestClient::new(config("api", "10.0.0.1:80")).is_ok());
        assert!(RestClient::new(config("", "10.0.0.1:80")).is_err());
        assert!(RestClient::new(config("a:b", "10.0.0.1:80")).is_err());
        assert!(RestClient::new(config("api", "")).is_err());
        assert!(RestClient::new(config("api", "host:80/path")).is_err());
        assert!(RestClient::new(config("api", "user@host:80")).is_err());
        assert!(RestClient::new(config("api", "host:80\r\nX: y")).is_err());
        let mut zero = config("api", "10.0.0.1:80");
        zero.max_concurrent = 0;
        assert!(RestClient::new(zero).is_err());

        let client = RestClient::new(config("api", "10.0.0.1:80")).unwrap();
        let shown = format!("{client:?} {:?}", client.authorization);
        assert!(!shown.contains("p@ss"));
        assert!(!shown.contains(&STANDARD.encode("api:p@ss:word")));
        let request = client.build_request(Method::Get, "/rest/x", None);
        let text = String::from_utf8(request).unwrap();
        assert!(text.starts_with("GET /rest/x HTTP/1.1\r\nHost: 10.0.0.1:80\r\n"));
        assert!(text.contains(&format!(
            "Authorization: Basic {}\r\n",
            STANDARD.encode("api:p@ss:word")
        )));
        assert!(!text.contains("Content-Length"));
        let text =
            String::from_utf8(client.build_request(Method::Post, "/rest/x", Some(b"{}"))).unwrap();
        assert!(text.contains("Content-Length: 2\r\n"));
        assert!(text.ends_with("\r\n\r\n{}"));
    }

    #[test]
    fn only_connectivity_failures_fall_back_to_rest() {
        assert!(can_fall_back(&Error::Closed));
        assert!(can_fall_back(&Error::Timeout(Duration::from_secs(1))));
        assert!(can_fall_back(&Error::Backoff(Duration::from_secs(1))));
        assert!(can_fall_back(&Error::Tls("x".into())));
        assert!(!can_fall_back(&Error::AuthenticationFailed));
        assert!(!can_fall_back(&Error::LegacyLoginRefused));
        assert!(!can_fall_back(&Error::Protocol("x".into())));
    }
}
