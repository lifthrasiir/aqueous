//! `lz4hc-recons`: liblz4's HC compressor at its optimal levels, against its own blocks.

use aqr_lz4::block;
use aqr_lz4::formula::{self, HC_MODULE};
use aqr_lz4::hc;

/// The fixtures `*.lz4hc` (`scripts/gen-fixtures.py`): name, piece size, blocks.
fn fixtures() -> Vec<(String, usize, Vec<Vec<u8>>)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lz4hc"))
        .map(|p| {
            let d = std::fs::read(&p).unwrap();
            let u = |i: usize| u32::from_le_bytes(d[4 * i..4 * i + 4].try_into().unwrap()) as usize;
            let (size, n) = (u(0), u(1));
            let mut at = 8 + 4 * n;
            let blocks = (0..n)
                .map(|i| {
                    at += u(2 + i);
                    d[at - u(2 + i)..at].to_vec()
                })
                .collect();
            (p.file_stem().unwrap().to_str().unwrap().to_owned(), size, blocks)
        })
        .collect();
    v.sort();
    assert!(v.len() >= 6);
    v
}

fn data_of(size: usize, blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut data = Vec::new();
    for b in blocks {
        let at = data.len();
        block::decode(b, &mut data, at, at + size).unwrap();
    }
    data
}

#[test]
fn blocks_of_liblz4() {
    for (name, size, blocks) in fixtures() {
        let data = data_of(size, &blocks);
        let level: u8 = name.rsplit_once("-l").unwrap().1.parse().unwrap();
        let refs: Vec<&[u8]> = blocks.iter().map(|b| &b[..]).collect();
        // found at its level, and not at another (where they differ)
        let p = formula::hc_params(&data, size, &refs, &[12, 11, 10]).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(p, hc::put_params(level, size), "{name}");
        let all = blocks.concat();
        let out = formula::decode_hc(&p, &[&data], all.len() as u64, 1).unwrap();
        assert!(out == all, "{name}");
        for (piece, b) in data.chunks(size).zip(&blocks) {
            assert!(hc::compress(piece, level).unwrap() == *b, "{name}");
        }
        assert!(hc::plan(0, &p, data.len() as u64).is_some_and(|m| m < 1 << 20));
        assert_eq!(HC_MODULE.name, "lz4hc-recons");
    }
}

#[test]
fn other_lengths_and_params() {
    let (_, size, blocks) = fixtures().into_iter().find(|(n, ..)| n == "records-l12").unwrap();
    let data = data_of(size, &blocks);
    let all = blocks.concat();
    let p = hc::put_params(12, size);
    assert!(formula::decode_hc(&p, &[&data], all.len() as u64 - 1, 1).is_err());
    assert!(formula::decode_hc(&p, &[&data], all.len() as u64 + 1, 1).is_err());
    assert!(formula::decode_hc(&p, &[], 0, 1).is_err());
    for bad in [vec![], vec![12], vec![9, 1], vec![13, 1], vec![12, 0], vec![12, 1, 0], vec![12, 0x80]] {
        assert!(formula::decode_hc(&bad, &[&data], all.len() as u64, 1).is_err(), "{bad:?}");
    }
    // blocks of another level, of another cut, or of fewer pieces are not found
    let refs: Vec<&[u8]> = blocks.iter().map(|b| &b[..]).collect();
    assert!(formula::hc_params(&data, size, &refs, &[10, 11]).is_none());
    assert!(formula::hc_params(&data, size / 2, &refs, &[12]).is_none());
    assert!(formula::hc_params(&data, size, &refs[1..], &[12]).is_none());
    // no data: no blocks
    assert_eq!(formula::decode_hc(&p, &[&[]], 0, 1).unwrap(), b"");
}

#[test]
fn round_trips() {
    let mut r = 0x9E3779B97F4A7C15u64;
    let mut next = move || {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r
    };
    for n in [0, 1, 12, 13, 14, 100, 5000, 70000] {
        let alphabet = next() % 6 + 1;
        let d: Vec<u8> = (0..n).map(|_| (next() % alphabet) as u8).collect();
        for level in 10..=12 {
            let b = hc::compress(&d, level).unwrap();
            assert!(b.len() <= block::bound(n));
            let mut back = Vec::new();
            block::decode(&b, &mut back, 0, n).unwrap();
            assert!(back == d, "{n} {level}");
        }
    }
}
