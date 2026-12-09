//! IMA ADPCM blocks coded: the record's bytes against the blocks', by inputs of under 64 KB and
//! the rest, each given back, and the thread time of each side.
//!
//! ```sh
//! cargo run --release -p aqr-ima --example aqr-ima-check -- FILE|DIR...
//! ```
//!
//! A file is a WAV file of Microsoft's IMA ADPCM (format 0x11), or the bare blocks of an Xbox
//! ADPCM sample (36 bytes a channel) named `*.cN.ima`, `N` its channels.

use std::time::Instant;

use aqr_ima::codec::{self, Layout};

/// The layout and the blocks of a file.
fn blocks(p: &str, d: &[u8]) -> Option<(Layout, std::ops::Range<usize>)> {
    if let Some(ch) = p.strip_suffix(".ima").and_then(|s| s.rsplit_once(".c")).and_then(|(_, c)| c.parse().ok()) {
        return Some((Layout::new(ch, 36)?, 0..d.len()));
    }
    let u16le = |at: usize| u16::from_le_bytes(d[at..at + 2].try_into().unwrap()) as usize;
    let u32le = |at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap()) as usize;
    if d.get(..4)? != b"RIFF" || d.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut layout) = (12, None);
    while at + 8 <= d.len() {
        let (id, len) = (&d[at..at + 4], u32le(at + 4));
        if id == b"fmt " && u16le(at + 8) == 0x11 {
            let (ch, align) = (u16le(at + 10), u16le(at + 20));
            layout = Layout::new(ch, align / ch.max(1));
        }
        if id == b"data" {
            return Some((layout?, at + 8..(at + 8 + len).min(d.len())));
        }
        at += 8 + len + (len & 1);
    }
    None
}

fn main() {
    // [small, large]: blocks, record, encoding and decoding seconds, files
    let (mut b, mut r, mut te, mut td, mut n) = ([0usize; 2], [0usize; 2], 0.0, 0.0, [0usize; 2]);
    // (a directory stands for its files)
    let files = std::env::args().skip(1).flat_map(|p| match std::fs::read_dir(&p) {
        Ok(dir) => {
            let mut v: Vec<String> = dir.map(|e| e.unwrap().path().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
        Err(_) => vec![p],
    });
    for p in files {
        let d = std::fs::read(&p).unwrap();
        let Some((l, range)) = blocks(&p, &d) else {
            eprintln!("{p}: not taken");
            continue;
        };
        let w = &d[range];
        let t = Instant::now();
        let (used, rec) = codec::encode(l, w);
        te += t.elapsed().as_secs_f64();
        let t = Instant::now();
        assert!(codec::decode(l, &rec, used).unwrap() == w[..used], "{p}: not given back");
        td += t.elapsed().as_secs_f64();
        let k = (used >= 1 << 16) as usize;
        (b[k], r[k], n[k]) = (b[k] + used, r[k] + rec.len(), n[k] + 1);
    }
    let ratio = |k: usize| r[k] as f64 / b[k].max(1) as f64;
    let all = (b[0] + b[1]) as f64 / 1e6;
    println!(
        "small {} files {:.2} MB: {:.4}; large {} files {:.2} MB: {:.4}; all {:.4} ({} bytes); encode {:.2} s ({:.1} MB/s), decode {:.2} s ({:.1} MB/s)",
        n[0],
        b[0] as f64 / 1e6,
        ratio(0),
        n[1],
        b[1] as f64 / 1e6,
        ratio(1),
        (r[0] + r[1]) as f64 / (b[0] + b[1]).max(1) as f64,
        r[0] + r[1],
        te,
        all / te,
        td,
        all / td
    );
}
