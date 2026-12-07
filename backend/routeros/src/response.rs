//! Replies from the router.
//!
//! Reply sentences start with `!re` (a data row), `!done` (command
//! finished), `!trap` (error; `!done` follows), `!fatal` (the router is
//! closing the session) or `!empty` (no rows, RouterOS 7.18+). Attribute words
//! are `=name=value`; the value may itself contain `=`. A `.tag=` word links
//! the reply to its command.
//!
//! Values are kept as bytes: RouterOS does not guarantee UTF-8 (comments and
//! names are often in a legacy code page).

use crate::codec::Words;
use crate::error::{Error, Trap};
use std::borrow::Cow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyKind {
    Re,
    Done,
    Trap,
    Fatal,
    Empty,
}

/// Name/value attributes of one reply, in the order received.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Row {
    attributes: Vec<(String, Vec<u8>)>,
}

impl std::fmt::Debug for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(
                self.attributes
                    .iter()
                    .map(|(k, v)| (k, String::from_utf8_lossy(v))),
            )
            .finish()
    }
}

impl Row {
    /// The value of `name` if present and valid UTF-8.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.get_bytes(name)
            .and_then(|v| std::str::from_utf8(v).ok())
    }

    /// The value of `name`, with invalid UTF-8 replaced.
    pub fn get_lossy(&self, name: &str) -> Option<Cow<'_, str>> {
        self.get_bytes(name).map(String::from_utf8_lossy)
    }

    pub fn get_bytes(&self, name: &str) -> Option<&[u8]> {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_slice())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.attributes
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    pub fn len(&self) -> usize {
        self.attributes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.attributes.is_empty()
    }

    /// Builds a row (used by tests and the mock router).
    pub fn from_pairs<K: Into<String>, V: Into<Vec<u8>>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self {
            attributes: pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }
}

/// One parsed reply sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub kind: ReplyKind,
    pub tag: Option<String>,
    pub row: Row,
    /// Words that are neither attributes nor the tag: for `!fatal`, the
    /// reason text.
    pub other: Vec<String>,
}

impl Reply {
    pub fn parse(words: Words) -> Result<Self, Error> {
        let mut words = words.into_iter();
        let kind = match words.next().as_deref() {
            Some(b"!re") => ReplyKind::Re,
            Some(b"!done") => ReplyKind::Done,
            Some(b"!trap") => ReplyKind::Trap,
            Some(b"!fatal") => ReplyKind::Fatal,
            Some(b"!empty") => ReplyKind::Empty,
            Some(other) => {
                return Err(Error::Protocol(format!(
                    "unknown reply word {:?}",
                    String::from_utf8_lossy(&other[..other.len().min(32)])
                )))
            }
            None => return Err(Error::Protocol("empty reply".into())),
        };
        let mut tag = None;
        let mut attributes = Vec::new();
        let mut other = Vec::new();
        for word in words {
            if let Some(value) = word.strip_prefix(b".tag=") {
                tag = Some(String::from_utf8_lossy(value).into_owned());
            } else if let Some(rest) = word.strip_prefix(b"=") {
                // "=name=value": the name ends at the next '='.
                let split = rest.iter().position(|b| *b == b'=');
                let (name, value) = match split {
                    Some(i) => (&rest[..i], rest[i + 1..].to_vec()),
                    None => (rest, Vec::new()),
                };
                attributes.push((String::from_utf8_lossy(name).into_owned(), value));
            } else {
                other.push(String::from_utf8_lossy(&word).into_owned());
            }
        }
        Ok(Self {
            kind,
            tag,
            row: Row { attributes },
            other,
        })
    }

    /// The trap carried by a `!trap` reply.
    pub fn trap(&self) -> Trap {
        Trap {
            category: self.row.get("category").and_then(|c| c.parse().ok()),
            message: self
                .row
                .get_lossy("message")
                .map(Cow::into_owned)
                .unwrap_or_else(|| "unknown error".into()),
        }
    }

    /// The reason given by a `!fatal` reply.
    pub fn fatal_reason(&self) -> String {
        self.other
            .first()
            .cloned()
            .or_else(|| self.row.get_lossy("message").map(Cow::into_owned))
            .unwrap_or_else(|| "no reason given".into())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn words(list: &[&[u8]]) -> Words {
        list.iter().map(|w| w.to_vec()).collect()
    }

    #[test]
    fn parses_data_rows_with_tags_and_equals_in_values() {
        let reply = Reply::parse(words(&[
            b"!re",
            b"=.id=*1",
            b"=name=ether1",
            b"=comment=a=b=c",
            b"=disabled=",
            b".tag=7",
        ]))
        .unwrap();
        assert_eq!(reply.kind, ReplyKind::Re);
        assert_eq!(reply.tag.as_deref(), Some("7"));
        assert_eq!(reply.row.get(".id"), Some("*1"));
        assert_eq!(reply.row.get("comment"), Some("a=b=c"));
        assert_eq!(reply.row.get("disabled"), Some(""));
        assert_eq!(reply.row.get("missing"), None);
    }

    #[test]
    fn non_utf8_values_are_kept() {
        let reply = Reply::parse(words(&[b"!re", b"=comment=caf\xe9"])).unwrap();
        assert_eq!(reply.row.get("comment"), None);
        assert_eq!(reply.row.get_bytes("comment"), Some(&b"caf\xe9"[..]));
        assert_eq!(reply.row.get_lossy("comment").unwrap(), "caf\u{fffd}");
    }

    #[test]
    fn traps_and_fatals() {
        let trap = Reply::parse(words(&[b"!trap", b"=category=2", b"=message=interrupted"]))
            .unwrap()
            .trap();
        assert!(trap.is_interrupted());
        assert_eq!(trap.message, "interrupted");
        let fatal = Reply::parse(words(&[b"!fatal", b"session terminated on request"])).unwrap();
        assert_eq!(fatal.kind, ReplyKind::Fatal);
        assert_eq!(fatal.fatal_reason(), "session terminated on request");
    }

    #[test]
    fn unknown_or_empty_replies_are_protocol_errors() {
        assert!(Reply::parse(words(&[b"!bogus"])).is_err());
        assert!(Reply::parse(Vec::new()).is_err());
        assert_eq!(
            Reply::parse(words(&[b"!empty"])).unwrap().kind,
            ReplyKind::Empty
        );
    }
}
