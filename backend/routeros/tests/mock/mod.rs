//! An in-process RouterOS API server for tests. It speaks the real wire
//! protocol over TCP and implements just enough behaviour: login (modern and
//! legacy challenge), resource and interface listings with `.proplist` and
//! equality queries, a streaming listen command, `/cancel`, traps, `/quit`,
//! and a slow command for concurrency checks.
#![allow(dead_code, clippy::unwrap_used)]

pub mod rest;

use isp_routeros::codec::{encode_sentence, Decoder, Words};
use md5::{Digest, Md5};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex};

pub const USER: &str = "api-user";
pub const PASSWORD: &str = "correct horse";
const CHALLENGE: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

#[derive(Clone, Copy, Default)]
pub enum ReadFault {
    #[default]
    None,
    Oversized,
    Truncated,
    Slow,
    SecretEcho,
}

#[derive(Clone)]
pub struct MockOptions {
    pub legacy_login: bool,
    pub interfaces: usize,
    pub cpu_percent: i16,
    pub read_fault: ReadFault,
    /// Test barrier for a successful resource read, after login.
    pub resource_gate: Option<Arc<tokio::sync::Notify>>,
    /// Serve API-SSL with this configuration instead of the plain API.
    pub tls: Option<Arc<rustls::ServerConfig>>,
}

impl Default for MockOptions {
    fn default() -> Self {
        Self {
            legacy_login: false,
            interfaces: 8,
            cpu_percent: 3,
            read_fault: ReadFault::None,
            resource_gate: None,
            tls: None,
        }
    }
}

/// The test router certificate (`tests/tls/router.pem`, for `localhost` and
/// `127.0.0.1`, signed by `tests/tls/ca.pem`). Test-only key material.
#[allow(deprecated)] // ring provider; see `isp_routeros::tls`
pub fn test_tls_config() -> Arc<rustls::ServerConfig> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs = CertificateDer::pem_slice_iter(include_bytes!("../tls/router.pem"))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("../tls/router.key")).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .unwrap();
    Arc::new(config)
}

#[derive(Default)]
pub struct Stats {
    pub connections: AtomicUsize,
    pub logins: AtomicUsize,
    pub commands: AtomicUsize,
    pub unexpected_read_commands: AtomicUsize,
    pub in_flight: AtomicUsize,
    pub max_in_flight: AtomicUsize,
    pub cancels: AtomicUsize,
    pub tls_handshakes: AtomicUsize,
    pub tls_failures: AtomicUsize,
}

pub struct MockRouter {
    pub address: SocketAddr,
    pub stats: Arc<Stats>,
}

impl MockRouter {
    pub async fn start(options: MockOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stats = Arc::new(Stats::default());
        let shared = stats.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let options = options.clone();
                let stats = shared.clone();
                tokio::spawn(async move {
                    match options.tls.clone() {
                        None => session(socket, options, stats).await,
                        Some(config) => {
                            let conn = rustls::ServerConnection::new(config).unwrap();
                            let mut tls = isp_routeros::tls::TlsStream::new(socket, conn);
                            if tls.handshake().await.is_ok() {
                                stats.tls_handshakes.fetch_add(1, Ordering::SeqCst);
                                session(tls, options, stats).await;
                            } else {
                                stats.tls_failures.fetch_add(1, Ordering::SeqCst);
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
}

type Writer = Arc<Mutex<Box<dyn AsyncWrite + Send + Unpin>>>;

async fn reply(writer: &Writer, words: &[String]) {
    let mut wire = Vec::new();
    encode_sentence(words, &mut wire);
    let mut writer = writer.lock().await;
    let _ = writer.write_all(&wire).await;
    let _ = writer.flush().await;
}

fn s(text: &str) -> String {
    text.to_string()
}

fn attrs(words: &Words) -> HashMap<String, String> {
    words
        .iter()
        .filter_map(|w| w.strip_prefix(b"="))
        .filter_map(|w| {
            let w = String::from_utf8_lossy(w).into_owned();
            let (k, v) = w.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

fn word_with(words: &Words, prefix: &[u8]) -> Option<String> {
    words
        .iter()
        .find_map(|w| w.strip_prefix(prefix))
        .map(|v| String::from_utf8_lossy(v).into_owned())
}

async fn session<S>(socket: S, options: MockOptions, stats: Arc<Stats>)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut reader, writer) = tokio::io::split(socket);
    let writer: Writer = Arc::new(Mutex::new(Box::new(writer)));
    let mut decoder = Decoder::default();
    let mut buf = vec![0_u8; 8192];
    let mut logged_in = false;
    let listeners: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>> = Arc::default();
    loop {
        let words = loop {
            match decoder.next_sentence() {
                Ok(Some(words)) => break words,
                Ok(None) => {}
                Err(_) => return,
            }
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => decoder.feed(&buf[..n]),
            }
        };
        stats.commands.fetch_add(1, Ordering::SeqCst);
        let path = String::from_utf8_lossy(&words[0]).into_owned();
        if !matches!(
            path.as_str(),
            "/login"
                | "/system/resource/print"
                | "/system/package/print"
                | "/interface/print"
                | "/cancel"
        ) {
            stats
                .unexpected_read_commands
                .fetch_add(1, Ordering::SeqCst);
        }
        let tag = word_with(&words, b".tag=");
        let tagged = |mut v: Vec<String>| {
            if let Some(t) = &tag {
                v.push(format!(".tag={t}"));
            }
            v
        };
        let a = attrs(&words);

        if path == "/login" {
            let ok = if options.legacy_login {
                match a.get("response") {
                    None => {
                        reply(
                            &writer,
                            &tagged(vec![s("!done"), format!("=ret={CHALLENGE}")]),
                        )
                        .await;
                        continue;
                    }
                    Some(response) => {
                        *response == legacy_response(PASSWORD)
                            && a.get("name").map(String::as_str) == Some(USER)
                    }
                }
            } else {
                a.get("name").map(String::as_str) == Some(USER)
                    && a.get("password").map(String::as_str) == Some(PASSWORD)
            };
            if ok {
                logged_in = true;
                stats.logins.fetch_add(1, Ordering::SeqCst);
                reply(&writer, &tagged(vec![s("!done")])).await;
            } else {
                reply(
                    &writer,
                    &tagged(vec![
                        s("!trap"),
                        s("=message=invalid user name or password (6)"),
                    ]),
                )
                .await;
                reply(&writer, &tagged(vec![s("!done")])).await;
            }
            continue;
        }
        if !logged_in {
            reply(&writer, &[s("!fatal"), s("not logged in")]).await;
            return;
        }
        match path.as_str() {
            "/quit" => {
                reply(&writer, &[s("!fatal"), s("session terminated on request")]).await;
                return;
            }
            "/cancel" => {
                stats.cancels.fetch_add(1, Ordering::SeqCst);
                if let Some(target) = a.get("tag") {
                    if let Some(stop) = listeners.lock().await.remove(target) {
                        let _ = stop.send(());
                    }
                }
                reply(&writer, &tagged(vec![s("!done")])).await;
            }
            "/system/resource/print" => {
                if let Some(gate) = &options.resource_gate {
                    gate.notified().await;
                }
                match options.read_fault {
                    ReadFault::None => {}
                    ReadFault::Oversized => {
                        reply(&writer, &tagged(vec![s("!re"), "x".repeat(2048)])).await;
                        return;
                    }
                    ReadFault::Truncated => {
                        let mut stream = writer.lock().await;
                        let _ = stream.write_all(&[4, b'!', b'r']).await;
                        let _ = stream.flush().await;
                        return;
                    }
                    ReadFault::Slow => {
                        tokio::time::sleep(Duration::from_secs(6)).await;
                        return;
                    }
                    ReadFault::SecretEcho => {
                        reply(&writer, &[s(PASSWORD)]).await;
                        return;
                    }
                }
                reply(
                    &writer,
                    &tagged(vec![
                        s("!re"),
                        s("=board-name=hAP ax^2"),
                        s("=version=7.16.2 (stable)"),
                        s("=architecture-name=arm64"),
                        s("=cpu=ARM64"),
                        s("=cpu-count=4"),
                        s("=cpu-frequency=864"),
                        s("=total-hdd-space=134217728"),
                        s("=free-hdd-space=100000000"),
                        format!("=cpu-load={}", options.cpu_percent),
                        s("=free-memory=850000000"),
                        s("=total-memory=1073741824"),
                        s("=uptime=1w2d3h"),
                    ]),
                )
                .await;
                reply(&writer, &tagged(vec![s("!done")])).await;
            }
            "/system/routerboard/print" => {
                reply(
                    &writer,
                    &tagged(vec![
                        s("!re"),
                        s("=routerboard=true"),
                        s("=model=C52iG-5HaxD2HaxD"),
                        s("=serial-number=HE0123ABC"),
                        s("=current-firmware=7.16.2"),
                    ]),
                )
                .await;
                reply(&writer, &tagged(vec![s("!done")])).await;
            }
            "/system/package/print" => {
                for (name, disabled) in [
                    ("routeros", "false"),
                    ("wifi-qcom", "false"),
                    ("container", "true"),
                ] {
                    reply(
                        &writer,
                        &tagged(vec![
                            s("!re"),
                            format!("=name={name}"),
                            s("=version=7.16.2"),
                            format!("=disabled={disabled}"),
                        ]),
                    )
                    .await;
                }
                reply(&writer, &tagged(vec![s("!done")])).await;
            }
            "/interface/print" => {
                let proplist: Option<Vec<String>> = a
                    .get(".proplist")
                    .map(|p| p.split(',').map(str::to_string).collect());
                let type_filter = word_with(&words, b"?type=");
                let writer = writer.clone();
                let count = options.interfaces;
                // Send from a task so other commands interleave, as on a router.
                tokio::spawn(async move {
                    for i in 0..count {
                        let kind = if i.is_multiple_of(4) { "wlan" } else { "ether" };
                        if type_filter.as_deref().is_some_and(|t| t != kind) {
                            continue;
                        }
                        let all = [
                            (".id", format!("*{:X}", i + 1)),
                            ("name", format!("{kind}{i}")),
                            ("type", kind.to_string()),
                            ("running", "true".to_string()),
                            ("rx-byte", (i * 1000).to_string()),
                            ("tx-byte", (i * 2000).to_string()),
                            ("comment", "uplink=primary".to_string()),
                        ];
                        let mut sentence = vec![s("!re")];
                        for (k, v) in all {
                            if proplist.as_ref().is_none_or(|p| p.iter().any(|x| x == k)) {
                                sentence.push(format!("={k}={v}"));
                            }
                        }
                        if let Some(t) = &tag {
                            sentence.push(format!(".tag={t}"));
                        }
                        reply(&writer, &sentence).await;
                    }
                    let mut done = vec![s("!done")];
                    if let Some(t) = &tag {
                        done.push(format!(".tag={t}"));
                    }
                    reply(&writer, &done).await;
                });
            }
            "/interface/listen" => {
                let (stop_tx, mut stop_rx) = oneshot::channel();
                if let Some(t) = &tag {
                    listeners.lock().await.insert(t.clone(), stop_tx);
                }
                let writer = writer.clone();
                let tag = tag.clone();
                tokio::spawn(async move {
                    let t = tag.map(|t| format!(".tag={t}")).unwrap_or_default();
                    let mut i = 0;
                    loop {
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            () = tokio::time::sleep(Duration::from_millis(20)) => {
                                reply(&writer, &[s("!re"), format!("=event={i}"), t.clone()]).await;
                                i += 1;
                            }
                        }
                    }
                    reply(
                        &writer,
                        &[
                            s("!trap"),
                            s("=category=2"),
                            s("=message=interrupted"),
                            t.clone(),
                        ],
                    )
                    .await;
                    reply(&writer, &[s("!done"), t]).await;
                });
            }
            "/test/sleep" => {
                let ms: u64 = a.get("ms").and_then(|v| v.parse().ok()).unwrap_or(100);
                let writer = writer.clone();
                let stats = stats.clone();
                let done = tagged(vec![s("!done")]);
                tokio::spawn(async move {
                    let now = stats.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    stats.max_in_flight.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    stats.in_flight.fetch_sub(1, Ordering::SeqCst);
                    reply(&writer, &done).await;
                });
            }
            _ => {
                reply(
                    &writer,
                    &tagged(vec![s("!trap"), s("=message=no such command prefix")]),
                )
                .await;
                reply(&writer, &tagged(vec![s("!done")])).await;
            }
        }
    }
}

fn legacy_response(password: &str) -> String {
    let challenge: Vec<u8> = (0..CHALLENGE.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&CHALLENGE[i..i + 2], 16).unwrap())
        .collect();
    let mut md5 = Md5::new();
    md5.update([0_u8]);
    md5.update(password.as_bytes());
    md5.update(&challenge);
    let hex: String = md5.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("00{hex}")
}
