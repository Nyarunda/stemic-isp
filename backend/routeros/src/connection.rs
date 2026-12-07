//! One API session to one router, shared by many tasks.
//!
//! Every command carries a `.tag`, so several commands run over the same TCP
//! session at once. A reader task routes each reply to the command waiting
//! for it; a writer task sends commands in order. Nothing blocks on a slow
//! caller for long:
//!
//! * **Router protection:** at most `max_in_flight` commands run at once on a
//!   connection; further callers wait (up to the command timeout).
//! * **Backpressure:** each command has a bounded reply queue. If its caller
//!   stops reading for `consumer_stall`, that command alone is cancelled so
//!   the other commands on the connection keep flowing.
//! * **Timeouts and cancellation:** `execute` gives up after
//!   `command_timeout`; dropping an unfinished [`ReplyStream`] sends
//!   `/cancel` so the router stops the work.
//! * **Memory:** decoder limits bound each reply; `max_rows` bounds `execute`.
//!
//! Commands are never retried automatically: a write such as `/ip/address/add`
//! may already have been applied when a connection drops.

use crate::codec::{encode_sentence, Decoder, Limits};
use crate::command::Command;
use crate::error::{Error, Result, Trap};
use crate::response::{Reply, ReplyKind, Row};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

/// Per-connection limits and timeouts.
#[derive(Debug, Clone)]
pub struct ConnectionConfig {
    pub limits: Limits,
    /// Commands allowed to run on the router at once over this connection.
    pub max_in_flight: usize,
    /// Upper bound for one `execute` call, including waiting for a slot.
    pub command_timeout: Duration,
    /// Rows `execute` will collect before failing.
    pub max_rows: usize,
    /// Replies queued per command before its caller must read.
    pub reply_buffer: usize,
    /// How long a full reply queue may block the connection before that
    /// command is cancelled.
    pub consumer_stall: Duration,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            max_in_flight: 4,
            command_timeout: Duration::from_secs(30),
            max_rows: 100_000,
            reply_buffer: 256,
            consumer_stall: Duration::from_secs(5),
        }
    }
}

struct Route {
    replies: mpsc::Sender<Reply>,
    stalled: Arc<AtomicBool>,
}

#[derive(Default)]
struct Shared {
    routes: Mutex<HashMap<u32, Route>>,
    closed: AtomicBool,
    fatal: Mutex<Option<String>>,
}

impl Shared {
    fn close(&self, fatal: Option<String>) {
        if let Some(reason) = fatal {
            if let Ok(mut slot) = self.fatal.lock() {
                slot.get_or_insert(reason);
            }
        }
        self.closed.store(true, Ordering::SeqCst);
        // Dropping the senders ends every waiting command.
        if let Ok(mut routes) = self.routes.lock() {
            routes.clear();
        }
    }

    fn closed_error(&self) -> Error {
        match self.fatal.lock().ok().and_then(|f| f.clone()) {
            Some(reason) => Error::Fatal(reason),
            None => Error::Closed,
        }
    }

    fn remove(&self, tag: u32) {
        if let Ok(mut routes) = self.routes.lock() {
            routes.remove(&tag);
        }
    }
}

struct Inner {
    shared: Arc<Shared>,
    outgoing: mpsc::Sender<Vec<u8>>,
    next_tag: AtomicU32,
    slots: Arc<Semaphore>,
    config: ConnectionConfig,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.close(None);
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// A shared API session. Cloning is cheap; the session closes when the last
/// clone is dropped.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

/// The result of `execute`: data rows and the attributes of `!done`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub rows: Vec<Row>,
    pub done: Row,
}

impl Connection {
    /// Starts a session over an established stream (TCP, TLS or a test pipe).
    /// Must be called inside a Tokio runtime.
    pub fn new<S>(stream: S, config: ConnectionConfig) -> Self
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (reader, writer) = tokio::io::split(stream);
        let shared = Arc::new(Shared::default());
        let (outgoing, queue) = mpsc::channel::<Vec<u8>>(64);
        let read_task = tokio::spawn(read_loop(
            reader,
            shared.clone(),
            outgoing.clone(),
            config.clone(),
        ));
        let write_task = tokio::spawn(write_loop(writer, queue, shared.clone()));
        Self {
            inner: Arc::new(Inner {
                shared,
                outgoing,
                next_tag: AtomicU32::new(1),
                slots: Arc::new(Semaphore::new(config.max_in_flight.max(1))),
                config,
                tasks: [read_task, write_task],
            }),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.shared.closed.load(Ordering::SeqCst)
    }

    /// Whether two handles share one session.
    pub fn same_session(&self, other: &Connection) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn config(&self) -> &ConnectionConfig {
        &self.inner.config
    }

    /// Runs a command to completion and returns its rows. A `!trap` becomes
    /// `Error::Trap`.
    pub async fn execute(&self, command: &Command) -> Result<Response> {
        let timeout = self.inner.config.command_timeout;
        let max_rows = self.inner.config.max_rows;
        let run = async {
            let mut stream = self.stream(command).await?;
            let mut rows = Vec::new();
            while let Some(row) = stream.next().await? {
                if rows.len() >= max_rows {
                    return Err(Error::TooManyRows(max_rows));
                }
                rows.push(row);
            }
            Ok(Response {
                rows,
                done: stream.done.take().unwrap_or_default(),
            })
        };
        tokio::time::timeout(timeout, run)
            .await
            .map_err(|_| Error::Timeout(timeout))?
    }

    /// Starts a command and returns its replies as they arrive, for long
    /// listings and `listen`/`follow` commands. Waits for a free slot for at
    /// most the command timeout.
    pub async fn stream(&self, command: &Command) -> Result<ReplyStream> {
        let inner = &self.inner;
        if self.is_closed() {
            return Err(inner.shared.closed_error());
        }
        let timeout = inner.config.command_timeout;
        let slot = tokio::time::timeout(timeout, inner.slots.clone().acquire_owned())
            .await
            .map_err(|_| Error::Timeout(timeout))?
            .map_err(|_| Error::Closed)?;
        let tag = inner.next_tag.fetch_add(1, Ordering::Relaxed);
        let (replies, receiver) = mpsc::channel(inner.config.reply_buffer.max(1));
        let stalled = Arc::new(AtomicBool::new(false));
        {
            let mut routes = inner.shared.routes.lock().map_err(|_| Error::Closed)?;
            // Checked under the lock: `close` clears routes while holding it.
            if inner.shared.closed.load(Ordering::SeqCst) {
                return Err(inner.shared.closed_error());
            }
            routes.insert(
                tag,
                Route {
                    replies,
                    stalled: stalled.clone(),
                },
            );
        }
        let mut wire = Vec::new();
        encode_sentence(&command.words_with_tag(tag), &mut wire);
        if inner.outgoing.send(wire).await.is_err() {
            inner.shared.remove(tag);
            return Err(inner.shared.closed_error());
        }
        tracing::trace!(tag, path = command.path(), "command sent");
        Ok(ReplyStream {
            connection: self.clone(),
            replies: receiver,
            tag,
            stalled,
            trap: None,
            done: None,
            finished: false,
            _slot: slot,
        })
    }

    fn send_cancel(&self, tag: u32) {
        let mut wire = Vec::new();
        encode_sentence(
            &[b"/cancel".to_vec(), format!("=tag={tag}").into_bytes()],
            &mut wire,
        );
        // Best effort: if the queue is full or closed the router will finish
        // the command on its own and its replies are discarded.
        let _ = self.inner.outgoing.try_send(wire);
    }
}

/// Replies to one command. Dropping it before the end cancels the command.
pub struct ReplyStream {
    connection: Connection,
    replies: mpsc::Receiver<Reply>,
    tag: u32,
    stalled: Arc<AtomicBool>,
    trap: Option<Trap>,
    done: Option<Row>,
    finished: bool,
    _slot: OwnedSemaphorePermit,
}

impl ReplyStream {
    /// The next data row; `Ok(None)` when the command has finished.
    pub async fn next(&mut self) -> Result<Option<Row>> {
        if self.finished {
            return Ok(None);
        }
        loop {
            let Some(reply) = self.replies.recv().await else {
                self.finished = true;
                if self.stalled.load(Ordering::SeqCst) {
                    return Err(Error::ConsumerStalled);
                }
                return Err(self.connection.inner.shared.closed_error());
            };
            match reply.kind {
                ReplyKind::Re => return Ok(Some(reply.row)),
                ReplyKind::Empty => {}
                // `!done` follows a trap; report the trap then.
                ReplyKind::Trap => {
                    self.trap.get_or_insert_with(|| reply.trap());
                }
                ReplyKind::Done => {
                    self.finished = true;
                    self.done = Some(reply.row);
                    return match self.trap.take() {
                        Some(trap) => Err(Error::Trap(trap)),
                        None => Ok(None),
                    };
                }
                ReplyKind::Fatal => {
                    self.finished = true;
                    return Err(Error::Fatal(reply.fatal_reason()));
                }
            }
        }
    }

    /// Asks the router to stop the command and waits for it to confirm.
    pub async fn cancel(mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.connection.send_cancel(self.tag);
        loop {
            match self.next().await {
                Ok(Some(_)) => {}
                Ok(None) => return Ok(()),
                Err(Error::Trap(trap)) if trap.is_interrupted() => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    pub fn tag(&self) -> u32 {
        self.tag
    }
}

impl Drop for ReplyStream {
    fn drop(&mut self) {
        self.connection.inner.shared.remove(self.tag);
        if !self.finished && !self.connection.is_closed() {
            self.connection.send_cancel(self.tag);
        }
    }
}

async fn write_loop<W: AsyncWrite>(
    writer: W,
    mut queue: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) {
    tokio::pin!(writer);
    while let Some(sentence) = queue.recv().await {
        // Flush each command: a TLS stream may hold records until flushed.
        let written = async {
            writer.write_all(&sentence).await?;
            writer.flush().await
        };
        if let Err(error) = written.await {
            tracing::debug!(%error, "router connection write failed");
            break;
        }
    }
    shared.close(None);
}

async fn read_loop<R: AsyncRead>(
    reader: R,
    shared: Arc<Shared>,
    outgoing: mpsc::Sender<Vec<u8>>,
    config: ConnectionConfig,
) {
    tokio::pin!(reader);
    let mut decoder = Decoder::new(config.limits);
    let mut chunk = vec![0_u8; 16 * 1024];
    let reason = 'session: loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break 'session None,
            Ok(n) => decoder.feed(&chunk[..n]),
            Err(error) => {
                tracing::debug!(%error, "router connection read failed");
                break 'session None;
            }
        }
        loop {
            let words = match decoder.next_sentence() {
                Ok(Some(words)) => words,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "invalid data from router; closing connection");
                    break 'session Some(format!("protocol error: {error}"));
                }
            };
            let reply = match Reply::parse(words) {
                Ok(reply) => reply,
                Err(error) => {
                    tracing::warn!(%error, "unexpected reply from router; closing connection");
                    break 'session Some(error.to_string());
                }
            };
            if reply.kind == ReplyKind::Fatal {
                break 'session Some(reply.fatal_reason());
            }
            dispatch(reply, &shared, &outgoing, &config).await;
        }
    };
    shared.close(reason);
}

async fn dispatch(
    reply: Reply,
    shared: &Shared,
    outgoing: &mpsc::Sender<Vec<u8>>,
    config: &ConnectionConfig,
) {
    let Some(tag) = reply.tag.as_deref().and_then(|t| t.parse::<u32>().ok()) else {
        // Untagged replies answer `/cancel`; nothing waits for them.
        tracing::trace!(kind = ?reply.kind, "untagged reply ignored");
        return;
    };
    let route = shared.routes.lock().ok().and_then(|routes| {
        routes
            .get(&tag)
            .map(|r| (r.replies.clone(), r.stalled.clone()))
    });
    // Replies for cancelled or finished commands are discarded.
    let Some((replies, stalled)) = route else {
        return;
    };
    let finished = reply.kind == ReplyKind::Done;
    match tokio::time::timeout(config.consumer_stall, replies.send(reply)).await {
        Ok(Ok(())) => {
            if finished {
                shared.remove(tag);
            }
        }
        // The caller dropped its stream; Drop already sent `/cancel`.
        Ok(Err(_)) => shared.remove(tag),
        Err(_) => {
            tracing::warn!(tag, "reply consumer stalled; cancelling its command");
            stalled.store(true, Ordering::SeqCst);
            shared.remove(tag);
            let mut wire = Vec::new();
            encode_sentence(
                &[b"/cancel".to_vec(), format!("=tag={tag}").into_bytes()],
                &mut wire,
            );
            let _ = outgoing.try_send(wire);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::codec::Words;

    /// A scripted router on the other end of an in-memory pipe.
    async fn read_command(decoder: &mut Decoder, io: &mut tokio::io::DuplexStream) -> Words {
        let mut buf = [0_u8; 4096];
        loop {
            if let Some(words) = decoder.next_sentence().unwrap() {
                return words;
            }
            let n = io.read(&mut buf).await.unwrap();
            assert!(n > 0, "client hung up");
            decoder.feed(&buf[..n]);
        }
    }

    fn tag_of(words: &Words) -> String {
        words
            .iter()
            .find_map(|w| w.strip_prefix(b".tag="))
            .map(|t| String::from_utf8_lossy(t).into_owned())
            .unwrap()
    }

    async fn send(io: &mut tokio::io::DuplexStream, words: &[&str]) {
        let mut wire = Vec::new();
        encode_sentence(words, &mut wire);
        io.write_all(&wire).await.unwrap();
    }

    #[tokio::test]
    async fn interleaved_replies_reach_the_right_command() {
        let (client, mut router) = tokio::io::duplex(64 * 1024);
        let conn = Connection::new(client, ConnectionConfig::default());
        let a = Command::new("/a").unwrap();
        let b = Command::new("/b").unwrap();
        let (ra, rb) = (conn.clone(), conn.clone());
        let ta = tokio::spawn(async move { ra.execute(&a).await });
        let tb = tokio::spawn(async move { rb.execute(&b).await });
        let mut decoder = Decoder::default();
        let first = read_command(&mut decoder, &mut router).await;
        let second = read_command(&mut decoder, &mut router).await;
        let (tag_a, tag_b) = if first[0] == b"/a" {
            (tag_of(&first), tag_of(&second))
        } else {
            (tag_of(&second), tag_of(&first))
        };
        let ta_tag = format!(".tag={tag_a}");
        let tb_tag = format!(".tag={tag_b}");
        send(&mut router, &["!re", "=n=b1", &tb_tag]).await;
        send(&mut router, &["!re", "=n=a1", &ta_tag]).await;
        send(&mut router, &["!done", &tb_tag]).await;
        send(&mut router, &["!re", "=n=a2", &ta_tag]).await;
        send(&mut router, &["!done", &ta_tag]).await;
        let a = ta.await.unwrap().unwrap();
        let b = tb.await.unwrap().unwrap();
        let names = |r: &Response| {
            r.rows
                .iter()
                .map(|r| r.get("n").unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&a), ["a1", "a2"]);
        assert_eq!(names(&b), ["b1"]);
    }

    #[tokio::test]
    async fn trap_is_reported_after_done() {
        let (client, mut router) = tokio::io::duplex(4096);
        let conn = Connection::new(client, ConnectionConfig::default());
        let task = tokio::spawn({
            let conn = conn.clone();
            async move { conn.execute(&Command::new("/bad").unwrap()).await }
        });
        let mut decoder = Decoder::default();
        let tag = format!(
            ".tag={}",
            tag_of(&read_command(&mut decoder, &mut router).await)
        );
        send(&mut router, &["!trap", "=message=no such command", &tag]).await;
        send(&mut router, &["!done", &tag]).await;
        match task.await.unwrap() {
            Err(Error::Trap(trap)) => assert_eq!(trap.message, "no such command"),
            other => panic!("{other:?}"),
        }
        assert!(!conn.is_closed(), "a trap does not end the session");
    }

    #[tokio::test]
    async fn fatal_and_eof_fail_pending_commands() {
        let (client, mut router) = tokio::io::duplex(4096);
        let conn = Connection::new(client, ConnectionConfig::default());
        let task = tokio::spawn({
            let conn = conn.clone();
            async move { conn.execute(&Command::new("/x").unwrap()).await }
        });
        let mut decoder = Decoder::default();
        read_command(&mut decoder, &mut router).await;
        send(&mut router, &["!fatal", "session terminated on request"]).await;
        match task.await.unwrap() {
            Err(Error::Fatal(reason)) => assert_eq!(reason, "session terminated on request"),
            other => panic!("{other:?}"),
        }
        assert!(conn.is_closed());
        assert!(matches!(
            conn.execute(&Command::new("/y").unwrap()).await,
            Err(Error::Fatal(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_cancels_the_command_on_the_router() {
        let config = ConnectionConfig {
            command_timeout: Duration::from_secs(2),
            ..ConnectionConfig::default()
        };
        let (client, mut router) = tokio::io::duplex(4096);
        let conn = Connection::new(client, config);
        let task = tokio::spawn({
            let conn = conn.clone();
            async move { conn.execute(&Command::new("/slow").unwrap()).await }
        });
        let mut decoder = Decoder::default();
        let sent = read_command(&mut decoder, &mut router).await;
        let tag = tag_of(&sent);
        assert!(matches!(task.await.unwrap(), Err(Error::Timeout(_))));
        let cancel = read_command(&mut decoder, &mut router).await;
        assert_eq!(cancel[0], b"/cancel");
        assert_eq!(cancel[1], format!("=tag={tag}").into_bytes());
        // Late replies for the cancelled tag are discarded harmlessly.
        let t = format!(".tag={tag}");
        send(
            &mut router,
            &["!trap", "=category=2", "=message=interrupted", &t],
        )
        .await;
        send(&mut router, &["!done", &t]).await;
        assert!(!conn.is_closed());
    }

    #[tokio::test]
    async fn in_flight_commands_are_bounded() {
        let config = ConnectionConfig {
            max_in_flight: 2,
            command_timeout: Duration::from_millis(300),
            ..ConnectionConfig::default()
        };
        let (client, _router) = tokio::io::duplex(4096);
        let conn = Connection::new(client, config);
        let cmd = Command::new("/hold").unwrap();
        let _one = conn.stream(&cmd).await.unwrap();
        let _two = conn.stream(&cmd).await.unwrap();
        assert!(matches!(conn.stream(&cmd).await, Err(Error::Timeout(_))));
        drop(_one);
        assert!(conn.stream(&cmd).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_consumer_is_cancelled_without_blocking_others() {
        let config = ConnectionConfig {
            reply_buffer: 2,
            consumer_stall: Duration::from_secs(1),
            ..ConnectionConfig::default()
        };
        let (client, mut router) = tokio::io::duplex(64 * 1024);
        let conn = Connection::new(client, config);
        let mut slow = conn
            .stream(&Command::new("/listen").unwrap())
            .await
            .unwrap();
        let mut decoder = Decoder::default();
        let slow_tag = format!(
            ".tag={}",
            tag_of(&read_command(&mut decoder, &mut router).await)
        );
        for i in 0..5 {
            send(&mut router, &["!re", &format!("=i={i}"), &slow_tag]).await;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        // The connection still serves other commands.
        let other = tokio::spawn({
            let conn = conn.clone();
            async move { conn.execute(&Command::new("/fast").unwrap()).await }
        });
        let mut next = read_command(&mut decoder, &mut router).await;
        if next[0] == b"/cancel" {
            next = read_command(&mut decoder, &mut router).await;
        }
        let fast_tag = format!(".tag={}", tag_of(&next));
        send(&mut router, &["!done", &fast_tag]).await;
        assert!(other.await.unwrap().is_ok());
        // The slow consumer gets what was queued, then the stall error.
        let mut got = 0;
        let error = loop {
            match slow.next().await {
                Ok(Some(_)) => got += 1,
                Ok(None) => panic!("should not finish normally"),
                Err(error) => break error,
            }
        };
        assert_eq!(got, 2);
        assert!(matches!(error, Error::ConsumerStalled), "{error:?}");
    }
}
