//! unreal::encode_with on paks written here of entries of zlib blocks (made by aqr-flate's
//! emulation of zlib 1.3.1, level 6): their blocks rebuilt by `flate-set`, each entry's data a
//! content whole; entries whose blocks are not zlib streams stay files of their bytes.

mod common;

use aqr_bundle::packs::{self, Pack, unreal};
use aqr_formula::{Kind, Node};

/// Data of `n` bytes that zlib compresses somewhat.
fn data(n: usize, seed: u32) -> Vec<u8> {
    (0..n as u32).map(|i| b"lorem ipsum dolor sit amet "[((i * 7 + seed) % 27) as usize] ^ (i / 97 % 3) as u8).collect()
}

/// A zlib stream of `d`: its header, zlib's DEFLATE stream, its Adler-32.
fn zlib(d: &[u8]) -> Vec<u8> {
    let mut z = vec![0x78, 0x9c];
    z.extend(aqr_flate::zlib::compress(d, Default::default()).unwrap());
    z.extend(aqr_common::adler32::hash(d).to_be_bytes());
    z
}

/// An `FPakEntry` of version 3: of zlib (method 1) where `raw` is given (its blocks' ranges
/// made up), else stored.
fn entry(offset: u64, size: usize, raw: Option<usize>, blocks: usize) -> Vec<u8> {
    let mut e = Vec::new();
    e.extend(offset.to_le_bytes());
    e.extend((size as u64).to_le_bytes());
    e.extend((raw.unwrap_or(size) as u64).to_le_bytes());
    e.extend(u32::from(raw.is_some()).to_le_bytes());
    e.extend([0x5C; 20]);
    if raw.is_some() {
        e.extend((blocks as u32).to_le_bytes());
        e.extend(vec![0; 16 * blocks]);
    }
    e.push(0);
    e.extend(65536u32.to_le_bytes());
    e
}

/// A file of a pak: its name, its bytes in the pak, and the size of its data and its blocks'
/// count where it is of zlib.
type File<'n> = (&'n str, Vec<u8>, Option<(usize, usize)>);

/// A pak of version 3 of `files`.
fn pak(files: &[File]) -> Vec<u8> {
    let mut d = Vec::new();
    let mut index = Vec::new();
    let mount = b"../../../Game/\0";
    index.extend((mount.len() as u32).to_le_bytes());
    index.extend(mount);
    index.extend((files.len() as u32).to_le_bytes());
    for (name, b, z) in files {
        let (raw, blocks) = (z.map(|z| z.0), z.map_or(0, |z| z.1));
        let offset = d.len() as u64;
        d.extend(entry(0, b.len(), raw, blocks));
        d.extend(b);
        index.extend((name.len() as u32 + 1).to_le_bytes());
        index.extend(name.as_bytes());
        index.push(0);
        index.extend(entry(offset, b.len(), raw, blocks));
    }
    let (at, n) = (d.len() as u64, index.len() as u64);
    d.extend(index);
    d.extend([0xE1, 0x12, 0x6F, 0x5A]);
    d.extend(3u32.to_le_bytes());
    d.extend(at.to_le_bytes());
    d.extend(n.to_le_bytes());
    d.extend([0x3C; 20]);
    d
}

/// The formula's output, `flate-set` run natively.
fn eval(f: &aqr_formula::Formula) -> Vec<u8> {
    use aqr_archive::Evaluate;
    f.eval(&|a: &aqr_formula::Apply, inputs: &[&[u8]]| {
        assert_eq!(a.module, aqr_flate::formula::MODULE);
        let res: Vec<&[u8]> = a.resources.iter().map(|r| &r[..]).collect();
        aqr_flate::formula::decode(&a.params, &res, inputs, a.len, 1)
            .map_err(|e| aqr_formula::Error::new(e.to_string()))
    })
    .unwrap()
}

#[test]
fn zlib_entries_rebuilt() {
    // an entry of three blocks (64 KiB of data each, the last fewer), one of one, a stored one,
    // and one whose "blocks" are no zlib stream
    let big = data(150_000, 1);
    let blocks: Vec<u8> = big.chunks(65536).flat_map(zlib).collect();
    let small = data(3_000, 5);
    let bogus = vec![0x78, 0x9c, 1, 2, 3, 4, 5, 6, 7, 8];
    let d = pak(&[
        ("big.uasset", blocks, Some((big.len(), 3))),
        ("notes.txt", zlib(&small), Some((small.len(), 1))),
        ("stored.bin", data(500, 9), None),
        ("bogus.uexp", bogus.clone(), Some((100, 1))),
    ]);
    assert_eq!(packs::detect(&d), Some(Pack::UnrealPak));
    let kind = |n: &[u8]| if n.ends_with(b".txt") { Kind::Text } else { Kind::Unknown };
    let f = unreal::encode_with(&d, &aqr_formula::Kinds::new(kind), 2).expect("a formula");
    assert!(eval(&f) == d);
    // the data of the zlib entries contents whole, of their kinds; the bogus one as it is
    let contents: Vec<&[u8]> = f.streams.iter().filter(|s| s.content).map(|s| &s.data[..]).collect();
    assert!(contents.contains(&&big[..]) && contents.contains(&&small[..]) && contents.contains(&&bogus[..]));
    assert!(f.streams.iter().any(|s| s.data[..] == small[..] && s.kind == Kind::Text));
    let applies = f.applies();
    assert_eq!(applies.len(), 1);
    let Node::Concat(inputs) = &applies[0].inputs[0] else { panic!("the entries' data") };
    assert_eq!(inputs.len(), 2);
    // through packs::encode_with too
    assert!(eval(&packs::encode_with(Pack::UnrealPak, &d, &Default::default()).unwrap()) == d);
}

/// Not taken: no entry rebuilt (a stream cut short, a wrong Adler-32, a size other than the
/// entry's): the pak is aqr-disk's formula then.
#[test]
fn zlib_entries_not_rebuilt() {
    let x = data(5_000, 3);
    let z = zlib(&x);
    let mut bad_sum = z.clone();
    *bad_sum.last_mut().unwrap() ^= 1;
    for (b, raw) in [(z[..z.len() - 3].to_vec(), x.len()), (bad_sum, x.len()), (z.clone(), x.len() + 1)] {
        let d = pak(&[("a.bin", b, Some((raw, 1))), ("b.bin", data(100, 1), None)]);
        assert!(unreal::encode_with(&d, &Default::default(), 1).is_none());
        let f = packs::encode_with(Pack::UnrealPak, &d, &Default::default()).unwrap();
        assert!(f.applies().is_empty());
        common::rebuilds(&f, &d);
    }
}
