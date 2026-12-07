//! RouterOS API wire format.
//!
//! A sentence is a sequence of words ended by a zero-length word. Each word
//! is a length prefix followed by that many bytes:
//!
//! | length              | prefix                        |
//! |---------------------|-------------------------------|
//! | < 0x80              | 1 byte                        |
//! | < 0x4000            | 2 bytes, top bits `10`        |
//! | < 0x20_0000         | 3 bytes, top bits `110`       |
//! | < 0x1000_0000       | 4 bytes, top bits `1110`      |
//! | otherwise           | `0xF0` then 4 bytes           |
//!
//! First bytes `0xF8..=0xFF` are reserved control bytes and are rejected.
//!
//! The decoder is incremental: feed it bytes as they arrive and take whole
//! sentences out. It never rescans data it has already parsed and enforces
//! word, word-count and sentence-size limits before buffering, so a hostile
//! peer cannot make it allocate without bound.

use crate::error::CodecError;

/// A decoded sentence: its words, without the terminating empty word.
pub type Words = Vec<Vec<u8>>;

/// Decoder limits. The defaults fit large `print` replies and scripts while
/// bounding memory per connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_word: usize,
    pub max_words: usize,
    pub max_sentence: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_word: 1 << 20,
            max_words: 4096,
            max_sentence: 4 << 20,
        }
    }
}

/// Appends the length prefix for `len` to `out`.
pub fn encode_length(len: usize, out: &mut Vec<u8>) {
    // Lengths beyond u32 cannot be represented; sentences are far smaller
    // because callers build them from bounded words.
    let len = u32::try_from(len).unwrap_or(u32::MAX);
    match len {
        0..=0x7F => out.push(len as u8),
        0x80..=0x3FFF => out.extend_from_slice(&((len | 0x8000) as u16).to_be_bytes()),
        0x4000..=0x1F_FFFF => out.extend_from_slice(&(len | 0xC0_0000).to_be_bytes()[1..]),
        0x20_0000..=0x0FFF_FFFF => out.extend_from_slice(&(len | 0xE000_0000).to_be_bytes()),
        _ => {
            out.push(0xF0);
            out.extend_from_slice(&len.to_be_bytes());
        }
    }
}

/// Decodes a length prefix at the start of `buf`: `Ok(None)` if more bytes
/// are needed, otherwise the length and the prefix size.
pub fn decode_length(buf: &[u8]) -> Result<Option<(usize, usize)>, CodecError> {
    let Some(&first) = buf.first() else {
        return Ok(None);
    };
    let size = match first {
        0x00..=0x7F => return Ok(Some((usize::from(first), 1))),
        0x80..=0xBF => 2,
        0xC0..=0xDF => 3,
        0xE0..=0xEF => 4,
        0xF0 => 5,
        reserved => return Err(CodecError::ReservedLengthByte(reserved)),
    };
    if buf.len() < size {
        return Ok(None);
    }
    let value = match size {
        2 => u32::from(u16::from_be_bytes([first & 0x3F, buf[1]])),
        3 => u32::from_be_bytes([0, first & 0x1F, buf[1], buf[2]]),
        4 => u32::from_be_bytes([first & 0x0F, buf[1], buf[2], buf[3]]),
        _ => u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]),
    };
    Ok(Some((value as usize, size)))
}

/// Appends one encoded sentence (words plus terminator) to `out`.
pub fn encode_sentence<W: AsRef<[u8]>>(words: &[W], out: &mut Vec<u8>) {
    for word in words {
        let word = word.as_ref();
        encode_length(word.len(), out);
        out.extend_from_slice(word);
    }
    out.push(0);
}

/// Incremental sentence decoder with a reusable input buffer.
#[derive(Debug, Default)]
pub struct Decoder {
    limits: Limits,
    buffer: Vec<u8>,
    /// Bytes of `buffer` already parsed into `words`.
    offset: usize,
    words: Words,
    sentence_bytes: usize,
}

impl Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Adds received bytes.
    pub fn feed(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    /// Bytes buffered but not yet returned as part of a sentence.
    pub fn buffered(&self) -> usize {
        self.buffer.len() - self.offset + self.sentence_bytes
    }

    /// The next complete sentence, if one has arrived.
    ///
    /// A zero-length sentence (a stray terminator) is skipped, as RouterOS
    /// clients conventionally do. After an error the decoder must be
    /// discarded with its connection: the stream position is unknown.
    pub fn next_sentence(&mut self) -> Result<Option<Words>, CodecError> {
        loop {
            let Some((length, prefix)) = decode_length(&self.buffer[self.offset..])? else {
                self.compact();
                return Ok(None);
            };
            if length == 0 {
                self.offset += prefix;
                if self.words.is_empty() {
                    continue;
                }
                self.sentence_bytes = 0;
                let sentence = std::mem::take(&mut self.words);
                self.compact_if_drained();
                return Ok(Some(sentence));
            }
            if length > self.limits.max_word {
                return Err(CodecError::WordTooLong {
                    length,
                    limit: self.limits.max_word,
                });
            }
            if self.words.len() >= self.limits.max_words {
                return Err(CodecError::TooManyWords {
                    limit: self.limits.max_words,
                });
            }
            if self.sentence_bytes + length > self.limits.max_sentence {
                return Err(CodecError::SentenceTooLarge {
                    limit: self.limits.max_sentence,
                });
            }
            let start = self.offset + prefix;
            let Some(word) = self.buffer.get(start..start + length) else {
                self.compact();
                return Ok(None);
            };
            self.words.push(word.to_vec());
            self.sentence_bytes += length;
            self.offset = start + length;
        }
    }

    /// Drops parsed bytes so the buffer holds only unparsed input.
    fn compact(&mut self) {
        if self.offset > 0 {
            self.buffer.drain(..self.offset);
            self.offset = 0;
        }
    }

    fn compact_if_drained(&mut self) {
        if self.offset == self.buffer.len() {
            self.buffer.clear();
            self.offset = 0;
            // Release a buffer grown by one unusually large reply.
            if self.buffer.capacity() > 64 * 1024 {
                self.buffer.shrink_to(8 * 1024);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn length_bytes(len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        encode_length(len, &mut out);
        out
    }

    #[test]
    fn length_prefixes_match_the_protocol() {
        assert_eq!(length_bytes(0), [0x00]);
        assert_eq!(length_bytes(0x7F), [0x7F]);
        assert_eq!(length_bytes(0x80), [0x80, 0x80]);
        assert_eq!(length_bytes(0x3FFF), [0xBF, 0xFF]);
        assert_eq!(length_bytes(0x4000), [0xC0, 0x40, 0x00]);
        assert_eq!(length_bytes(0x1F_FFFF), [0xDF, 0xFF, 0xFF]);
        assert_eq!(length_bytes(0x20_0000), [0xE0, 0x20, 0x00, 0x00]);
        assert_eq!(length_bytes(0x0FFF_FFFF), [0xEF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(length_bytes(0x1000_0000), [0xF0, 0x10, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn lengths_round_trip_at_every_boundary() {
        for len in [
            0,
            1,
            0x7F,
            0x80,
            0x3FFF,
            0x4000,
            0x1F_FFFF,
            0x20_0000,
            0x0FFF_FFFF,
            0x1000_0000,
            0xFFFF_FFFF,
        ] {
            let bytes = length_bytes(len);
            assert_eq!(
                decode_length(&bytes).unwrap(),
                Some((len, bytes.len())),
                "{len:#x}"
            );
            // Every strict prefix asks for more input.
            for cut in 0..bytes.len() {
                assert_eq!(decode_length(&bytes[..cut]).unwrap(), None);
            }
        }
    }

    #[test]
    fn reserved_prefix_bytes_are_rejected() {
        for byte in 0xF8..=0xFF {
            assert_eq!(
                decode_length(&[byte, 0, 0, 0, 0]),
                Err(CodecError::ReservedLengthByte(byte))
            );
        }
    }

    #[test]
    fn decodes_sentences_split_at_any_point() {
        let mut wire = Vec::new();
        encode_sentence(&["!re", "=name=ether1", &"x".repeat(300)], &mut wire);
        encode_sentence(&["!done"], &mut wire);
        for split in 0..=wire.len() {
            let mut decoder = Decoder::default();
            decoder.feed(&wire[..split]);
            let mut got = Vec::new();
            while let Some(s) = decoder.next_sentence().unwrap() {
                got.push(s);
            }
            decoder.feed(&wire[split..]);
            while let Some(s) = decoder.next_sentence().unwrap() {
                got.push(s);
            }
            assert_eq!(got.len(), 2, "split at {split}");
            assert_eq!(got[0][2].len(), 300);
            assert_eq!(got[1], vec![b"!done".to_vec()]);
            assert_eq!(decoder.buffered(), 0);
        }
    }

    #[test]
    fn stray_terminators_are_skipped() {
        let mut decoder = Decoder::default();
        decoder.feed(&[0, 0, 5, b'!', b'd', b'o', b'n', b'e', 0]);
        assert_eq!(
            decoder.next_sentence().unwrap(),
            Some(vec![b"!done".to_vec()])
        );
        assert_eq!(decoder.next_sentence().unwrap(), None);
    }

    #[test]
    fn limits_are_enforced_before_buffering() {
        let limits = Limits {
            max_word: 16,
            max_words: 3,
            max_sentence: 40,
        };
        let mut decoder = Decoder::new(limits);
        let mut wire = Vec::new();
        encode_length(1 << 30, &mut wire);
        decoder.feed(&wire);
        assert!(matches!(
            decoder.next_sentence(),
            Err(CodecError::WordTooLong { .. })
        ));

        let mut decoder = Decoder::new(limits);
        let mut wire = Vec::new();
        encode_sentence(&["a", "b", "c", "d"], &mut wire);
        decoder.feed(&wire);
        assert_eq!(
            decoder.next_sentence(),
            Err(CodecError::TooManyWords { limit: 3 })
        );

        let mut decoder = Decoder::new(limits);
        let mut wire = Vec::new();
        encode_sentence(&["x".repeat(16), "y".repeat(16), "z".repeat(16)], &mut wire);
        decoder.feed(&wire);
        assert_eq!(
            decoder.next_sentence(),
            Err(CodecError::SentenceTooLarge { limit: 40 })
        );
    }
}
