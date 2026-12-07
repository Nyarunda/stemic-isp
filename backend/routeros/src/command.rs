//! Commands to send to the router.
//!
//! ```
//! use isp_routeros::Command;
//! let cmd = Command::new("/interface/print")?
//!     .proplist(&["name", "running", "rx-byte"])?
//!     .query_eq("type", "ether")?;
//! # Ok::<(), isp_routeros::CommandError>(())
//! ```
//!
//! Requesting only the properties you need (`.proplist`) cuts router CPU and
//! traffic; filtering with queries keeps rows on the router.

use crate::error::CommandError;
use std::fmt;

#[derive(Clone)]
pub struct Command {
    words: Vec<Vec<u8>>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn check_name(name: &str) -> Result<(), CommandError> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(CommandError::InvalidName(name.chars().take(64).collect()))
    }
}

/// Attribute names whose values are hidden from `Debug` output.
fn is_secret(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    ["password", "secret", "passphrase", "key", "response"]
        .iter()
        .any(|s| name.contains(s))
}

impl Command {
    /// A command such as `/interface/print` or `/ip/address/add`.
    pub fn new(path: &str) -> Result<Self, CommandError> {
        let valid = path.len() > 1
            && path.starts_with('/')
            && path
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'=' && b != b'?');
        if !valid {
            return Err(CommandError::InvalidPath);
        }
        Ok(Self {
            words: vec![path.as_bytes().to_vec()],
        })
    }

    /// `=name=value`. Values may be any bytes.
    pub fn attr(mut self, name: &str, value: impl AsRef<[u8]>) -> Result<Self, CommandError> {
        check_name(name)?;
        if name.starts_with('.') && name != ".id" && name != ".proplist" {
            return Err(CommandError::ReservedWord);
        }
        let value = value.as_ref();
        let mut word = Vec::with_capacity(name.len() + value.len() + 2);
        word.push(b'=');
        word.extend_from_slice(name.as_bytes());
        word.push(b'=');
        word.extend_from_slice(value);
        self.words.push(word);
        Ok(self)
    }

    /// Return only these properties.
    pub fn proplist(self, names: &[&str]) -> Result<Self, CommandError> {
        for name in names {
            check_name(name)?;
        }
        self.attr(".proplist", names.join(","))
    }

    /// Query `?name=value`: rows whose property equals the value.
    pub fn query_eq(self, name: &str, value: impl AsRef<[u8]>) -> Result<Self, CommandError> {
        check_name(name)?;
        let mut word = format!("?{name}=").into_bytes();
        word.extend_from_slice(value.as_ref());
        Ok(self.raw_query(word))
    }

    /// Query `?name`: rows that have the property.
    pub fn query_has(self, name: &str) -> Result<Self, CommandError> {
        check_name(name)?;
        Ok(self.raw_query(format!("?{name}").into_bytes()))
    }

    /// Query `?-name`: rows that lack the property.
    pub fn query_lacks(self, name: &str) -> Result<Self, CommandError> {
        check_name(name)?;
        Ok(self.raw_query(format!("?-{name}").into_bytes()))
    }

    /// Query `?<name=value` or `?>name=value`.
    pub fn query_cmp(
        self,
        name: &str,
        less_than: bool,
        value: impl AsRef<[u8]>,
    ) -> Result<Self, CommandError> {
        check_name(name)?;
        let mut word = format!("?{}{name}=", if less_than { '<' } else { '>' }).into_bytes();
        word.extend_from_slice(value.as_ref());
        Ok(self.raw_query(word))
    }

    /// Stack operation `?#...` combining previous query results
    /// (`|` or, `&` and, `!` not, `.` duplicate, digits select items).
    pub fn query_op(self, ops: &str) -> Result<Self, CommandError> {
        let valid = !ops.is_empty()
            && ops
                .bytes()
                .all(|b| matches!(b, b'|' | b'&' | b'!' | b'.') || b.is_ascii_digit());
        if !valid {
            return Err(CommandError::InvalidName(ops.chars().take(64).collect()));
        }
        Ok(self.raw_query(format!("?#{ops}").into_bytes()))
    }

    fn raw_query(mut self, word: Vec<u8>) -> Self {
        self.words.push(word);
        self
    }

    /// The command path, for logs and metrics.
    pub fn path(&self) -> &str {
        std::str::from_utf8(&self.words[0]).unwrap_or("/")
    }

    /// Words to send, with the connection's tag appended.
    pub(crate) fn words_with_tag(&self, tag: u32) -> Vec<Vec<u8>> {
        let mut words = self.words.clone();
        words.push(format!(".tag={tag}").into_bytes());
        words
    }

    pub fn words(&self) -> &[Vec<u8>] {
        &self.words
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut list = f.debug_list();
        for word in &self.words {
            let redact = word.first() == Some(&b'=')
                && word[1..]
                    .iter()
                    .position(|b| *b == b'=')
                    .is_some_and(|end| is_secret(&word[1..=end]));
            if redact {
                let end = word[1..].iter().position(|b| *b == b'=').unwrap_or(0) + 1;
                list.entry(&format!(
                    "{}=<redacted>",
                    String::from_utf8_lossy(&word[..end])
                ));
            } else {
                list.entry(&String::from_utf8_lossy(word));
            }
        }
        list.finish()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn strings(cmd: &Command) -> Vec<String> {
        cmd.words()
            .iter()
            .map(|w| String::from_utf8_lossy(w).into_owned())
            .collect()
    }

    #[test]
    fn builds_words() {
        let cmd = Command::new("/ip/hotspot/active/print")
            .unwrap()
            .proplist(&[".id", "user", "uptime"])
            .unwrap()
            .query_eq("server", "hs1")
            .unwrap()
            .query_has("address")
            .unwrap()
            .query_lacks("blocked")
            .unwrap()
            .query_cmp("bytes-in", false, "1000")
            .unwrap()
            .query_op("&|")
            .unwrap();
        assert_eq!(
            strings(&cmd),
            [
                "/ip/hotspot/active/print",
                "=.proplist=.id,user,uptime",
                "?server=hs1",
                "?address",
                "?-blocked",
                "?>bytes-in=1000",
                "?#&|",
            ]
        );
        assert_eq!(
            strings(&Command {
                words: cmd.words_with_tag(42)
            })
            .last()
            .unwrap(),
            ".tag=42"
        );
    }

    #[test]
    fn rejects_bad_paths_names_and_reserved_words() {
        for path in ["", "/", "interface/print", "/a b", "/a=b", "/a?b"] {
            assert_eq!(
                Command::new(path).err(),
                Some(CommandError::InvalidPath),
                "{path:?}"
            );
        }
        let cmd = Command::new("/x").unwrap();
        assert!(cmd.clone().attr("a=b", "v").is_err());
        assert!(cmd.clone().attr("", "v").is_err());
        assert!(cmd.clone().attr("bad name", "v").is_err());
        assert_eq!(
            cmd.clone().attr(".tag", "1").err(),
            Some(CommandError::ReservedWord)
        );
        assert!(cmd.clone().attr(".id", "*1").is_ok());
        assert!(cmd.clone().query_op("x").is_err());
        assert!(cmd.proplist(&["ok", "not ok"]).is_err());
    }

    #[test]
    fn debug_output_hides_secrets() {
        let cmd = Command::new("/ppp/secret/add")
            .unwrap()
            .attr("name", "alice")
            .unwrap()
            .attr("password", "hunter2")
            .unwrap()
            .attr("secret", "s3")
            .unwrap();
        let shown = format!("{cmd:?}");
        assert!(shown.contains("=name=alice"));
        assert!(shown.contains("=password=<redacted>"));
        assert!(!shown.contains("hunter2") && !shown.contains("s3\""));
    }
}
