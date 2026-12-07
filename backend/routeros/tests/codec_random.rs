//! Randomised decoder tests (a dependency-free stand-in for fuzzing): the
//! decoder must never panic on arbitrary input, and every encoded sentence
//! must decode unchanged however the bytes are split. Seeds are fixed so
//! failures reproduce; set `ROUTEROS_FUZZ_ITERATIONS` for longer runs.
#![allow(clippy::unwrap_used)]

use isp_routeros::codec::{encode_sentence, Decoder, Limits};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn iterations(default: usize) -> usize {
    std::env::var("ROUTEROS_FUZZ_ITERATIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn feed_in_chunks(decoder: &mut Decoder, rng: &mut Rng, data: &[u8]) -> Option<Vec<Vec<Vec<u8>>>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let size = 1 + rng.below(data.len() - at).min(rng.below(4096) + 1);
        decoder.feed(&data[at..at + size]);
        at += size;
        loop {
            match decoder.next_sentence() {
                Ok(Some(s)) => out.push(s),
                Ok(None) => break,
                Err(_) => return None,
            }
        }
    }
    Some(out)
}

#[test]
fn arbitrary_bytes_never_panic_and_respect_limits() {
    let limits = Limits {
        max_word: 4096,
        max_words: 64,
        max_sentence: 16 * 1024,
    };
    let mut rng = Rng(0x5EED_0001);
    for _ in 0..iterations(5_000) {
        let len = rng.below(2048);
        let mut data = rng.bytes(len);
        // Bias towards plausible small length prefixes.
        for b in data.iter_mut().step_by(7) {
            *b &= 0x3F;
        }
        let mut decoder = Decoder::new(limits);
        if let Some(sentences) = feed_in_chunks(&mut decoder, &mut rng, &data) {
            for sentence in sentences {
                assert!(!sentence.is_empty() && sentence.len() <= limits.max_words);
                assert!(sentence
                    .iter()
                    .all(|w| !w.is_empty() && w.len() <= limits.max_word));
            }
        }
        assert!(decoder.buffered() <= data.len());
    }
}

#[test]
fn encoded_sentences_round_trip_through_any_chunking() {
    let mut rng = Rng(0x5EED_0002);
    for _ in 0..iterations(400) {
        let count = 1 + rng.below(6);
        let sentences: Vec<Vec<Vec<u8>>> = (0..count)
            .map(|_| {
                (0..1 + rng.below(12))
                    .map(|_| {
                        // Mostly short words, occasionally long enough for
                        // 2- and 3-byte length prefixes.
                        let len = match rng.below(20) {
                            0 => 0x4000 + rng.below(0x8000),
                            1..=3 => 0x80 + rng.below(0x3F00),
                            _ => 1 + rng.below(0x7F),
                        };
                        rng.bytes(len)
                    })
                    .collect()
            })
            .collect();
        let mut wire = Vec::new();
        for sentence in &sentences {
            encode_sentence(sentence, &mut wire);
        }
        let mut decoder = Decoder::default();
        let decoded = feed_in_chunks(&mut decoder, &mut rng, &wire).unwrap();
        assert_eq!(decoded, sentences);
        assert_eq!(decoder.buffered(), 0);
    }
}
