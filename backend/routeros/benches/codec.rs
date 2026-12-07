//! Codec throughput: encode and decode typical `!re` rows.
//!
//!   cargo bench -p isp-routeros --bench codec
//!
//! Prints time per row and throughput; numbers are for regression tracking
//! on one machine, not absolute claims.

use isp_routeros::codec::{encode_sentence, Decoder};
use isp_routeros::Reply;
use std::hint::black_box;
use std::time::Instant;

fn row(i: usize) -> Vec<String> {
    vec![
        "!re".into(),
        format!("=.id=*{i:X}"),
        format!("=name=hotspot-user-{i}"),
        format!(
            "=address=10.{}.{}.{}",
            (i >> 16) & 255,
            (i >> 8) & 255,
            i & 255
        ),
        format!(
            "=mac-address=AA:BB:CC:{:02X}:{:02X}:{:02X}",
            (i >> 16) & 255,
            (i >> 8) & 255,
            i & 255
        ),
        "=uptime=3h12m5s".into(),
        format!("=bytes-in={}", i * 1531),
        format!("=bytes-out={}", i * 9173),
        "=server=hs-oxywifi".into(),
        ".tag=17".into(),
    ]
}

fn main() {
    let rows: usize = std::env::args()
        .find_map(|a| a.strip_prefix("--rows=").and_then(|v| v.parse().ok()))
        .unwrap_or(200_000);
    let sentences: Vec<Vec<String>> = (0..rows).map(row).collect();

    let start = Instant::now();
    let mut wire = Vec::with_capacity(rows * 200);
    for s in &sentences {
        encode_sentence(s, &mut wire);
    }
    let encode = start.elapsed();

    let start = Instant::now();
    let mut decoder = Decoder::default();
    let mut decoded = 0;
    for chunk in wire.chunks(16 * 1024) {
        decoder.feed(chunk);
        while let Some(words) = decoder.next_sentence().expect("valid stream") {
            decoded += black_box(words).len();
        }
    }
    let decode = start.elapsed();

    let start = Instant::now();
    let mut decoder = Decoder::default();
    let mut parsed = 0;
    for chunk in wire.chunks(16 * 1024) {
        decoder.feed(chunk);
        while let Some(words) = decoder.next_sentence().expect("valid stream") {
            parsed += black_box(Reply::parse(words).expect("reply")).row.len();
        }
    }
    let parse = start.elapsed();

    let per = |d: std::time::Duration| d.as_nanos() as f64 / rows as f64;
    let mib = wire.len() as f64 / (1024.0 * 1024.0);
    println!(
        "rows: {rows}, wire: {mib:.1} MiB ({} bytes/row)",
        wire.len() / rows
    );
    println!(
        "encode:         {:7.0} ns/row  {:7.0} MiB/s",
        per(encode),
        mib / encode.as_secs_f64()
    );
    println!(
        "decode words:   {:7.0} ns/row  {:7.0} MiB/s",
        per(decode),
        mib / decode.as_secs_f64()
    );
    println!(
        "decode + parse: {:7.0} ns/row  {:7.0} MiB/s",
        per(parse),
        mib / parse.as_secs_f64()
    );
    assert_eq!(decoded, rows * 10);
    assert_eq!(parsed, rows * 8);
}
