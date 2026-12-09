//! MS ADPCM blocks coded: the record's bytes against the blocks', by inputs of under 64 KB and the
//! rest, zstd -3 of the blocks, each given back, and the speeds.
//!
//! ```sh
//! cargo run --release -p aqr-msadpcm --example aqr-msadpcm-check -- FILE|DIR...
//! ```
//!
//! A file is an XACT wave bank (`.xwb`, version 42 on, not compact: its ADPCM waves) or a WAV file
//! of MS ADPCM (format 2); a directory stands for its files.

use std::ops::Range;
use std::time::Instant;

use aqr_msadpcm::codec::{self, Layout};

fn u16le(d: &[u8], at: usize) -> usize {
    u16::from_le_bytes(d[at..at + 2].try_into().unwrap()) as usize
}

fn u32le(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(d[at..at + 4].try_into().unwrap())
}

/// The ADPCM waves of a file: their layouts and bytes.
fn waves(d: &[u8]) -> Vec<(Layout, Range<usize>)> {
    let mut v = Vec::new();
    if d.starts_with(b"RIFF") && d.get(8..12) == Some(b"WAVE") {
        let (mut at, mut layout) = (12, None);
        while at + 8 <= d.len() {
            let (id, len) = (&d[at..at + 4], u32le(d, at + 4) as usize);
            if id == b"fmt " && u16le(d, at + 8) == 2 {
                layout = Layout::new(u16le(d, at + 10), u16le(d, at + 20));
            }
            if id == b"data" {
                v.extend(layout.map(|l| (l, at + 8..(at + 8 + len).min(d.len()))));
                break;
            }
            at += 8 + len + (len & 1);
        }
        return v;
    }
    if !d.starts_with(b"WBND") {
        return v;
    }
    let seg = |k: usize| u32le(d, 12 + 8 * k) as usize;
    let (bank, meta, wave) = (seg(0), seg(1), seg(4));
    let (n, size) = (u32le(d, bank + 4) as usize, u32le(d, bank + 72) as usize);
    for i in 0..n {
        let e = meta + i * size;
        let (format, offset, len) = (u32le(d, e + 4), u32le(d, e + 8) as usize, u32le(d, e + 12) as usize);
        let (channels, align) = ((format >> 2 & 7) as usize, (format >> 23 & 0xff) as usize);
        if format & 3 != 2 {
            continue;
        }
        v.extend(Layout::new(channels, (align + 22) * channels).map(|l| (l, wave + offset..wave + offset + len)));
    }
    v
}

fn main() {
    let files = std::env::args().skip(1).flat_map(|p| match std::fs::read_dir(&p) {
        Ok(dir) => {
            let mut v: Vec<String> = dir.map(|e| e.unwrap().path().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
        Err(_) => vec![p],
    });
    // [small, large]: blocks, record, waves
    let (mut b, mut r, mut n, mut zstd, mut secs, mut back) = ([0usize; 2], [0usize; 2], [0usize; 2], 0, 0.0, 0.0);
    for p in files {
        let d = std::fs::read(&p).unwrap();
        for (l, range) in waves(&d) {
            let w = &d[range];
            let t = Instant::now();
            let (used, rec) = codec::encode(l, w);
            secs += t.elapsed().as_secs_f64();
            let t = Instant::now();
            assert!(codec::decode(l, &rec, used).unwrap() == w[..used], "{p}: a wave not given back");
            back += t.elapsed().as_secs_f64();
            zstd += zstd::bulk::compress(&w[..used], 3).unwrap().len();
            let k = (used >= 1 << 16) as usize;
            (b[k], r[k], n[k]) = (b[k] + used, r[k] + rec.len(), n[k] + 1);
        }
    }
    let ratio = |k: usize| r[k] as f64 / b[k].max(1) as f64;
    let (blocks, record) = (b[0] + b[1], r[0] + r[1]);
    println!(
        "small {} waves {:.2} MB: {:.4}; large {} waves {:.2} MB: {:.4}; all {:.4} ({record} bytes), zstd -3 {:.3}; \
         encode {secs:.2} s ({:.1} MB/s), decode {back:.2} s ({:.1} MB/s)",
        n[0],
        b[0] as f64 / 1e6,
        ratio(0),
        n[1],
        b[1] as f64 / 1e6,
        ratio(1),
        record as f64 / blocks.max(1) as f64,
        zstd as f64 / blocks.max(1) as f64,
        blocks as f64 / 1e6 / secs,
        blocks as f64 / 1e6 / back
    );
}
