//! Errors. Messages never contain credentials or attribute values that might
//! be secret; router trap messages are passed through because operators need
//! them to diagnose configuration problems.

use std::time::Duration;

/// Malformed protocol data or a limit exceeded while decoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    #[error("reserved length prefix byte 0x{0:02x}")]
    ReservedLengthByte(u8),
    #[error("word of {length} bytes exceeds the {limit}-byte limit")]
    WordTooLong { length: usize, limit: usize },
    #[error("sentence exceeds {limit} words")]
    TooManyWords { limit: usize },
    #[error("sentence exceeds {limit} bytes")]
    SentenceTooLarge { limit: usize },
    #[error("empty sentence")]
    EmptySentence,
}

/// Invalid command built by the caller (never sent).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("command path must start with '/' and contain no spaces or '='")]
    InvalidPath,
    #[error("attribute or property name {0:?} is not allowed")]
    InvalidName(String),
    #[error("words starting with '.' are reserved for the connection")]
    ReservedWord,
    #[error("request body exceeds the {limit}-byte limit")]
    BodyTooLarge { limit: usize },
    #[error("invalid REST request or configuration: {0}")]
    InvalidRest(&'static str),
}

/// A `!trap` reply: the router refused or failed the command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("router error{}: {message}", category.map(|c| format!(" (category {c})")).unwrap_or_default())]
pub struct Trap {
    /// RouterOS trap category: 0 missing item, 1 argument value failure,
    /// 2 execution interrupted, 3 scripting failure, 4 general failure,
    /// 5 API failure, 6 TTY failure, 7 `:return` value.
    pub category: Option<u8>,
    pub message: String,
}

impl Trap {
    /// The command was interrupted by `/cancel`.
    pub fn is_interrupted(&self) -> bool {
        self.category == Some(2)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Codec(#[from] CodecError),
    #[error("command: {0}")]
    Command(#[from] CommandError),
    #[error(transparent)]
    Trap(#[from] Trap),
    #[error("router closed the session: {0}")]
    Fatal(String),
    #[error("connection closed")]
    Closed,
    #[error("timed out after {0:?}")]
    Timeout(Duration),
    #[error("unexpected reply: {0}")]
    Protocol(String),
    #[error("too many rows (limit {0})")]
    TooManyRows(usize),
    #[error("response exceeds the {0}-byte limit")]
    ResponseTooLarge(usize),
    #[error("reply consumer stalled; command cancelled to protect the connection")]
    ConsumerStalled,
    #[error("TLS: {0}")]
    Tls(String),
    #[error("authentication failed")]
    AuthenticationFailed,
    #[error("router uses the pre-6.43 challenge login, which is disabled")]
    LegacyLoginRefused,
    #[error("router temporarily unavailable; next attempt in {0:?}")]
    Backoff(Duration),
}

impl Error {
    /// Whether the connection can no longer be used and must be replaced.
    pub fn is_connection_lost(&self) -> bool {
        matches!(
            self,
            Error::Io(_) | Error::Codec(_) | Error::Fatal(_) | Error::Closed
        )
    }
}

pub type Result<T> = std::result::Result<T, Error>;
