//! unity::encode_with on bundles written here of blocks of LZ4 (made by aqr-lz4's HC compressor,
//! whose blocks are liblz4's, and its fast one): each run of blocks the HC compressor gives an
//! application of `lz4hc-recons`, the nodes in their data contents; other blocks stay the rest.

mod common;

use aqr_bundle::packs::unity;
use aqr_formula::Node;

/// Data of `n` bytes that LZ4 compresses somewhat.
fn data(n: usize, seed: u32) -> Vec<u8> {
    (0..n as u32).map(|i| b"lorem ipsum dolor sit amet "[((i * 7 + seed) % 27) as usize] ^ (i / 97 % 3) as u8).collect()
}

/// A bundle (format 7, its table stored, the blocks after it) of `blocks` (each its data, its
/// bytes in the bundle and its compression) and of the nodes `nodes` (each its path, offset and
/// size in the data).
fn bundle(blocks: &[(&[u8], Vec<u8>, u16)], nodes: &[(&str, u64, u64)]) -> Vec<u8> {
    let mut t = vec![0x11; 16];
    t.extend((blocks.len() as u32).to_be_bytes());
    for (data, packed, flags) in blocks {
        t.extend((data.len() as u32).to_be_bytes());
        t.extend((packed.len() as u32).to_be_bytes());
        t.extend(flags.to_be_bytes());
    }
    t.extend((nodes.len() as u32).to_be_bytes());
    for &(name, at, size) in nodes {
        t.extend(at.to_be_bytes());
        t.extend(size.to_be_bytes());
        t.extend(4u32.to_be_bytes());
        t.extend(name.as_bytes());
        t.push(0);
    }
    let mut d = b"UnityFS\0".to_vec();
    d.extend(7u32.to_be_bytes());
    d.extend(b"5.x.x\0" as &[u8]);
    d.extend(b"2019.4.1f1\0" as &[u8]);
    let size_at = d.len();
    d.extend([0; 8]);
    d.extend((t.len() as u32).to_be_bytes());
    d.extend((t.len() as u32).to_be_bytes());
    d.extend(0x40u32.to_be_bytes());
    d.resize(d.len().next_multiple_of(16), 0);
    d.extend(t);
    for (_, packed, _) in blocks {
        d.extend(packed);
    }
    let n = d.len() as u64;
    d[size_at..size_at + 8].copy_from_slice(&n.to_be_bytes());
    d
}

/// The formula's output, `lz4hc-recons` run natively.
fn eval(f: &aqr_formula::Formula) -> Vec<u8> {
    use aqr_archive::Evaluate;
    f.eval(&|a: &aqr_formula::Apply, inputs: &[&[u8]]| {
        assert_eq!(a.module, aqr_lz4::formula::HC_MODULE);
        aqr_lz4::formula::decode_hc(&a.params, inputs, a.len, 1).map_err(|e| aqr_formula::Error::new(e.to_string()))
    })
    .unwrap()
}

#[test]
fn lz4hc_blocks_rebuilt() {
    // a stored block; three of level 12 (pieces of 128 KiB, the last shorter); one of liblz4's
    // fast compressor; one of level 12 again, of a run of its own; a stored one
    let (a, big, fast, last, tail) = (data(2_000, 1), data(300_000, 2), data(5_000, 3), data(3_000, 4), data(1_000, 5));
    let hc = |d: &[u8]| aqr_lz4::hc::compress(d, 12).unwrap();
    let mut blocks: Vec<(&[u8], Vec<u8>, u16)> = vec![(&a, a.clone(), 0)];
    blocks.extend(big.chunks(1 << 17).map(|p| (p, hc(p), 3)));
    blocks.push((&fast, aqr_lz4::block::Compressor::compress_fast(&fast, 1).unwrap(), 2));
    blocks.push((&last, hc(&last), 3));
    blocks.push((&tail, tail.clone(), 0));
    assert_ne!(blocks[4].1, hc(&fast), "a block the HC compressor does not give");
    // (nodes in a stored block, across it and a run, in a run, in the fast block, across a run
    // and a stored block; 1,000 bytes of the first run in none)
    let nodes = [
        ("CAB-a", 0, 1_500),
        ("CAB-b", 1_500, 200_500),
        ("CAB-b.resS", 202_000, 99_000),
        ("fast.bin", 302_000, 5_000),
        ("last.bin", 307_000, 4_000),
    ];
    let d = bundle(&blocks, &nodes);
    let f = unity::encode_with(&d, &Default::default(), 2).expect("a formula");
    assert!(eval(&f) == d);
    let applies = f.applies();
    assert_eq!(applies.len(), 2);
    assert_eq!(applies[0].params, aqr_lz4::hc::put_params(12, 1 << 17));
    assert_eq!(applies[1].params, aqr_lz4::hc::put_params(12, 3_000));
    // the nodes in rebuilt and stored blocks contents, whole; the one in the fast block not
    let contents: Vec<&[u8]> = f.streams.iter().filter(|s| s.content).map(|s| &s.data[..]).collect();
    let b = [&a[1_500..], &big[..200_000]].concat();
    let l = [&last[..], &tail].concat();
    for n in [&a[..1_500], &b, &big[200_000..299_000], &l] {
        assert!(contents.contains(&n), "a content of {} bytes", n.len());
    }
    assert!(!contents.contains(&&fast[..]));
    // (the nodes across a run and a stored block each one slice of its content, split into the
    // two: aqr-compress takes each slice of a content as one)
    assert_eq!(f.shared.len(), 2);
    // (the two nodes and the 1,000 bytes after them, of the rest)
    let Node::Concat(inputs) = &applies[0].inputs[0] else { panic!("the run's data") };
    assert_eq!(inputs.len(), 3);
}

/// Not taken: blocks of LZ4 none of which the HC compressor gives, and no texture: the bundle is
/// aqr-disk's formula then.
#[test]
fn lz4_blocks_not_rebuilt() {
    let x = data(5_000, 3);
    let blocks: Vec<(&[u8], Vec<u8>, u16)> = vec![(&x, aqr_lz4::block::Compressor::compress_fast(&x, 1).unwrap(), 2)];
    let d = bundle(&blocks, &[("x", 0, 5_000)]);
    assert!(unity::encode_with(&d, &Default::default(), 1).is_none());
}

/// A bundle of a run and a stored block, damaged anywhere in its header and table: no panic, and
/// any formula made gives the bytes back.
#[test]
fn damaged_lz4hc_bundles() {
    let (x, y) = (data(150_000, 6), data(700, 7));
    let blocks: Vec<(&[u8], Vec<u8>, u16)> = vec![
        (&x[..1 << 17], aqr_lz4::hc::compress(&x[..1 << 17], 12).unwrap(), 3),
        (&x[1 << 17..], aqr_lz4::hc::compress(&x[1 << 17..], 12).unwrap(), 3),
        (&y, y.clone(), 0),
    ];
    let d = bundle(&blocks, &[("CAB-x", 0, 150_000), ("y", 149_000, 1_700)]);
    let table_end = d.len() - blocks.iter().map(|b| b.1.len()).sum::<usize>();
    for at in 0..table_end {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut e = d.clone();
            e[at] ^= flip;
            if let Some(f) = unity::encode_with(&e, &Default::default(), 1) {
                assert!(eval(&f) == e, "damaged at {at} by {flip:#x}");
            }
        }
    }
}
