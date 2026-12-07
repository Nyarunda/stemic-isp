//! An in-process RouterOS REST server for tests. It speaks real HTTP/1.1
//! (optionally over TLS) with Basic authentication and implements enough of
//! the REST surface to exercise the client: singleton and list menus with
//! `.proplist` and equality filters, create / change / delete of
//! `/ip/address` items, RouterOS-style JSON errors, and a set of `/odd/...`
//! endpoints that misbehave on purpose (chunked, unframed, oversized,
//! compressed, redirecting, truncated, slow, invalid JSON).
#![allow(dead_code, clippy::unwrap_used)]

use super::{PASSWORD, USER};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Default)]
pub struct RestOptions {
    pub tls: Option<Arc<rustls::ServerConfig>>,
    /// Interfaces listed by `/interface` (default 6).
    pub interfaces: Option<usize>,
}

#[derive(Default)]
pub struct RestStats {
    pub connections: AtomicUsize,
    /// Requests that reached the router logic (HTTP parsed).
    pub requests: AtomicUsize,
    /// Requests that carried the right credentials.
    pub authenticated: AtomicUsize,
    pub in_flight: AtomicUsize,
    pub max_in_flight: AtomicUsize,
    pub tls_handshakes: AtomicUsize,
    pub tls_failures: AtomicUsize,
    /// Request line and headers of the latest request, verbatim.
    pub last_head: StdMutex<String>,
    pub last_body: StdMutex<Vec<u8>>,
}

struct State {
    stats: Arc<RestStats>,
    options: RestOptions,
    addresses: StdMutex<Vec<(String, Map<String, Value>)>>,
    next_id: AtomicUsize,
}

pub struct MockRest {
    pub address: SocketAddr,
    pub stats: Arc<RestStats>,
}

impl MockRest {
    pub async fn start(options: RestOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stats = Arc::new(RestStats::default());
        let state = Arc::new(State {
            stats: stats.clone(),
            options,
            addresses: StdMutex::new(Vec::new()),
            next_id: AtomicUsize::new(1),
        });
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                state.stats.connections.fetch_add(1, Ordering::SeqCst);
                let state = state.clone();
                tokio::spawn(async move {
                    match state.options.tls.clone() {
                        None => serve(socket, state).await,
                        Some(config) => {
                            let conn = rustls::ServerConnection::new(config).unwrap();
                            let mut tls = isp_routeros::tls::TlsStream::new(socket, conn);
                            if tls.handshake().await.is_ok() {
                                state.stats.tls_handshakes.fetch_add(1, Ordering::SeqCst);
                                serve(tls, state).await;
                            } else {
                                state.stats.tls_failures.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    }
                });
            }
        });
        Self { address, stats }
    }

    pub fn addr(&self) -> String {
        self.address.to_string()
    }

    pub fn last_head(&self) -> String {
        self.stats.last_head.lock().unwrap().clone()
    }

    pub fn last_body(&self) -> Vec<u8> {
        self.stats.last_body.lock().unwrap().clone()
    }
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    authorized: bool,
    body: Vec<u8>,
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_query(text: &str) -> HashMap<String, String> {
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name.to_string(), percent_decode(value))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn read_request<IO: AsyncRead + Unpin>(io: &mut IO, stats: &RestStats) -> Option<Request> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(end) = find(&buf, b"\r\n\r\n") {
            break end + 4;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
        let mut chunk = [0_u8; 4096];
        let n = io.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    *stats.last_head.lock().unwrap() = head.clone();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut length = 0_usize;
    let mut authorized = false;
    let expected = format!("Basic {}", STANDARD.encode(format!("{USER}:{PASSWORD}")));
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.parse().ok()?;
            } else if name.eq_ignore_ascii_case("authorization") {
                authorized = value == expected;
            }
        }
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        let mut chunk = [0_u8; 4096];
        let n = io.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    *stats.last_body.lock().unwrap() = body.clone();
    Some(Request {
        method,
        path: path.to_string(),
        query: decode_query(query),
        authorized,
        body,
    })
}

fn head(status: u16, reason: &str, extra: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status} {reason}\r\nServer: mock\r\nConnection: close\r\n{extra}\r\n")
        .into_bytes()
}

fn json_response(status: u16, reason: &str, value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(value).unwrap();
    let mut out = head(
        status,
        reason,
        &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ),
    );
    out.extend_from_slice(&body);
    out
}

fn error_response(status: u16, reason: &str, detail: Option<&str>) -> Vec<u8> {
    let mut error = json!({"error": status, "message": reason});
    if let Some(detail) = detail {
        error["detail"] = json!(detail);
    }
    json_response(status, reason, &error)
}

fn chunked_response(pieces: &[&[u8]]) -> Vec<u8> {
    let mut out = head(
        200,
        "OK",
        "Content-Type: application/json\r\nTransfer-Encoding: chunked\r\n",
    );
    for piece in pieces {
        out.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
        out.extend_from_slice(piece);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

/// Keeps only the requested properties (`.proplist=a,b`).
fn project(request: &Request, mut object: Map<String, Value>) -> Value {
    if let Some(list) = request.query.get(".proplist") {
        let wanted: Vec<&str> = list.split(',').collect();
        object.retain(|name, _| wanted.contains(&name.as_str()) || name == ".id");
    }
    Value::Object(object)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn resource() -> Map<String, Value> {
    // RouterOS REST reports every value as a string.
    object(json!({
        "board-name": "hAP ax^2",
        "version": "7.16.2 (stable)",
        "architecture-name": "arm64",
        "cpu": "ARM64",
        "cpu-count": "4",
        "cpu-frequency": "864",
        "total-memory": "1073741824",
        "free-memory": "805306368",
        "total-hdd-space": "134217728",
        "free-hdd-space": "100000000",
        "uptime": "1w2d",
    }))
}

async fn route(state: &State, request: &Request) -> Vec<u8> {
    if !request.authorized {
        return error_response(401, "Unauthorized", None);
    }
    state.stats.authenticated.fetch_add(1, Ordering::SeqCst);
    let Some(path) = request.path.strip_prefix("/rest") else {
        return error_response(404, "Not Found", Some("no such command or directory"));
    };
    let method = request.method.as_str();
    match (method, path) {
        ("GET", "/system/resource") => json_response(200, "OK", &project(request, resource())),
        ("GET", "/system/routerboard") => json_response(
            200,
            "OK",
            &project(
                request,
                object(json!({
                    "routerboard": "true",
                    "model": "C52iG-5HaxD2HaxD",
                    "serial-number": "HE0123ABC",
                    "current-firmware": "7.16.2",
                })),
            ),
        ),
        ("GET", "/system/package") => {
            let packages: Vec<Value> = [
                ("routeros", "false"),
                ("wifi-qcom", "false"),
                ("container", "true"),
            ]
            .iter()
            .map(|(name, disabled)| {
                project(
                    request,
                    object(json!({"name": name, "version": "7.16.2", "disabled": disabled})),
                )
            })
            .collect();
            json_response(200, "OK", &Value::Array(packages))
        }
        ("GET", "/interface") => {
            let count = state.options.interfaces.unwrap_or(6);
            let items: Vec<Value> = (0..count)
                .map(|i| {
                    object(json!({
                        ".id": format!("*{i:X}"),
                        "name": format!("if{i}"),
                        "type": if i % 2 == 0 { "ether" } else { "wifi" },
                        "running": "true",
                    }))
                })
                .filter(|item| {
                    request
                        .query
                        .get("type")
                        .is_none_or(|wanted| item["type"] == wanted.as_str())
                })
                .map(|item| project(request, item))
                .collect();
            json_response(200, "OK", &Value::Array(items))
        }
        ("GET", "/ip/address") => {
            let items: Vec<Value> = state
                .addresses
                .lock()
                .unwrap()
                .iter()
                .map(|(id, fields)| {
                    let mut item = fields.clone();
                    item.insert(".id".into(), json!(id));
                    project(request, item)
                })
                .collect();
            json_response(200, "OK", &Value::Array(items))
        }
        ("PUT", "/ip/address") | ("POST", "/ip/address/add") => {
            let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(&request.body) else {
                return error_response(400, "Bad Request", Some("invalid JSON body"));
            };
            let Some(address) = fields.get("address").and_then(Value::as_str) else {
                return error_response(400, "Bad Request", Some("input does not contain address"));
            };
            let mut items = state.addresses.lock().unwrap();
            if items.iter().any(|(_, f)| f["address"] == address) {
                return error_response(
                    400,
                    "Bad Request",
                    Some("failure: already have such address"),
                );
            }
            let id = format!("*{:X}", state.next_id.fetch_add(1, Ordering::SeqCst));
            items.push((id.clone(), fields.clone()));
            if method == "POST" {
                json_response(200, "OK", &json!({"ret": id}))
            } else {
                let mut created = fields;
                created.insert(".id".into(), json!(id));
                json_response(201, "Created", &Value::Object(created))
            }
        }
        ("PATCH" | "DELETE" | "GET", item) if item.starts_with("/ip/address/*") => {
            let id = &item["/ip/address/".len()..];
            let mut items = state.addresses.lock().unwrap();
            let Some(index) = items.iter().position(|(existing, _)| existing == id) else {
                return error_response(404, "Not Found", Some("no such item"));
            };
            match method {
                "DELETE" => {
                    items.remove(index);
                    head(204, "No Content", "")
                }
                "PATCH" => {
                    let Ok(Value::Object(changes)) = serde_json::from_slice::<Value>(&request.body)
                    else {
                        return error_response(400, "Bad Request", Some("invalid JSON body"));
                    };
                    for (name, value) in changes {
                        items[index].1.insert(name, value);
                    }
                    let mut item = items[index].1.clone();
                    item.insert(".id".into(), json!(id));
                    json_response(200, "OK", &Value::Object(item))
                }
                _ => {
                    let mut item = items[index].1.clone();
                    item.insert(".id".into(), json!(id));
                    json_response(200, "OK", &project(request, item))
                }
            }
        }
        ("GET", "/fail/permission") => {
            error_response(403, "Forbidden", Some("not enough permissions (9)"))
        }
        ("GET", "/fail/plain") => {
            let mut out = head(500, "Internal Server Error", "Content-Length: 4\r\n");
            out.extend_from_slice(b"oops");
            out
        }
        ("GET", "/odd/chunked") => chunked_response(&[b"[{\"name\":", b"\"if", b"0\"}", b"]"]),
        ("GET", "/odd/chunked-extension-and-trailer") => {
            let mut out = head(200, "OK", "Transfer-Encoding: chunked\r\n");
            out.extend_from_slice(b"7;note=1\r\n{\"a\":1}\r\n0\r\nX-Trailer: yes\r\n\r\n");
            out
        }
        ("GET", "/odd/unframed") => {
            let mut out = head(200, "OK", "");
            out.extend_from_slice(b"{\"a\":\"until close\"}");
            out
        }
        ("GET", "/odd/huge-length") => head(200, "OK", "Content-Length: 104857600\r\n"),
        ("GET", "/odd/huge-chunked") => {
            let piece = vec![b' '; 600];
            chunked_response(&[&piece, &piece, &piece, &piece])
        }
        ("GET", "/odd/redirect") => head(
            301,
            "Moved Permanently",
            "Location: https://elsewhere.example/\r\nContent-Length: 0\r\n",
        ),
        ("GET", "/odd/gzip") => {
            let mut out = head(200, "OK", "Content-Encoding: gzip\r\nContent-Length: 2\r\n");
            out.extend_from_slice(b"\x1f\x8b");
            out
        }
        ("GET", "/odd/bad-json") => {
            let mut out = head(200, "OK", "Content-Length: 9\r\n");
            out.extend_from_slice(b"{broken: ");
            out
        }
        ("GET", "/odd/truncated") => {
            let mut out = head(200, "OK", "Content-Length: 100\r\n");
            out.extend_from_slice(b"{\"a\":");
            out
        }
        ("GET", "/odd/huge-head") => {
            let filler = "x".repeat(20 * 1024);
            head(
                200,
                "OK",
                &format!("X-Filler: {filler}\r\nContent-Length: 0\r\n"),
            )
        }
        ("GET", "/odd/slow") => {
            tokio::time::sleep(Duration::from_secs(5)).await;
            json_response(200, "OK", &json!({}))
        }
        ("GET", "/odd/delay") => {
            tokio::time::sleep(Duration::from_millis(150)).await;
            json_response(200, "OK", &json!({"ok": "true"}))
        }
        _ => error_response(404, "Not Found", Some("no such command or directory")),
    }
}

async fn serve<IO: AsyncRead + AsyncWrite + Unpin>(mut io: IO, state: Arc<State>) {
    let Some(request) = read_request(&mut io, &state.stats).await else {
        return;
    };
    state.stats.requests.fetch_add(1, Ordering::SeqCst);
    let now = state.stats.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    state.stats.max_in_flight.fetch_max(now, Ordering::SeqCst);
    let response = route(&state, &request).await;
    state.stats.in_flight.fetch_sub(1, Ordering::SeqCst);
    let _ = io.write_all(&response).await;
    let _ = io.flush().await;
    let _ = io.shutdown().await;
}
