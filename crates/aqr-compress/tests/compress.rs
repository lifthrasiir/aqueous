use std::io::Write;
use std::sync::{PoisonError, RwLock};

use aqr_archive::Evaluate;
use aqr_common::rng::noise;
use aqr_compress::{Formula, Nest, Node, Options, compress, recompress};
use aqr_decompress::{
    ARM64, ASAR, BUNDLE, BVX, BZ2, CLIP, DWARF_APPLE, DWARF_INFO, FLAC, FLATE, GIF, HDF5_FLOAT, JPEG, JSONL, LEVELDB,
    LOG, LZ4, LZO, MACHO_SYMTAB, MP3, Native, PCM, PDF, PE_RELOC, PNG, PNG_SET, PRORES, RASTER, RECS_ENTRIES,
    RECS_FIELDS, SQLITE, WRT, WRT_HANGUL, X86, ZIP, decompress,
};

fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Module names of `f`'s applications, parents first.
fn modules(f: &Formula) -> Vec<&'static str> {
    f.applies().iter().map(|a| a.module.name).collect()
}

/// [`modules`] but aqr-infer-recs', which may take tables of records anywhere in data of no
/// format (the rest of an executable, a database not at the start of the data, the contents of
/// a format): the formats.
fn formats(f: &Formula) -> Vec<&'static str> {
    modules(f).into_iter().filter(|&m| m != RECS_FIELDS.name && m != RECS_ENTRIES.name).collect()
}

/// Taken to read by [`check`] as it runs an archive as WebAssembly, and to write by
/// [`memory_declared`] as it records the applications run (which the recording takes from
/// every thread): an archive of [`encoder`] declares no limits.
static WASM: RwLock<()> = RwLock::new(());

/// An encoder of the modules aqr-decompress knows.
fn encoder() -> aqr_archive::Encoder {
    aqr_archive::Encoder::new(aqr_archive::Level::MID).with_modules(aqr_decompress::wasm_of)
}

/// Recompresses `d`, checking that the formula evaluates back to it, also through the
/// archive.
fn roundtrip(d: &[u8], opt: &Options) -> Formula {
    let f = recompress(d, opt);
    check(d, &f);
    f
}

/// Checks that formula `f` evaluates back to `d`, also through the archive (natively and as
/// WebAssembly).
fn check(d: &[u8], f: &Formula) {
    assert_eq!(f.len(), d.len() as u64);
    assert!(f.eval(&Native::default()).unwrap() == d, "formula does not evaluate to the input:\n{f}");
    let c = encoder().encode(f, Some(aqr_archive::checksum(d))).unwrap();
    assert!(decompress(&c, 1).unwrap() == d, "archive does not decompress to the input:\n{f}");
    let w = {
        let _shared = WASM.read().unwrap_or_else(PoisonError::into_inner);
        aqr_archive::decode(&c, &aqr_decompress::Wasm)
    };
    assert!(w.as_ref().is_ok_and(|w| w == d), "archive does not decompress as WebAssembly: {:?}\n{f}", w.err());
}

/// Options keeping every formula, however large it archives: for what is recompressed.
fn all() -> Options {
    Options { smaller: false, ..Options::default() }
}

/// Lines of text of no words (which aqr-wrt would take, see [`prose`]), nor of as many fields
/// on each line (which aqr-xsv would take, as a table of spaces); aqr-log takes it, being of a
/// few shapes.
fn text(n: usize) -> Vec<u8> {
    let mut t = Vec::new();
    for i in 0.. {
        if t.len() >= n {
            break;
        }
        let modulo = if i % 2 == 0 { " (% 13)" } else { "" };
        writeln!(t, "{i}: {} + {} = {}{modulo}", i * 7 % 13, i % 5, (i * 7 + i % 5) % 13).unwrap();
    }
    t
}

/// Lines of text of words, not of as many on each line (which aqr-xsv would take, as a table of
/// spaces), and of a few shapes (which aqr-log would take, as it does [`text`]).
fn prose(n: usize) -> Vec<u8> {
    let mut t = Vec::new();
    for i in 0.. {
        if t.len() >= n {
            break;
        }
        let old = if i % 2 == 0 { "old " } else { "" };
        writeln!(t, "line {i}: the quick brown fox jumps over {} {old}lazy dogs", i * 7 % 13).unwrap();
    }
    t
}

/// `n` bytes of sentences of words, which aqr-wrt takes and aqr-log does not: lines of 4 to 15
/// words drawn from a vocabulary of 3000 (most often its first ones, as natural language's are),
/// a comma or a period after some. The words are of ASCII letters, or of Hangul syllables
/// (`hangul`). Generated, so that no document of the repository changes what a test sees.
fn natural(n: usize, hangul: bool) -> Vec<u8> {
    let mut x = 0x9e3779b97f4a7c15u64;
    let mut next = move |m: u64| {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (x >> 33) % m
    };
    let vocabulary: Vec<String> = (0..3000u64)
        .map(|k| {
            let (mut k, len) = (k * 2654435761 % 1000003, 2 + k % 4);
            (0..len)
                .map(|_| {
                    let c = k % 400;
                    k = k / 400 + c * 7 + 1;
                    match hangul {
                        true => char::from_u32(0xac00 + c as u32 * 28).unwrap().to_string(),
                        false => [(b'a' + (c % 21) as u8) as char, ['a', 'e', 'i', 'o', 'u'][(c / 21 % 5) as usize]]
                            .iter()
                            .collect(),
                    }
                })
                .collect()
        })
        .collect();
    let mut t = String::new();
    while t.len() < n {
        let words = 4 + next(12);
        for w in 0..words {
            // (rank r drawn about as often as 1/r)
            let r = (3000f64.powf(next(1 << 20) as f64 / (1 << 20) as f64)) as usize - 1;
            t += &vocabulary[r.min(2999)];
            t += match (w + 1 == words, next(8)) {
                (true, _) => ".\n",
                (false, 0) => ", ",
                _ => " ",
            };
        }
    }
    let mut t = t.into_bytes();
    t.truncate(t.iter().take(n).rposition(|&b| b == b'\n').map_or(n, |p| p + 1));
    t
}

/// A gzip member of `d`, of a name that tells nothing of it.
fn gzip(d: &[u8]) -> Vec<u8> {
    gzip_named(d, "a")
}

fn gzip_named(d: &[u8], name: &str) -> Vec<u8> {
    let mut e = flate2::GzBuilder::new().filename(name).write(Vec::new(), flate2::Compression::new(6));
    e.write_all(d).unwrap();
    e.finish().unwrap()
}

fn zlib(d: &[u8], level: u32) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level));
    e.write_all(d).unwrap();
    e.finish().unwrap()
}

#[test]
fn archive_files() {
    let opt = Options::default();
    let mut d = gzip(&text(10_000));
    let c = compress(&d, &opt);
    assert_eq!(c[..6], aqr_archive::HEADER_MAGIC);
    assert_eq!(decompress(&c, 1).unwrap(), d);
    d.clear();
    assert_eq!(decompress(&compress(&d, &opt), 1).unwrap(), d);
    let (d, _) = pe();
    assert_eq!(decompress(&compress(&d, &opt), 1).unwrap(), d);
    // The output checksum is verified.
    let c = encoder().encode(&recompress(&d, &all()), Some(aqr_archive::checksum(&d) ^ 1)).unwrap();
    assert_eq!(decompress(&c, 1), Err(aqr_archive::Failure::Invalid("output checksum mismatch".into())));
}

/// A gzip member's trailer is derived by aqr-flate's module where it is right, and kept as it
/// is where it is not.
#[test]
fn gzip_trailer() {
    let opt = all();
    let d = gzip(&text(100_000));
    let trailer = |f: &Formula| f.streams.iter().find(|s| s.class == "gzip").unwrap().data.len();
    let f = roundtrip(&d, &opt);
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    let Node::Apply(a) = &parts[1] else { panic!("{f}") };
    assert_eq!(a.params, [2]);
    let header = trailer(&f);
    for at in [d.len() - 8, d.len() - 1] {
        let mut wrong = d.clone();
        wrong[at] ^= 1;
        let f = roundtrip(&wrong, &opt);
        assert_eq!(modules(&f), [FLATE.name]);
        assert_eq!(trailer(&f), header + 8);
    }
}

#[test]
fn raw_fallback() {
    let opt = Options::default();
    for d in [&b""[..], b"hello", b"\x78\x9cnot zlib at all", b"\x1f\x8b\x08\0garbage"] {
        let f = roundtrip(d, &opt);
        assert_eq!(f.root, Node::slice(0, 0, d.len() as u64));
    }
}

/// A file whose formula would archive larger than the file itself is kept raw, alone or
/// found in data.
#[test]
fn archive_size_fallback() {
    let opt = Options::default();
    let d = gzip(&noise(200_000));
    assert!(modules(&roundtrip(&d, &opt)).is_empty());
    assert!(compress(&d, &opt).len() < d.len() + 100);
    let d = [text(10_000), gzip(&noise(200_000)), text(10_000)].concat();
    assert!(modules(&roundtrip(&d, &opt)).is_empty());
    // what does shrink is still recompressed (where its module is the archive's anyway)
    let d = [gzip(&noise(200_000)), gzip(&text(100_000))].concat();
    assert_eq!(modules(&roundtrip(&d, &Options { shared_modules: true, ..opt.clone() })), [FLATE.name]);
    // Files found that each archive smaller, but not all together.
    let d = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg").repeat(100);
    assert!(modules(&roundtrip(&d, &opt)).is_empty());
    assert_eq!(roundtrip(&d, &all()).applies().len(), 100);
}

#[test]
fn recons_fixtures() {
    let opt = all();
    for (path, module) in [
        ("codecs/aqr-flac/tests/data/s16_f5.flac", FLAC.name),
        ("codecs/aqr-raw/tests/data/s24.aiff", PCM.name),
        ("codecs/aqr-mp3/tests/data/cbr128.mp3", MP3.name),
        ("codecs/aqr-mp3/tests/data/tags.mp3", MP3.name),
        ("codecs/aqr-jpeg/tests/data/prog_script_recode.jpg", JPEG.name),
        ("codecs/aqr-pdf/tests/data/gradient.jpg", JPEG.name),
    ] {
        let f = roundtrip(&fixture(path), &opt);
        assert_eq!(modules(&f), [module], "{path}");
    }
}

#[test]
fn gzip_nested() {
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let f = roundtrip(&gzip(&flac), &all());
    assert_eq!(modules(&f), [FLATE.name, FLAC.name]);

    // Trailing bytes after the member are kept.
    let mut d = gzip(&text(100_000));
    d.extend_from_slice(b"trailing");
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), [FLATE.name]);

    let d = gzip(&zlib(&text(100_000), 9));
    assert_eq!(modules(&roundtrip(&d, &all())), [FLATE.name; 2]);
    assert_eq!(modules(&roundtrip(&d, &Options { depth: 1, ..all() })), [FLATE.name]);
    assert_eq!(modules(&roundtrip(&d, &Options { depth: 0, ..all() })), [""; 0]);
}

/// Lines of JSON like Firefox's session store, less regular than [`text`].
fn records(n: usize) -> Vec<u8> {
    let mut t = Vec::new();
    let mut r = 0x9e3779b97f4a7c15u64;
    while t.len() < n {
        r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let k = r >> 33;
        writeln!(
            t,
            r#"{{"url":"https://site{}.example/{:x}","title":"page {}","t":{}}},"#,
            k % 50,
            k,
            k % 997,
            1790000000000 + k
        )
        .unwrap();
    }
    t
}

fn mozlz4(d: &[u8]) -> Vec<u8> {
    let blk = aqr_lz4::block::Compressor::compress_fast(d, 1).unwrap();
    [&aqr_lz4::formula::MOZLZ4[..], &(d.len() as u32).to_le_bytes(), &blk].concat()
}

#[test]
fn lz4_nested() {
    // (its records, the lines of a JSON array, taken as JSON lines)
    let f = roundtrip(&fixture("codecs/aqr-lz4/tests/data/f64k.lz4"), &all());
    assert_eq!(modules(&f), [LZ4.name, JSONL.name]);
    // linked blocks are not reproduced
    assert!(modules(&roundtrip(&fixture("codecs/aqr-lz4/tests/data/f64k-linked.lz4"), &all())).is_empty());

    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let f = roundtrip(&mozlz4(&gzip(&flac)), &all());
    assert_eq!(modules(&f), [LZ4.name, FLATE.name, FLAC.name]);
    // found in data, and archived smaller than raw, with the modules (its records taken as
    // JSON lines too)
    let d = [text(5000), mozlz4(&records(1_000_000)), text(5000)].concat();
    let f = roundtrip(&d, &Options::default());
    assert_eq!(modules(&f), [LZ4.name, JSONL.name]);
}

fn bzip2(d: &[u8]) -> Vec<u8> {
    aqr_bz2::compress::stream(9, &aqr_bz2::compress::blocks(d, 9, 1))
}

#[test]
fn bz2_nested() {
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let f = roundtrip(&bzip2(&gzip(&flac)), &all());
    assert_eq!(modules(&f), [BZ2.name, FLATE.name, FLAC.name]);
    // several streams, then what follows
    let d =
        [fixture("codecs/aqr-bz2/tests/data/text-1.bz2"), fixture("codecs/aqr-bz2/tests/data/zeros-1.bz2"), text(100)]
            .concat();
    assert_eq!(formats(&roundtrip(&d, &all()))[0], BZ2.name);
    // found in data
    let d = [text(5000), bzip2(&gzip(&flac)), text(5000)].concat();
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), [BZ2.name, FLATE.name, FLAC.name]);
}

/// Binary data of no format: a header, `n` records of 20 bytes (a counter, a time rising by
/// about 1000, a byte of four values), and a trailer.
fn table(n: usize) -> Vec<u8> {
    let mut d = b"TABL".to_vec();
    d.extend((0..300).map(|i| (i * 131 % 251) as u8));
    let mut t = 1_700_000_000_000u64;
    for i in 0..n {
        t += 900 + (i * 7919 % 200) as u64;
        d.extend((1000 + i as u32).to_le_bytes());
        d.extend(t.to_le_bytes());
        d.extend([[1, 2, 7, 30][i * 31 % 4], 0, 0, 0, 0, 0, 0, 0]);
    }
    d.extend(b"END!");
    d
}

/// Binary data of no format: entries of a 16-byte head (a time, the length of the payload
/// twice) and a payload of text.
fn entries(n: usize) -> Vec<u8> {
    let mut d = vec![0xd4, 0xc3, 0xb2, 0xa1, 2, 0, 4, 0];
    let (mut sec, mut usec) = (1_700_000_000u32, 0u32);
    for i in 0..n {
        let len = 60 + i * 7919 % 300;
        usec += (i * 104729 % 4000) as u32;
        (sec, usec) = (sec + usec / 1_000_000, usec % 1_000_000);
        for v in [sec, usec, len as u32, len as u32] {
            d.extend(v.to_le_bytes());
        }
        let p = format!("GET /item/{i} HTTP/1.1\r\nHost: example{}\r\n\r\n", i % 7);
        d.extend(p.bytes().cycle().take(len));
    }
    d
}

#[test]
fn records_of_no_format() {
    // a table of fixed-size records, its fields as planes
    let f = roundtrip(&table(20_000), &Options::default());
    assert_eq!(modules(&f), [RECS_FIELDS.name]);
    // entries by their lengths, their heads as planes (the quick estimate looks at tables of
    // records only, and turns them down)
    let d = entries(3_000);
    assert!(modules(&roundtrip(&d, &all())).is_empty());
    let f =
        aqr_infer_recs::formula::formula(&d, &aqr_infer_recs::choose(&d, aqr_infer_recs::candidates(&d, true, 1), 1).0);
    check(&d, &f);
    assert_eq!(modules(&f), [RECS_ENTRIES.name, RECS_FIELDS.name]);
}

#[test]
fn lzop_files() {
    for t in ["big.1", "big.9", "mixed.9"] {
        let d = fixture(&format!("codecs/aqr-lzo/tests/data/{t}.lzo"));
        assert_eq!(formats(&roundtrip(&d, &all())), [LZO.name], "{t}");
    }
    // found in data
    let d = [text(5000), fixture("codecs/aqr-lzo/tests/data/big.9.lzo"), text(5000)].concat();
    assert_eq!(modules(&roundtrip(&d, &all())), [LZO.name]);
    // nothing to rebuild
    assert!(modules(&roundtrip(&fixture("codecs/aqr-lzo/tests/data/empty.3.lzo"), &all())).is_empty());
}

/// [`all`] at level 9, the only one at which streams of LZFSE and LZVN blocks are taken.
fn all9() -> Options {
    Options { level: aqr_archive::Level::Of(9), ..all() }
}

#[test]
fn bvx_streams() {
    for t in ["text", "words", "icon", "small"] {
        let d = fixture(&format!("codecs/aqr-bvx/tests/data/{t}.lzfse"));
        // (the data recompressed in turn where it is text)
        assert_eq!(modules(&roundtrip(&d, &all9()))[0], BVX.name, "{t}");
        // below level 9, kept as they are
        assert!(
            !modules(&roundtrip(&d, &Options { level: aqr_archive::Level::HIGH, ..all() })).contains(&BVX.name),
            "{t}"
        );
    }
    // found in data, as in an asset catalog
    let d = [noise(3000), fixture("codecs/aqr-bvx/tests/data/icon.lzfse"), noise(3000)].concat();
    assert_eq!(formats(&roundtrip(&d, &all9())), [BVX.name]);
    assert!(formats(&roundtrip(&d, &all())).is_empty());
    // nothing to rebuild
    assert!(modules(&roundtrip(&fixture("codecs/aqr-bvx/tests/data/empty.lzfse"), &all9())).is_empty());
}

#[test]
fn gif_files() {
    for t in ["im-photo", "im-il-art", "im-anim", "ff-anim", "pil4-art", "cut-photo", "dup-box2"] {
        let d = fixture(&format!("codecs/aqr-gif/tests/data/{t}.gif"));
        assert_eq!(modules(&roundtrip(&d, &all())), [GIF.name], "{t}");
    }
    // found in data, as in a document
    let (a, b) = (fixture("codecs/aqr-gif/tests/data/sips-art.gif"), fixture("codecs/aqr-gif/tests/data/ff-photo.gif"));
    let d = [noise(3000), a, noise(2000), b, noise(3000)].concat();
    assert_eq!(formats(&roundtrip(&d, &all())), [GIF.name, GIF.name]);
    // not a GIF file but its header
    assert!(modules(&roundtrip(&[b"GIF89a".as_slice(), &text(3000)].concat(), &all())).is_empty());
}

#[test]
fn prores_files() {
    for t in ["ks-422", "aw-422hq", "ks-4444-alpha", "ks-interlaced"] {
        let d = fixture(&format!("codecs/aqr-prores/tests/data/{t}.mov"));
        assert_eq!(formats(&roundtrip(&d, &all())), [PRORES.name], "{t}");
    }
    // not looked for in other data
    let d = [noise(3000), fixture("codecs/aqr-prores/tests/data/ks-422.mov")].concat();
    assert!(!formats(&roundtrip(&d, &all())).contains(&PRORES.name));
}

#[test]
fn leveldb_tables() {
    for t in ["table-mul", "table-crc", "mixed-mul", "odd-crc"] {
        let d = fixture(&format!("codecs/aqr-snappy/tests/data/{t}.ldb"));
        assert_eq!(modules(&roundtrip(&d, &all())), [LEVELDB.name], "{t}");
    }
    // known by its end: not found in data, where it would be cut there
    let d = fixture("codecs/aqr-snappy/tests/data/table-mul.ldb");
    assert!(modules(&roundtrip(&[b"x", &d[..]].concat(), &all())).is_empty());
}

#[test]
fn zlib_checksum() {
    let t = text(50_000);
    for level in [1, 6, 9] {
        let f = roundtrip(&zlib(&t, level), &all());
        assert_eq!(modules(&f), [FLATE.name]);
        // The data is a raw stream of its own, between the header and the checksum.
        assert!(f.streams.iter().any(|s| s.data == t));
    }
    let mut d = zlib(&t, 6);
    *d.last_mut().unwrap() ^= 1;
    assert!(modules(&roundtrip(&d, &all())).is_empty());
}

/// x86-64 code: calls among a few functions, RIP-relative loads.
fn x86_64_code() -> Vec<u8> {
    x86_64_code_of(2000)
}

/// [`x86_64_code`] of `n` such pieces.
fn x86_64_code_of(n: u32) -> Vec<u8> {
    let mut code = Vec::new();
    for i in 0..n {
        let at = code.len() as i32;
        // mov [rsp+8], rbx; call f(i % 5); mov rax, [rip+d]; add rsp, 0x28; ret; int3
        code.extend_from_slice(&[0x48, 0x89, 0x5c, 0x24, 0x08, 0xe8]);
        code.extend_from_slice(&((i % 5) as i32 * 0x40 - at - 10).to_le_bytes());
        code.extend_from_slice(&[0x48, 0x8b, 0x05]);
        code.extend_from_slice(&(0x10000 - at - 17).to_le_bytes());
        code.extend_from_slice(&[0x48, 0x83, 0xc4, 0x28, 0xc3, 0xcc]);
    }
    code
}

/// ARM64 code: calls to a few functions, page references, loads and local branches.
fn arm64_code() -> Vec<u8> {
    let mut words = Vec::new();
    for i in 0..2000u32 {
        let at = words.len() as u32;
        words.extend_from_slice(&[
            0xa9bf7bfd,                                                       // stp x29, x30, [sp, #-16]!
            0x9400_0000 | ((i % 5) * 0x10).wrapping_sub(at + 1) & 0x3ff_ffff, // bl f(i % 5)
            0x9000_0008 | ((0x100u32.wrapping_sub(at >> 10) & 3) << 29),      // adrp x8, page
            0xf9400108,                                                       // ldr x8, [x8]
            0xb4000048,                                                       // cbz x8, +8
            0xa8c17bfd,                                                       // ldp x29, x30, [sp], #16
            0xd65f03c0,                                                       // ret
        ]);
    }
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A PE32+ image with one executable section of x86-64 code, followed by other data.
fn pe() -> (Vec<u8>, std::ops::Range<usize>) {
    pe_of(0x8664, &x86_64_code())
}

/// [`pe`] for `machine`, with `code`.
fn pe_of(machine: u16, code: &[u8]) -> (Vec<u8>, std::ops::Range<usize>) {
    let mut d = vec![0u8; 0x200];
    d[..2].copy_from_slice(b"MZ");
    d[0x3c] = 0x40;
    d[0x40..0x44].copy_from_slice(b"PE\0\0");
    d[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
    d[0x46] = 1; // sections
    d[0x54] = 0x70; // optional header size
    let opt = 0x58;
    d[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    d[opt + 0x18..opt + 0x20].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
    let sec = opt + 0x70;
    d[sec..sec + 5].copy_from_slice(b".text");
    d[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
    d[sec + 16..sec + 20].copy_from_slice(&(code.len() as u32).to_le_bytes());
    d[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
    d[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
    let range = d.len()..d.len() + code.len();
    d.extend_from_slice(code);
    d.extend_from_slice(&text(1000));
    (d, range)
}

#[test]
fn pe_sections() {
    let (d, code) = pe();
    // The data after the sections, scanned, is a stream of its own.
    assert_eq!(modules(&roundtrip(&d, &all())), [X86.name]);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(modules(&f), [X86.name]);
    // (the code, its empty side output, the rest)
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0], Node::slice(0, 0, code.start as u64));
    assert_eq!((parts[1].len(), parts[2].len()), (code.len() as u64, 0));
    assert_eq!(parts[3], Node::slice(0, code.start as u64, (d.len() - code.end) as u64));
    let classes = aqr_compress::classes(&f);
    assert!(classes.iter().any(|&(c, n)| c == "x86/CALL_IDX" && n > 0), "{classes:?}");
}

/// A PE32 image of x86-32 code of `n` pieces, each of absolute addresses (a load, a push and an
/// indirect call, relocated) and numbers (`mov ecx, 5`; every 10th a `cmp eax` of an address
/// that is not relocated), a section of data of the words `data` (each relocated or not), if
/// any, and its base relocations; the relocations' RVAs too.
fn pe32_relocated(n: u32, data: &[(u32, bool)]) -> (Vec<u8>, Vec<u32>) {
    let base = 0x40_0000u32;
    let (mut code, mut relocs) = (Vec::new(), Vec::new());
    for i in 0..n {
        let mut field = |code: &mut Vec<u8>, op: &[u8], v: u32, relocated: bool| {
            code.extend_from_slice(op);
            if relocated {
                relocs.push(0x1000 + code.len() as u32);
            }
            code.extend_from_slice(&v.to_le_bytes());
        };
        field(&mut code, &[0xa1], base + 0x2000 + 4 * i, true); // mov eax, [a]
        field(&mut code, &[0x68], base + 0x1000 + 16 * i, true); // push a
        field(&mut code, &[0xb9], 5, false); // mov ecx, 5
        if i % 10 == 0 {
            field(&mut code, &[0x3d], base + 0x1000, false); // cmp eax, a (a number)
        }
        field(&mut code, &[0xff, 0x15], base + 0x3000 + 4 * (i % 7), true); // call [a]
    }
    let data_rva = (0x1000 + code.len() as u32).next_multiple_of(0x1000);
    let words: Vec<u8> = data.iter().flat_map(|w| w.0.to_le_bytes()).collect();
    relocs.extend(data.iter().enumerate().filter(|w| w.1.1).map(|(j, _)| data_rva + 4 * j as u32));
    // the blocks of a page each, padded to 4 bytes
    let mut reloc = Vec::new();
    let mut k = 0;
    while k < relocs.len() {
        let page = relocs[k] & !0xfff;
        let start = reloc.len();
        reloc.extend(page.to_le_bytes());
        reloc.extend([0; 4]);
        while k < relocs.len() && relocs[k] & !0xfff == page {
            reloc.extend((0x3000 | (relocs[k] & 0xfff) as u16).to_le_bytes());
            k += 1;
        }
        reloc.resize(reloc.len().next_multiple_of(4), 0);
        let size = (reloc.len() - start) as u32;
        reloc[start + 4..start + 8].copy_from_slice(&size.to_le_bytes());
    }
    let text_raw = 0x400usize;
    let data_raw = (text_raw + code.len()).next_multiple_of(0x200);
    let reloc_raw = (data_raw + words.len()).next_multiple_of(0x200);
    let reloc_rva = (data_rva + words.len() as u32).next_multiple_of(0x1000) + 0x1000;
    let mut d = vec![0u8; text_raw];
    d[..2].copy_from_slice(b"MZ");
    d[0x3c] = 0x40;
    d[0x40..0x44].copy_from_slice(b"PE\0\0");
    d[0x44..0x46].copy_from_slice(&0x14cu16.to_le_bytes());
    d[0x46] = 2 + !data.is_empty() as u8; // sections
    d[0x54] = 0xe0; // optional header size
    let opt = 0x58;
    let le32 = |d: &mut Vec<u8>, at: usize, v: u32| d[at..at + 4].copy_from_slice(&v.to_le_bytes());
    d[opt..opt + 2].copy_from_slice(&0x10bu16.to_le_bytes());
    le32(&mut d, opt + 28, base);
    le32(&mut d, opt + 56, reloc_rva + 0x1000); // SizeOfImage
    le32(&mut d, opt + 0x5c, 16);
    le32(&mut d, opt + 0x60 + 8 * 5, reloc_rva);
    le32(&mut d, opt + 0x60 + 8 * 5 + 4, reloc.len() as u32);
    let data_section = (b".data\0\0\0", data_rva, words.len(), data_raw, 0xc000_0040u32);
    let sections = [
        Some((b".text\0\0\0", 0x1000, code.len(), text_raw, 0x6000_0020u32)),
        (!data.is_empty()).then_some(data_section),
        Some((b".reloc\0\0", reloc_rva, reloc.len(), reloc_raw, 0x4200_0040)),
    ];
    for (k, (name, rva, size, raw, flags)) in sections.into_iter().flatten().enumerate() {
        let sec = opt + 0xe0 + 40 * k;
        d[sec..sec + 8].copy_from_slice(name);
        le32(&mut d, sec + 8, size as u32);
        le32(&mut d, sec + 12, rva);
        le32(&mut d, sec + 16, size as u32);
        le32(&mut d, sec + 20, raw as u32);
        le32(&mut d, sec + 36, flags);
    }
    d.extend_from_slice(&code);
    d.resize(data_raw, 0);
    d.extend_from_slice(&words);
    d.resize(reloc_raw, 0);
    d.extend_from_slice(&reloc);
    (d, relocs)
}

/// The base relocations of a PE image predicted of its x86 code (`exe-recons/x86`'s side output,
/// `exe-recons/pe-reloc` 3) and of its data: of the fields of the code all predicted, those
/// relocated not listed, the numbers in the image's range wrong; of the data, the words in
/// range, the one relocated out of range listed.
#[test]
fn pe_relocs_predicted() {
    let (d, relocs) = pe32_relocated(3000, &[]);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    let a = f.applies().into_iter().find(|a| a.module == PE_RELOC).unwrap_or_else(|| panic!("{f}"));
    let [rvas, types, wrong, pred, data] = &a.inputs[..] else { panic!("{f}") };
    assert_eq!(a.params, [2, 3], "no data predicting");
    // (predicted: the relocated and the numbers of 10, 0x400000 + 0x1000 as an immediate)
    assert_eq!(pred.len() as usize, 4 * (relocs.len() + 300));
    assert_eq!((types.len(), wrong.len(), rvas.len(), data.len()), (0, 300, 0, 0));
    assert!(modules(&f).contains(&X86.name));

    // a section of data: pointers, numbers, a number that points (not relocated) and a
    // relocated word that does not
    let base = 0x40_0000;
    let mut words: Vec<(u32, bool)> = (0..2000u32)
        .map(|j| match j {
            _ if j % 50 == 0 => (7, false),
            _ if j % 100 == 1 => (base + 0x1000, false),
            _ => (base + 0x2000 + 4 * j, true),
        })
        .collect();
    words.push((0x10, true));
    let (d, _) = pe32_relocated(3000, &words);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    let a = f.applies().into_iter().find(|a| a.module == PE_RELOC).unwrap_or_else(|| panic!("{f}"));
    let [_, types, wrong, _, data] = &a.inputs[..] else { panic!("{f}") };
    assert_eq!(a.params.len(), 2 + 16 + 8, "the data's one piece: {:?}", a.params);
    assert_eq!(data.len() as usize, 4 * words.len());
    assert_eq!((types.len(), wrong.len()), (1, 300 + 20));

    // the relocations' first two blocks swapped: out of order, none predicted, all listed
    let (mut d, relocs) = pe32_relocated(3000, &words);
    let len = u32::from_le_bytes(d[0xe4..0xe8].try_into().unwrap()) as usize;
    let at = d.len() - len;
    let size = |d: &[u8], at: usize| u32::from_le_bytes(d[at + 4..at + 8].try_into().unwrap()) as usize;
    let (a0, a1) = (size(&d, at), size(&d, at + size(&d, at)));
    let swapped = [&d[at + a0..at + a0 + a1], &d[at..at + a0]].concat();
    d[at..at + a0 + a1].copy_from_slice(&swapped);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    let a = f.applies().into_iter().find(|a| a.module == PE_RELOC).unwrap_or_else(|| panic!("{f}"));
    let [_, types, wrong, pred, data] = &a.inputs[..] else { panic!("{f}") };
    assert_eq!(a.params, [2, 0]);
    assert_eq!((types.len(), wrong.len(), pred.len(), data.len()), (relocs.len() as u64, 0, 0, 0));
}

/// The rest of a PE image coded is scanned: a zlib stream in it is found.
#[test]
fn pe_rest_scanned() {
    let (mut d, _) = pe();
    d.extend_from_slice(&zlib(&text(20_000), 6));
    d.extend_from_slice(&text(500));
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(modules(&f), [FLATE.name, X86.name], "{f}");
}

/// An Inno Setup installer of before 5.1.5 (the table of version 05 at its end, found by the
/// pointer at 0x30): [`pe`], then one LZMA chunk (of `alone`, a `.lzma` file), the setup program
/// and the setup header (each a few bytes).
fn inno_old(alone: &[u8]) -> Vec<u8> {
    // (code enough for its filtering to pay for the module, beside the stream kept as it is)
    let (mut d, _) = pe_of(0x8664, &x86_64_code_of(6000));
    let data = d.len();
    d.extend_from_slice(b"zlb\x1a");
    d.extend_from_slice(&alone[..5]);
    d.extend_from_slice(&alone[13..]);
    let exe = d.len();
    d.extend_from_slice(&[0x5d; 40]);
    let header = d.len();
    d.extend_from_slice(b"Inno Setup Setup Data (4.0.5)");
    let at = d.len();
    let total = at + 40;
    d.extend_from_slice(b"rDlPtS05\x87eVx");
    for v in [total, exe, 40, 1000, 0, header, data] {
        d.extend((v as u32).to_le_bytes());
    }
    d[0x30..0x34].copy_from_slice(b"Inno");
    d[0x34..0x38].copy_from_slice(&(at as u32).to_le_bytes());
    d[0x38..0x3c].copy_from_slice(&(!(at as u32)).to_le_bytes());
    d
}

/// The LZMA stream of an Inno Setup installer of before 5.1.5 is rebuilt of its data where that
/// may archive smaller; else it is kept as it is, apart from the rest of the image, whose code
/// is filtered still (the file not kept as it is, all of it, for the stream's data costing more
/// than the stream).
#[test]
fn pe_inno_old() {
    let d = inno_old(&aqr_lzma::greedy::alone(&text(300_000)));
    let f = roundtrip(&d, &Options::default());
    assert!(modules(&f).contains(&aqr_decompress::LZMA.name), "{f}");
    // (of data compressed already: literals, the stream hardly larger than its data)
    use aqr_lzma::lzma::{Packet, Props, encode};
    let props = Props { lc: 3, lp: 0, pb: 2 };
    let files = noise(300_000);
    let mut alone = vec![props.byte()];
    alone.extend((1u32 << 20).to_le_bytes());
    alone.extend(u64::MAX.to_le_bytes());
    alone.extend(encode(&files, props, &vec![Packet::LIT; files.len()], true));
    let d = inno_old(&alone);
    let f = roundtrip(&d, &Options::default());
    assert!(!modules(&f).contains(&aqr_decompress::LZMA.name), "{f}");
    assert!(modules(&f).contains(&X86.name), "{f}");
    // at level 9, where nothing probes the stream beforehand, it is split but put back as it
    // is, nothing being made of its data: not the data left in the formula, larger than the
    // stream (for which the installer would be kept whole as it is, where it is compared)
    let f = roundtrip(&d, &Options { level: aqr_archive::Level::Of(9), ..all() });
    assert!(!modules(&f).contains(&aqr_decompress::LZMA.name), "{f}");
    assert!(modules(&f).contains(&X86.name), "{f}");
}

/// An Inno Setup 4.0 installer of zlib chunks (zlib's default, level 9, as Inno Setup 4.0 wrote
/// them): each chunk's stream and the setup program's (an image of code, [`pe`]) are taken as
/// zlib streams, the setup program's code filtered in turn.
#[test]
fn pe_inno_old_zlib() {
    let (mut d, _) = pe();
    let data = d.len();
    for k in 0..2 {
        d.extend_from_slice(b"zlb\x1a");
        d.extend_from_slice(&zlib(&text(100_000 + k * 1000), 9));
    }
    let exe = d.len();
    d.extend_from_slice(&zlib(&pe().0, 9));
    let header = d.len();
    d.extend_from_slice(b"Inno Setup Setup Data (4.0.5)");
    let at = d.len();
    d.extend_from_slice(b"rDlPtS05\x87eVx");
    for v in [at + 40, exe, header - exe, 1000, 0, header, data] {
        d.extend((v as u32).to_le_bytes());
    }
    d[0x30..0x34].copy_from_slice(b"Inno");
    d[0x34..0x38].copy_from_slice(&(at as u32).to_le_bytes());
    d[0x38..0x3c].copy_from_slice(&(!(at as u32)).to_le_bytes());
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    let m = modules(&f);
    assert!(m.contains(&FLATE.name), "{f}");
    assert_eq!(m.iter().filter(|&&m| m == X86.name).count(), 2, "{f}");
}

/// An Inno Setup installer of 5.1.5 on whose file data is stored (`Compression=none`: the chunk's
/// signature, then the files as they are): the data is a content, scanned in turn (here a zlib
/// stream among text is found), not kept as it is.
#[test]
fn pe_inno_stored() {
    let (mut d, _) = pe();
    let table = d.len();
    d.resize(table + 44, 0);
    let data = d.len();
    d.extend_from_slice(b"zlb\x1a");
    d.extend_from_slice(&text(3000));
    d.extend_from_slice(&zlib(&text(20_000), 6));
    d.extend_from_slice(&text(3000));
    let header = d.len();
    d.extend_from_slice(b"Inno Setup Setup Data (5.2.3)");
    let exe = d.len();
    d.extend_from_slice(&[0x5d; 40]);
    let t = aqr_inno::Table { total: d.len(), exe, header, data }.to_bytes();
    d[table..table + 44].copy_from_slice(&t);
    assert_eq!(aqr_inno::stored(&d), Some(data + 4..header));
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert!(modules(&f).contains(&FLATE.name), "{f}");
}

/// aqr-exe's x86 and ARM64 filters take their plans at most, to the page.
#[test]
fn exe_plans_hold() {
    let modules = [aqr_decompress::X86, aqr_decompress::ARM64];
    let modules = modules.map(|m| aqr_decompress::built(m).expect("built").sha512_256);
    assert_eq!(within_plans("PE of x86-64", &pe().0, &modules, true), 1);
    let d = macho(CPU_TYPE_ARM64, &arm64_code()).0;
    assert_eq!(within_plans("Mach-O of ARM64", &d, &modules, true), 1);
}

const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;

/// A thin 64-bit Mach-O image of `cputype` with one segment holding `code` in a section of
/// instructions, followed by other data in the segment; and where the code is.
fn macho(cputype: u32, code: &[u8]) -> (Vec<u8>, std::ops::Range<usize>) {
    let (cmds, at) = (72 + 80, 0x200);
    let mut d = vec![0u8; at];
    let put32 = |d: &mut Vec<u8>, p: usize, v: u32| d[p..p + 4].copy_from_slice(&v.to_le_bytes());
    let put64 = |d: &mut Vec<u8>, p: usize, v: u64| d[p..p + 8].copy_from_slice(&v.to_le_bytes());
    put32(&mut d, 0, 0xfeed_facf);
    put32(&mut d, 4, cputype);
    put32(&mut d, 12, 2); // MH_EXECUTE
    put32(&mut d, 16, 1);
    put32(&mut d, 20, cmds as u32);
    let size = (at + code.len() + 2000) as u64;
    put32(&mut d, 32, 0x19); // LC_SEGMENT_64
    put32(&mut d, 36, cmds as u32);
    d[40..46].copy_from_slice(b"__TEXT");
    put64(&mut d, 32 + 24, 0x1_0000_0000);
    put64(&mut d, 32 + 32, size);
    put64(&mut d, 32 + 48, size);
    put32(&mut d, 32 + 64, 1);
    let s = 32 + 72;
    d[s..s + 6].copy_from_slice(b"__text");
    d[s + 16..s + 22].copy_from_slice(b"__TEXT");
    put64(&mut d, s + 32, 0x1_0000_0000 + at as u64);
    put64(&mut d, s + 40, code.len() as u64);
    put32(&mut d, s + 48, at as u32);
    put32(&mut d, s + 64, 0x8000_0400);
    d.extend_from_slice(code);
    d.extend_from_slice(&text(2000));
    (d, at..at + code.len())
}

#[test]
fn macho_sections() {
    let (d, code) = macho(CPU_TYPE_X86_64, &x86_64_code());
    assert_eq!(modules(&roundtrip(&d, &all())), [X86.name]);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(modules(&f), [X86.name]);
    // (the code and its empty side output)
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0], Node::slice(0, 0, code.start as u64));
    assert_eq!((parts[1].len(), parts[2].len()), (code.len() as u64, 0));
    assert_eq!(f.streams[0].class, "macho");
}

/// The symbol table of an image and its string table, after the segment, through
/// `exe-recons/macho-symtab`, each placed where it was.
#[test]
fn macho_symbols() {
    let (mut d, _) = macho(CPU_TYPE_ARM64, &arm64_code());
    let n = 1200;
    let (symoff, stroff) = (d.len(), d.len() + 16 * n);
    let mut strtab = b" \0".to_vec();
    for i in 0..n {
        let x = strtab.len() as u32;
        strtab.extend_from_slice(format!("_function_{i:05}").as_bytes());
        strtab.push(0);
        d.extend_from_slice(&x.to_le_bytes());
        d.extend_from_slice(&[0x0f, 1, 0, 0]);
        d.extend_from_slice(&(0x1_0000_0200u64 + 16 * i as u64).to_le_bytes());
    }
    strtab.resize(strtab.len().next_multiple_of(8), 0);
    d.extend_from_slice(&strtab);
    let c = 32 + 72 + 80;
    d[16..20].copy_from_slice(&2u32.to_le_bytes());
    d[20..24].copy_from_slice(&(c as u32 - 32 + 24).to_le_bytes());
    for (k, v) in [2, 24, symoff as u32, n as u32, stroff as u32, strtab.len() as u32].into_iter().enumerate() {
        d[c + 4 * k..c + 4 * k + 4].copy_from_slice(&v.to_le_bytes());
    }
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(modules(&f), [ARM64.name, MACHO_SYMTAB.name]);
    // too short a table is left with the rest
    let mut short = d.clone();
    short[c + 12..c + 16].copy_from_slice(&100u32.to_le_bytes());
    short[c + 20..c + 24].copy_from_slice(&2000u32.to_le_bytes());
    assert!(!modules(&roundtrip(&short, &Options { file: Nest::Exact, ..all() })).contains(&MACHO_SYMTAB.name));
}

/// A dSYM: a Mach-O image of a `__DWARF` segment of `.debug_str` and `__apple_names` (as LLVM
/// lays it out, of `n` names), the table through `dwarf-apple`.
fn dsym(n: usize) -> Vec<u8> {
    let mut strs = vec![0u8];
    let mut names = Vec::new();
    for i in 0..n {
        let name = format!("_ZN4core3ptr13drop_in_place{i}E");
        names.push((strs.len() as u32, aqr_dwarf::apple::djb(name.as_bytes())));
        strs.extend_from_slice(name.as_bytes());
        strs.push(0);
    }
    let nb = (n / 4).max(1) as u32;
    names.sort_by_key(|&(strp, h)| (h % nb, h, strp));
    let groups: Vec<_> = names.chunk_by(|a, b| a.1 == b.1).collect();
    let put32 = |o: &mut Vec<u8>, v: u32| o.extend_from_slice(&v.to_le_bytes());
    let mut t = Vec::new();
    for v in [0x4841_5348, 1, nb, groups.len() as u32, 12, 0, 1, 0x0006_0001] {
        put32(&mut t, v);
    }
    t[4..8].copy_from_slice(&[1, 0, 0, 0]);
    let mut first = vec![u32::MAX; nb as usize];
    for (i, g) in groups.iter().enumerate().rev() {
        first[(g[0].1 % nb) as usize] = i as u32;
    }
    first.iter().for_each(|&b| put32(&mut t, b));
    groups.iter().for_each(|g| put32(&mut t, g[0].1));
    let data_at = t.len() + 4 * groups.len();
    let mut data = Vec::new();
    for g in &groups {
        put32(&mut t, (data_at + data.len()) as u32);
        for &(strp, _) in g.iter() {
            put32(&mut data, strp);
            let k = 1 + strp % 3;
            put32(&mut data, k);
            (0..k).for_each(|j| put32(&mut data, 0x40 + strp * 2 + 0x30 * j));
        }
        put32(&mut data, 0);
    }
    t.extend_from_slice(&data);
    // the image: a header, LC_SEGMENT_64 of the two sections, then them
    let cmds = 72 + 2 * 80;
    let at = 32 + cmds;
    let mut d = vec![0u8; at];
    let p32 = |d: &mut Vec<u8>, p: usize, v: u32| d[p..p + 4].copy_from_slice(&v.to_le_bytes());
    let p64 = |d: &mut Vec<u8>, p: usize, v: u64| d[p..p + 8].copy_from_slice(&v.to_le_bytes());
    p32(&mut d, 0, 0xfeed_facf);
    p32(&mut d, 4, CPU_TYPE_ARM64);
    p32(&mut d, 12, 0xa); // MH_DSYM
    p32(&mut d, 16, 1);
    p32(&mut d, 20, cmds as u32);
    p32(&mut d, 32, 0x19);
    p32(&mut d, 36, cmds as u32);
    d[40..47].copy_from_slice(b"__DWARF");
    p64(&mut d, 32 + 40, at as u64);
    p64(&mut d, 32 + 48, (strs.len() + t.len()) as u64);
    p32(&mut d, 32 + 64, 2);
    for (k, (name, off, len)) in
        [(&b"__debug_str"[..], at, strs.len()), (b"__apple_names", at + strs.len(), t.len())].into_iter().enumerate()
    {
        let s = 32 + 72 + 80 * k;
        d[s..s + name.len()].copy_from_slice(name);
        d[s + 16..s + 23].copy_from_slice(b"__DWARF");
        p64(&mut d, s + 40, len as u64);
        p32(&mut d, s + 48, off as u32);
    }
    d.extend_from_slice(&strs);
    d.extend_from_slice(&t);
    d
}

#[test]
fn macho_dwarf() {
    let d = dsym(2000);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(formats(&f), [DWARF_APPLE.name]);
    // too short a table is left as it is
    let f = roundtrip(&dsym(20), &Options { file: Nest::Exact, ..all() });
    assert!(!modules(&f).contains(&DWARF_APPLE.name));
}

/// dwarf-apple and dwarf-info take their plans at most, to the page.
#[test]
fn dwarf_plans_hold() {
    let modules = [aqr_decompress::DWARF_APPLE, aqr_decompress::DWARF_INFO];
    let modules = modules.map(|m| aqr_decompress::built(m).expect("built").sha512_256);
    for n in [2000, 50_000] {
        let seen = within_plans(&format!("dSYM of {n} names"), &dsym(n), &modules[..1], true);
        assert_eq!(seen, 1, "dSYM of {n} names");
    }
    for n in [3000, 40_000] {
        let [info, abbrev, strs] = dwarf(n);
        let sections = [(".debug_abbrev", &abbrev[..]), (".debug_info", &info[..]), (".debug_str", &strs[..])];
        let d = elf_with(&x86_64_code(), &sections);
        let seen = within_plans(&format!("DWARF of {n}"), &d, &modules[1..], true);
        assert_eq!(seen, 1, "DWARF of {n}");
    }
}

/// In a universal file, the code of each image is filtered by its architecture, that of
/// others (PowerPC) kept with the rest; found in other data too.
#[test]
fn macho_universal() {
    let (x86, code) = macho(CPU_TYPE_X86_64, &x86_64_code());
    let (arm, _) = macho(CPU_TYPE_ARM64, &arm64_code());
    let mut d = Vec::new();
    d.extend_from_slice(&0xcafe_babeu32.to_be_bytes());
    d.extend_from_slice(&2u32.to_be_bytes());
    let at = [0x1000, (0x1000 + x86.len()).next_multiple_of(0x1000)];
    for ((cputype, image), at) in [(CPU_TYPE_X86_64, &x86), (CPU_TYPE_ARM64, &arm)].into_iter().zip(at) {
        for v in [cputype, 3, at as u32, image.len() as u32, 12] {
            d.extend_from_slice(&v.to_be_bytes());
        }
    }
    d.resize(at[0], 0);
    d.extend_from_slice(&x86);
    d.resize(at[1], 0);
    d.extend_from_slice(&arm);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    // (x86's application shared: its code and its empty side output)
    assert_eq!(modules(&f), [ARM64.name, X86.name]);
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts[0], Node::slice(0, 0, (at[0] + code.start) as u64));
    let mut wrapped = text(3000);
    wrapped.extend_from_slice(&d);
    wrapped.extend_from_slice(&text(3000));
    assert_eq!(modules(&roundtrip(&wrapped, &all())), [ARM64.name, X86.name]);
    // a PowerPC image in place of the ARM64 one
    let mut ppc = d.clone();
    ppc[8 + 20..8 + 24].copy_from_slice(&18u32.to_be_bytes());
    ppc[at[1]..at[1] + 4].copy_from_slice(&[0xfe, 0xed, 0xfa, 0xcf]);
    assert_eq!(formats(&roundtrip(&ppc, &Options { file: Nest::Exact, ..all() })), [X86.name]);
}

/// An ELF executable of `machine`, 64-bit or not (`wide`), at 0x400000: `.init` (16 bytes of
/// `fill`), `.text` of `code` and `.rodata` of text in one segment, then `.shstrtab` and the
/// section headers; and where its code (`.init` and `.text`, joined) is.
fn elf(wide: bool, machine: u16, fill: u8, code: &[u8]) -> (Vec<u8>, std::ops::Range<usize>) {
    let (eh, ph, sh) = if wide { (64, 56, 64) } else { (52, 32, 40) };
    let init = eh + ph;
    let text_at = (init + 16usize).next_multiple_of(16);
    let rodata = text(2000);
    let names = b"\0.init\0.text\0.rodata\0.shstrtab\0";
    let strtab = text_at + code.len() + rodata.len();
    let shoff = (strtab + names.len()).next_multiple_of(8);
    let mut d = vec![0u8; init];
    let word = |d: &mut Vec<u8>, p: usize, v: u64| {
        if wide {
            d[p..p + 8].copy_from_slice(&v.to_le_bytes())
        } else {
            d[p..p + 4].copy_from_slice(&(v as u32).to_le_bytes())
        }
    };
    let half = |d: &mut Vec<u8>, p: usize, v: u16| d[p..p + 2].copy_from_slice(&v.to_le_bytes());
    let w = if wide { 8 } else { 4 };
    d[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 1 + wide as u8, 1, 1]);
    half(&mut d, 16, 2); // ET_EXEC
    half(&mut d, 18, machine);
    d[20] = 1;
    word(&mut d, 24 + w, eh as u64);
    word(&mut d, 24 + 2 * w, shoff as u64);
    let h = 24 + 3 * w + 4;
    for (k, v) in [eh, ph, 1, sh, 5, 4].into_iter().enumerate() {
        half(&mut d, h + 2 * k, v as u16);
    }
    // PT_LOAD, R+X, of the code and .rodata
    d[eh] = 1;
    let (flags, off, vaddr, filesz) = if wide { (4, 8, 16, 32) } else { (24, 4, 8, 16) };
    d[eh + flags] = 5;
    word(&mut d, eh + off, init as u64);
    word(&mut d, eh + vaddr, 0x40_0000 + init as u64);
    word(&mut d, eh + filesz, (strtab - init) as u64);
    word(&mut d, eh + filesz + w, (strtab - init) as u64);
    d.resize(text_at, fill);
    d.extend_from_slice(code);
    d.extend_from_slice(&rodata);
    d.extend_from_slice(names);
    d.resize(shoff + sh, 0);
    let sects = [
        (1, 1, 6, init, 16),
        (7, 1, 6, text_at, code.len()),
        (13, 1, 2, text_at + code.len(), 2000),
        (21, 3, 0, strtab, names.len()),
    ];
    for (name, kind, flags, off, size) in sects {
        let p = d.len();
        d.resize(p + sh, 0);
        d[p..p + 4].copy_from_slice(&(name as u32).to_le_bytes());
        d[p + 4..p + 8].copy_from_slice(&(kind as u32).to_le_bytes());
        word(&mut d, p + 8, flags);
        word(&mut d, p + 8 + w, if flags != 0 { 0x40_0000 + off as u64 } else { 0 });
        word(&mut d, p + 8 + 2 * w, off as u64);
        word(&mut d, p + 8 + 3 * w, size as u64);
    }
    (d, init..text_at + code.len())
}

/// The code of an ELF image (`.init` and `.text` as one), filtered by its machine; the rest of
/// the file around it. Found in other data too.
/// `.debug_info`, `.debug_abbrev` and `.debug_str` of a unit of `n` variables, each of a name and
/// a type of `.debug_str`.
fn dwarf(n: usize) -> [Vec<u8>; 3] {
    let abbrev = vec![
        1, 0x11, 1, 0x03, 0x0e, 0, 0, // compile unit: name (strp)
        2, 0x24, 0, 0x03, 0x0e, 0x0b, 0x0b, 0, 0, // base type: name (strp), byte size (data1)
        3, 0x34, 0, 0x03, 0x0e, 0x49, 0x13, 0x3b, 0x05, 0, 0, // variable: name, type (ref4), line (data2)
        0,
    ];
    let mut strs = b"main.c\0int\0char\0".to_vec();
    let mut info = vec![0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 8, 1, 0, 0, 0, 0];
    let types = [info.len() as u32, info.len() as u32 + 6];
    info.extend_from_slice(&[2, 7, 0, 0, 0, 4, 2, 11, 0, 0, 0, 1]);
    for i in 0..n {
        let name = strs.len() as u32;
        strs.extend_from_slice(format!("variable_{i}\0").as_bytes());
        info.push(3);
        info.extend_from_slice(&name.to_le_bytes());
        info.extend_from_slice(&types[i % 2].to_le_bytes());
        info.extend_from_slice(&(i as u16).wrapping_mul(3).wrapping_add(10).to_le_bytes());
    }
    info.push(0);
    let len = (info.len() - 4) as u32;
    info[..4].copy_from_slice(&len.to_le_bytes());
    [info, abbrev, strs]
}

/// A 64-bit ELF file of `code` (x86-64) in `.text` and of other sections, (name, data), after it.
fn elf_with(code: &[u8], others: &[(&str, &[u8])]) -> Vec<u8> {
    let mut names = b"\0.text\0.shstrtab\0".to_vec();
    let mut d = vec![0u8; 64];
    let text_at = d.len();
    d.extend_from_slice(code);
    let mut sects = vec![(1u32, 1u32, 6u64, text_at, code.len())];
    for (name, data) in others {
        sects.push((names.len() as u32, 1, 0, d.len(), data.len()));
        names.extend_from_slice(name.as_bytes());
        names.push(0);
        d.extend_from_slice(data);
    }
    sects.push((7, 3, 0, d.len(), names.len()));
    d.extend_from_slice(&names);
    let shoff = d.len().next_multiple_of(8);
    d.resize(shoff, 0);
    d[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
    d[16..18].copy_from_slice(&2u16.to_le_bytes());
    d[18..20].copy_from_slice(&62u16.to_le_bytes());
    d[20] = 1;
    d[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
    d[52..54].copy_from_slice(&64u16.to_le_bytes());
    d[58..60].copy_from_slice(&64u16.to_le_bytes());
    d[60..62].copy_from_slice(&(sects.len() as u16 + 1).to_le_bytes());
    d[62..64].copy_from_slice(&(sects.len() as u16).to_le_bytes());
    d.resize(shoff + 64, 0);
    for (name, kind, flags, off, size) in sects {
        let p = d.len();
        d.resize(p + 64, 0);
        d[p..p + 4].copy_from_slice(&name.to_le_bytes());
        d[p + 4..p + 8].copy_from_slice(&kind.to_le_bytes());
        d[p + 8..p + 16].copy_from_slice(&flags.to_le_bytes());
        d[p + 24..p + 32].copy_from_slice(&(off as u64).to_le_bytes());
        d[p + 32..p + 40].copy_from_slice(&(size as u64).to_le_bytes());
    }
    d
}

/// The DWARF of an ELF file through `dwarf-info`, `.debug_abbrev` and `.debug_str` placed where
/// they were and taken as its inputs.
#[test]
fn elf_dwarf() {
    let [info, abbrev, strs] = dwarf(3000);
    let sections = [(".debug_abbrev", &abbrev[..]), (".debug_info", &info[..]), (".debug_str", &strs[..])];
    let d = elf_with(&x86_64_code(), &sections);
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(formats(&f), [DWARF_INFO.name, X86.name]);
    // compressed (SHF_COMPRESSED) sections are not taken as DWARF
    let mut compressed = d.clone();
    let shoff = u64::from_le_bytes(compressed[40..48].try_into().unwrap()) as usize;
    for k in 2..5 {
        compressed[shoff + 64 * k + 8] = 0;
        compressed[shoff + 64 * k + 9] = 0x08;
    }
    assert!(!modules(&roundtrip(&compressed, &Options { file: Nest::Exact, ..all() })).contains(&DWARF_INFO.name));
}

#[test]
fn elf_code() {
    for (wide, machine, fill, code, module) in [
        (true, 62, 0x90, x86_64_code(), X86.name),
        (true, 183, 0, arm64_code(), ARM64.name),
        (false, 3, 0x90, x86_64_code(), X86.name),
    ] {
        let (d, at) = elf(wide, machine, fill, &code);
        let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
        assert_eq!(modules(&f), [module], "{machine}");
        // (of x86, the code's empty side output after it)
        let Node::Concat(parts) = &f.root else { panic!("{f}") };
        assert_eq!(parts.len(), 3 + (module == X86.name) as usize);
        assert_eq!(parts[0], Node::slice(0, 0, at.start as u64));
        assert_eq!(parts[1].len(), at.len() as u64);
        assert_eq!(f.streams[0].class, "elf");
        let mut wrapped = text(3000);
        wrapped.extend_from_slice(&d);
        wrapped.extend_from_slice(&text(3000));
        assert_eq!(modules(&roundtrip(&wrapped, &all())), [module], "{machine}");
    }
    // RISC-V: not filtered
    let (d, _) = elf(true, 243, 0, &arm64_code());
    assert!(modules(&roundtrip(&d, &Options { file: Nest::Exact, ..all() })).is_empty());
}

/// An ARM64 image is filtered as ARM64 code, and one of another machine (ARM) not at all.
#[test]
fn pe_machines() {
    let (d, code) = pe_of(0xaa64, &arm64_code());
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert_eq!(modules(&f), [ARM64.name]);
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts[1].len(), code.len() as u64);
    let (d, _) = pe_of(0x1c4, &arm64_code());
    assert!(modules(&roundtrip(&d, &Options { file: Nest::Exact, ..all() })).is_empty());
}

/// A PDF of streams, by their dictionary entries and data.
fn pdf(streams: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut f = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut objs = vec![b"<< /Type /Catalog >>".to_vec()];
    for (dict, data) in streams {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        objs.push(o);
    }
    let mut offs = vec![];
    for (i, o) in objs.iter().enumerate() {
        offs.push(f.len());
        f.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        f.extend_from_slice(o);
        f.extend_from_slice(b"\nendobj\n");
    }
    let x = f.len();
    f.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        f.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    f.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes(),
    );
    f
}

#[test]
fn pdf_nested() {
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let d = pdf(&[
        ("/Filter /FlateDecode", zlib(&text(200_000), 6)),
        ("/Type /EmbeddedFile /Filter /FlateDecode", zlib(&flac, 6)),
        ("/Filter /LZWDecode", text(1_000_000)),
    ]);
    let f = roundtrip(&d, &all());
    // (the two FlateDecode streams one application, the FLAC file found in its data)
    assert_eq!(modules(&f), [PDF.name, FLAC.name, FLATE.name], "{f}");
    // The FLAC file, the only data of its class, is not left in a pool beside its formula.
    let classes = |f: &Formula| f.streams.iter().map(|s| s.class.to_string()).collect::<Vec<_>>();
    assert!(!classes(&f).contains(&"pdf/pool-data".into()), "{f}");
    let f = roundtrip(&d, &Options { depth: 1, ..all() });
    assert_eq!(modules(&f), [PDF.name, FLATE.name]);
    assert!(classes(&f).contains(&"pdf/pool-data".into()), "{f}");
}

/// An image in a trivial container, its header and trailer kept around aqr-raw's module; as two
/// bytes are too weak a signature, not looked for in other data.
#[test]
fn raw_images() {
    let mut pgm = b"P5\n# a gradient\n320 200\n255\n".to_vec();
    pgm.extend((0..200u32).flat_map(|y| (0..320u32).map(move |x| ((x + y) / 3 + (x * y) % 7) as u8)));
    pgm.extend_from_slice(b"trailer");
    let f = roundtrip(&pgm, &all());
    assert_eq!(modules(&f), [RASTER.name], "{f}");
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts.len(), 3, "{f}");
    let f = roundtrip(&[&text(5000)[..], &pgm].concat(), &all());
    assert!(modules(&f).is_empty(), "{f}");
}

/// raster-recons takes its plan at most, to the page: of PNM images of one channel and of three,
/// of one chunk of rows and of more (raster-recons-16's in aqr-decompress's tests).
#[test]
fn raster_plan_holds() {
    let modules = [aqr_decompress::built(aqr_decompress::RASTER).expect("built").sha512_256];
    for (magic, w, h, max) in [("P5", 320, 200, 255), ("P6", 1500, 1000, 255)] {
        let channels = if magic == "P6" { 3 } else { 1 };
        let mut d = format!("{magic}\n{w} {h}\n{max}\n").into_bytes();
        for y in 0..h {
            for x in 0..w * channels {
                let v = (x + 2 * y) * 37 + (x * y) % 11;
                if max > 255 {
                    d.extend_from_slice(&((v * 13) as u16).to_be_bytes());
                } else {
                    d.push((v / 3) as u8);
                }
            }
        }
        let what = format!("{magic} {w}x{h} of {max}");
        assert_eq!(within_plans(&what, &d, &modules, true), 1, "{what}");
    }
}

/// Files anywhere in the data are found, each cut to its end.
#[test]
fn scan_embedded() {
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let wav = fixture("codecs/aqr-raw/tests/data/s16.wav");
    let (t1, t2, t3) = (text(5000), text(3000), text(100));
    let d = [&t1[..], &jpeg, &t2, &gzip(&text(100_000)), &wav, &jpeg, &t3, &flac].concat();
    let f = roundtrip(&d, &all());
    let flac_name = FLAC.name;
    let jpeg_name = JPEG.name;
    assert_eq!(modules(&f), [jpeg_name, FLATE.name, PCM.name, jpeg_name, flac_name], "{f}");
    // The data between the files, as one stream.
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts[0], Node::slice(0, 0, t1.len() as u64));
    assert_eq!(f.streams[0].data, [t1, t2, t3].concat());

    // As one file, the data starts like none.
    let whole = Options { file: Nest::Exact, ..all() };
    assert_eq!(roundtrip(&d, &whole).root, Node::slice(0, 0, d.len() as u64));

    // In the data of a DEFLATE stream.
    let f = roundtrip(&gzip(&[&text(5000)[..], &flac, &text(5000)].concat()), &all());
    assert_eq!(modules(&f), [FLATE.name, flac_name], "{f}");
}

/// A file found at the start is cut to its end too, and what follows is scanned.
#[test]
fn scan_after_file() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let d = [&jpeg[..], b"appended", &jpeg].concat();
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), [JPEG.name; 2], "{f}");
    let Node::Concat(parts) = &f.root else { panic!("{f}") };
    assert_eq!(parts.iter().map(Node::len).collect::<Vec<_>>(), [jpeg.len() as u64, 8, jpeg.len() as u64], "{f}");
    // As one file, all of it is the first JPEG's (whose recompressor codes the other).
    let f = roundtrip(&d, &Options { file: Nest::Exact, ..all() });
    assert!(matches!(&f.root, Node::Apply(a) if a.module == JPEG), "{f}");
}

/// zlib streams and MPEG audio frames without a tag are found in data too, by their checksum
/// and by frames one after another.
#[test]
fn scan_weak() {
    let mp3 = fixture("codecs/aqr-mp3/tests/data/vbr.mp3");
    let t = prose(100_000);
    let d = [&text(5000)[..], &zlib(&t, 6), &text(3000), &mp3, &text(100)].concat();
    // (The MP3 alone archives no smaller than raw, with the tables of its module.)
    let f = roundtrip(&d, &Options { smaller: false, ..Options::default() });
    assert_eq!(modules(&f), [FLATE.name, MP3.name], "{f}");
    let f = roundtrip(&d, &Options { shared_modules: true, ..Options::default() });
    assert_eq!(modules(&f), [FLATE.name], "{f}");
    // A wrong checksum is no zlib stream.
    let mut z = zlib(&t, 6);
    *z.last_mut().unwrap() ^= 1;
    let f = roundtrip(&[&text(5000)[..], &z].concat(), &Options::default());
    assert_eq!(modules(&f), [""; 0], "{f}");
}

/// Where the files found would take more description than allowed, those with the fewest bytes
/// per byte of description are kept raw.
#[test]
fn description_limit() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let d = [jpeg.repeat(20), flac.clone(), jpeg.repeat(20)].concat();
    let bound = |f: &Formula| aqr_archive::description_bound(&f.root);
    let f = roundtrip(&d, &all());
    assert_eq!(f.applies().len(), 41);
    let limit = bound(&f) / 4;
    let f = roundtrip(&d, &Options { description: limit, ..all() });
    assert!(bound(&f) <= limit, "{} > {limit}", bound(&f));
    let found = modules(&f);
    // The FLAC file, the largest, is kept.
    assert!(found.contains(&FLAC.name) && found.len() < 41 && found.len() > 5, "{found:?}");
    // In a DEFLATE stream, as its contents.
    let z = gzip(&d);
    let opt = Options { description: limit, ..all() };
    let f = roundtrip(&z, &opt);
    assert!(bound(&f) <= limit, "{} > {limit}", bound(&f));
    assert!(modules(&f).len() > 2, "{f}");
    // and when none of its contents fits, the stream alone (with room for the data around
    // it, but for no file).
    let flate = bound(&roundtrip(&z, &Options { depth: 1, ..all() }));
    let f = roundtrip(&z, &Options { description: flate + 64, ..all() });
    assert_eq!(modules(&f), [FLATE.name]);
}

/// A file of many files is recompressed whole.
#[test]
fn archive_many_files() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let d = jpeg.repeat(3000);
    let f = roundtrip(&d, &all());
    assert_eq!(f.applies().len(), 3000);
}

/// A ZIP archive of `entries` (name, data, deflated or stored), as most writers make it.
fn zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let (mut o, mut cd) = (Vec::new(), Vec::new());
    for &(name, data, deflate) in entries {
        let body = if deflate {
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
            e.write_all(data).unwrap();
            e.finish().unwrap()
        } else {
            data.to_vec()
        };
        let mut common = Vec::new();
        common.extend_from_slice(&20u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&(if deflate { 8u16 } else { 0 }).to_le_bytes());
        common.extend_from_slice(&0x5021_6c4au32.to_le_bytes());
        common.extend_from_slice(&aqr_common::crc32::hash(data).to_le_bytes());
        common.extend_from_slice(&(body.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(b"PK\x01\x02\x14\x03");
        cd.extend_from_slice(&common);
        cd.extend_from_slice(&[0; 6]);
        cd.extend_from_slice(&0o100644u32.wrapping_shl(16).to_le_bytes());
        cd.extend_from_slice(&(o.len() as u32).to_le_bytes());
        cd.extend_from_slice(name.as_bytes());
        o.extend_from_slice(b"PK\x03\x04");
        o.extend_from_slice(&common);
        o.extend_from_slice(name.as_bytes());
        o.extend_from_slice(&body);
    }
    let (at, n) = (o.len() as u32, entries.len() as u16);
    o.extend_from_slice(&cd);
    o.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    o.extend_from_slice(&n.to_le_bytes());
    o.extend_from_slice(&n.to_le_bytes());
    o.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    o.extend_from_slice(&at.to_le_bytes());
    o.extend_from_slice(&[0, 0]);
    o
}

#[test]
fn zip_nested() {
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let t = text(50_000);
    let gz = gzip(&t);
    let d = zip(&[("a.txt", &t, true), ("b.flac", &flac, true), ("c.jpg", &jpeg, false), ("d.gz", &gz, false)]);
    let f = roundtrip(&d, &all());
    // (the deflated bodies, the FLAC file among them, given the archive by aqr-flate's module)
    // (and their text, of a few shapes, by aqr-log)
    assert_eq!(modules(&f), [ZIP.name, JPEG.name, FLATE.name, FLATE.name, LOG.name, FLAC.name]);
    // found in data, and in data inflated from a gzip member
    let f = roundtrip(&[&b"some data before "[..], &d, b" and after"].concat(), &all());
    assert_eq!(modules(&f)[0], ZIP.name);
    assert_eq!(modules(&roundtrip(&gzip(&d), &all()))[..2], [FLATE.name, ZIP.name]);
    // with bytes between its records, still found in data
    let mut odd = d.clone();
    let cd = odd.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    odd.splice(cd..cd, *b"padding");
    let at = odd.len() - 6;
    let off = u32::from_le_bytes(odd[at..at + 4].try_into().unwrap()) + 7;
    odd[at..at + 4].copy_from_slice(&off.to_le_bytes());
    let f = roundtrip(&[&b"some data before "[..], &odd, b" and after"].concat(), &all());
    assert_eq!(modules(&f)[0], ZIP.name);
    // archives written by tools
    for name in ["py-stream.zip", "infozip.zip", "go.zip", "ditto.zip", "bsdtar.zip"] {
        let f = roundtrip(&fixture(&format!("codecs/aqr-zip/tests/data/{name}")), &all());
        // (and their text, a table of spaces, by aqr-xsv)
        assert_eq!(modules(&f)[..2], [ZIP.name, FLATE.name], "{name}");
    }
}

/// A ZIP archive cut short in its last entry (a download cut short): its entries are still
/// recompressed, as a file and found in data.
#[test]
fn zip_cut() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let t = text(50_000);
    let d = zip(&[("a.txt", &t, true), ("b.jpg", &jpeg, false), ("c.txt", &t, true)]);
    let cut = &d[..d.windows(4).rposition(|w| w == b"PK\x03\x04").unwrap() + 200];
    let f = roundtrip(cut, &all());
    assert_eq!(modules(&f), [ZIP.name, JPEG.name, FLATE.name, LOG.name]);
    let f = roundtrip(&[&b"some data before "[..], cut].concat(), &all());
    assert_eq!(modules(&f), [ZIP.name, JPEG.name, FLATE.name, LOG.name]);
}

/// An RGBA PNG file of a picture of `w` x `h` (noise, rows filtered with Sub), with the pixels
/// of `rect` (x, y, width, height) changed: a layer shown over it.
fn picture(w: usize, h: usize, rect: Option<(usize, usize, usize, usize)>) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..h {
        data.push(1);
        let mut left = [0u8; 4];
        for x in 0..w {
            let inside = rect.is_some_and(|(rx, ry, rw, rh)| (rx..rx + rw).contains(&x) && (ry..ry + rh).contains(&y));
            for (c, l) in left.iter_mut().enumerate() {
                let v = if inside {
                    ((x * 31) ^ (y * 17)) as u8
                } else {
                    (((x as u32).wrapping_mul(2654435761) ^ (y as u32 * 40503) ^ (c as u32 * 977)) >> 11) as u8
                };
                data.push(v.wrapping_sub(*l));
                *l = v;
            }
        }
    }
    let mut ihdr = (w as u32).to_be_bytes().to_vec();
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, d) in [(b"IHDR", ihdr), (b"IDAT", zlib(&data, 6)), (b"IEND", vec![])] {
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(&d);
        out.extend_from_slice(&aqr_common::crc32::hash(&out[start..]).to_be_bytes());
    }
    out
}

/// PNG files of a ZIP archive that are variants of a picture are one set, coded against each
/// other, and smaller than coded alone; one of another size is coded alone.
#[test]
fn zip_png_set() {
    let files = [
        picture(240, 160, None),
        picture(240, 160, Some((20, 30, 50, 40))),
        picture(240, 160, Some((100, 10, 30, 120))),
        picture(240, 160, Some((20, 30, 50, 40))).into_iter().rev().collect::<Vec<u8>>(),
        picture(100, 90, None),
    ];
    let names = ["a.png", "b.png", "c.png", "d.bin", "e.png"];
    let entries: Vec<(&str, &[u8], bool)> = names.iter().zip(&files).map(|(n, d)| (*n, &d[..], false)).collect();
    let d = zip(&entries);
    let f = roundtrip(&d, &all());
    assert_eq!(f.shared.len(), 1);
    assert_eq!(f.shared[0].sizes.len(), 3);
    let m = modules(&f);
    assert_eq!(
        (m.iter().filter(|&&m| m == PNG_SET.name).count(), m.iter().filter(|&&m| m == PNG.name).count()),
        (1, 1)
    );
    // smaller than without the set
    let records = |f: &Formula| -> usize {
        f.streams
            .iter()
            .filter(|s| matches!(&*s.class, "png/records" | "png/heads" | "png/rans" | "png/raw"))
            .map(|s| s.data.len())
            .sum()
    };
    let alone: usize = files[..3].iter().map(|d| records(&recompress(d, &all()))).sum();
    let set = records(&f) - records(&recompress(&files[4], &all()));
    assert!(set * 2 < alone, "{set} against {alone}");
    // archived and verified (the files alone evaluated beforehand but those of the set), and
    // not kept as they are (as verification failing would)
    let c = compress(&d, &all());
    assert!(decompress(&c, 1).unwrap() == d);
    let raw = aqr_archive::encode(&Formula::raw("raw", d.clone()), None, aqr_archive::Level::MID).unwrap().len();
    // (without the module blocks, which an archive of more files has once)
    let mut ms: Vec<_> = f.applies().iter().map(|a| a.module).collect();
    ms.dedup();
    let modules: usize = ms.iter().map(|&m| aqr_decompress::built(m).unwrap().block.len()).sum();
    assert!((c.len() - modules) * 10 < raw * 9, "{} against {raw}", c.len() - modules);
    // the same where the files coded alone would not pay (as this noise does not), the
    // modules the archive's anyway
    let f = roundtrip(&d, &Options { shared_modules: true, ..Options::default() });
    assert_eq!(f.shared.len(), 1);
    assert_eq!(f.shared[0].sizes.len(), 3);
}

/// Archives of archives, each level the same archive 16 times like 42.zip, down to a large run
/// of zeros: each level inflates one of them (the rest are taken again), and the zeros, past
/// what may be inflated, stay deflated.
#[test]
fn zip_nested_like_42() {
    let mut level = zip(&[("0.dll", &vec![0; 96 << 20], true)]);
    for name in ["page", "doc", "chapter", "book", "lib"] {
        let names: Vec<String> = (0..16).map(|i| format!("{name} {i:x}.zip")).collect();
        let es: Vec<(&str, &[u8], bool)> = names.iter().map(|n| (&n[..], &level[..], true)).collect();
        level = zip(&es);
    }
    let opt = Options { depth: 10, ..all() };
    let t = std::time::Instant::now();
    let f = roundtrip(&level, &opt);
    assert!(t.elapsed().as_secs() < 60);
    // five levels of archives (each in the deflated body of the one before, the innermost of
    // stored entries), and nothing inflated as much as the zeros
    let levels = [ZIP.name, FLATE.name].repeat(5);
    assert_eq!(modules(&f), [&levels[..], &[ZIP.name]].concat());
    let inflated: usize = f.streams.iter().filter(|s| s.class == "raw").map(|s| s.data.len()).sum();
    assert!(inflated < 64 << 20, "{inflated}");
    // with room for it, the zeros are inflated too
    let f = roundtrip(&level, &Options { expansion: 1 << 20, ..opt });
    let inflated: usize = f.streams.iter().filter(|s| s.class == "raw").map(|s| s.data.len()).sum();
    assert!(inflated >= 96 << 20, "{inflated}");
}

/// A 7z archive of 96 MiB of zeros (a few KB), past what may be inflated, stays as it is, its
/// LZMA2 not decoded; with room for it, it is taken.
#[test]
fn sevenz_past_expansion() {
    let zeros = vec![0; 96 << 20];
    let d = aqr_7z::write::solid(&[("zeros", &zeros)]);
    assert!(d.len() < 1 << 20, "{}", d.len());
    let raw = |f: &Formula| f.streams.iter().filter(|s| s.class == "raw").map(|s| s.data.len()).sum::<usize>();
    let f = roundtrip(&d, &all());
    assert!(raw(&f) < 64 << 20, "{}", raw(&f));
    let f = roundtrip(&d, &Options { expansion: 1 << 20, ..all() });
    assert!(raw(&f) >= 96 << 20, "{}", raw(&f));
}

/// An LZFSE stream of 96 MiB of zeros (a few KB), past what may be inflated, stays as it is;
/// with room for it, it is taken.
#[test]
fn bvx_past_expansion() {
    use aqr_bvx::plan::{self, Match, Part, Plan, Side};
    let data = vec![0; 96 << 20];
    let mut p = Plan::default();
    p.push_seg(&[Match { lits: 1, len: data.len() as u32 - 1, dist: 1 }], 0);
    let (ms, tail) = p.seg(0).unwrap();
    let mut left = plan::triples(ms, tail).count() as u32;
    while left > 0 {
        let n = left.min(aqr_bvx::recons::BLOCK_LMD);
        p.parts.push(Part::Lzfse(n, Side::USUAL));
        left -= n;
    }
    let mut pads = Vec::new();
    plan::shapes(&p, &mut |i, lits, _| {
        pads.push((i, (4 - lits % 4) % 4));
        Ok(())
    })
    .unwrap();
    for (i, pad) in pads {
        let Part::Lzfse(_, side) = &mut p.parts[i] else { unreachable!() };
        side.npad = pad as u8;
    }
    let mut d = Vec::new();
    plan::join(&data, &p, &p.counts().unwrap(), &mut d).unwrap();
    assert!(d.len() < 1 << 20, "{}", d.len());
    assert!(modules(&roundtrip(&d, &all9())).is_empty());
    assert_eq!(modules(&roundtrip(&d, &Options { expansion: 1 << 20, ..all9() })), [BVX.name]);
}

/// A database made by the sqlite3 tool from `sql`.
fn sqlite_db(sql: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("aqr-compress-test-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let out = std::process::Command::new("sqlite3")
        .arg(&path)
        .arg(sql)
        .output()
        .expect("the sqlite3 tool, which these tests need");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let d = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    d
}

#[path = "../../../codecs/aqr-clip/tests/common/mod.rs"]
mod clip;

/// A Clip Studio Paint file by its header: its tiles and database by clip-recons, the stream zlib
/// would not make (stored blocks) left in the skeleton and taken there by aqr-flate.
#[test]
fn clip_whole() {
    let f = roundtrip(&clip::sample(70), &all());
    let m = modules(&f);
    assert_eq!(m[0], CLIP.name, "{m:?}");
    let m = formats(&f);
    assert!(m.iter().all(|&n| n == CLIP.name || n == FLATE.name), "{m:?}");
    // looked for in other data too, by its header and size
    let inside = [&b"some data before "[..], &clip::sample(0), b"and after"].concat();
    assert!(modules(&roundtrip(&inside, &all())).contains(&CLIP.name));
}

#[test]
fn sqlite_whole() {
    let sql = "create table t(a integer primary key, b text);
        with recursive n(i) as (select 1 union all select i + 1 from n where i < 3000)
        insert into t select i, 'row ' || i || ' of the table, with some text' from n;";
    let db = sqlite_db(sql);
    assert_eq!(modules(&roundtrip(&db, &all())), [SQLITE.name]);
    // a database is a whole file: not looked for in the middle of data
    assert!(formats(&roundtrip(&[&b"some data before "[..], &db].concat(), &all())).is_empty());
}

/// A database made by the sqlite3 tool of `sql` given on its standard input.
fn sqlite_db_of(sql: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("aqr-compress-test-in-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut c = std::process::Command::new("sqlite3")
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the sqlite3 tool, which these tests need");
    c.stdin.take().unwrap().write_all(sql.as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let d = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    d
}

/// A database whose blobs are frames of libzstd at level 3 (as Distant Horizons' are), in pages
/// of overflow chains: the frames made again of their contents by zstd-frames, the rest kept.
#[test]
fn sqlite_zstd_whole() {
    let mut sql = String::from("create table t(a integer primary key, b blob, c blob);\n");
    for i in 0..200usize {
        let content: Vec<u8> = (0..2000 + 37 * i).map(|k| ((k / (1 + i % 5)) ^ (k % 7 * i)) as u8).collect();
        let hex = |d: &[u8]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let z = aqr_zstd::compress::compress(&content, 3).unwrap();
        let small = aqr_zstd::compress::compress(&content[..300], 3).unwrap();
        sql += &format!("insert into t values({i}, x'{}', x'{}');\n", hex(&z), hex(&small));
    }
    let db = sqlite_db_of(&sql);
    // (told from a plain database by its blobs)
    assert_eq!(aqr_compress::detect(&db), Some(aqr_compress::Format::SqliteZstd));
    let f = roundtrip(&db, &all());
    assert_eq!(modules(&f), [aqr_decompress::ZSTD_FRAMES.name]);
    // (one of plain blobs is aqr-sqlite's)
    let plain = sqlite_db_of(
        "create table t(a integer primary key, b blob);
        with recursive n(i) as (select 1 union all select i + 1 from n where i < 300)
        insert into t select i, randomblob(1000) from n;",
    );
    assert_eq!(aqr_compress::detect(&plain), Some(aqr_compress::Format::Sqlite));
    assert!(!modules(&roundtrip(&plain, &all())).contains(&aqr_decompress::ZSTD_FRAMES.name));
}

/// Distant Horizons' databases made up (aqr-minecraft's tests').
#[path = "../../../codecs/aqr-minecraft/tests/common/dh.rs"]
mod dh_db;

/// Distant Horizons' database: its blobs' frames made again (zstd-frames) of contents that dh-lods
/// makes, its parents' of their children.
#[test]
fn distant_horizons_whole() {
    let db = dh_db::database(4);
    let f = roundtrip(&db, &all());
    let m = modules(&f);
    assert!(m.contains(&aqr_decompress::ZSTD_FRAMES.name) && m.contains(&aqr_decompress::DH_LODS.name), "{m:?}");
    // named as SQLite's databases are (as in a directory, here a gzip member's name): the same,
    // not aqr-sqlite's
    let f = roundtrip(&gzip_named(&db, "DistantHorizons.sqlite"), &all());
    let m = modules(&f);
    assert!(m.contains(&aqr_decompress::DH_LODS.name) && !m.contains(&SQLITE.name), "{m:?}");
}

/// What recompressors know of their data refines what is made of it: the data of a gzip member
/// by its name, the contents of a ZIP archive's entries by theirs, a PDF file's streams by
/// what they are.
#[test]
fn kinds() {
    let flac = fixture("codecs/aqr-flac/tests/data/s16_f5.flac");
    // text and compressed data is not looked into
    for (name, found) in [("a", true), ("a.flac", true), ("a.txt", false), ("a.mp4", false)] {
        let f = roundtrip(&gzip_named(&flac, name), &all());
        let want: &[&str] = if found { &[FLATE.name, FLAC.name] } else { &[FLATE.name] };
        assert_eq!(modules(&f), want, "{name}");
    }
    // A file named so is one of its format, whatever it starts like, and not looked into where
    // its recompressor turns it down; what follows it is.
    // (no body the same as another, which would be taken again)
    let gz = |n| gzip(&text(n));
    let junk = |j: &[u8]| [j, &flac].concat();
    let d = zip(&[
        ("a.png", &gz(100_000), false),
        ("b.png", &junk(b"junk"), true),
        ("c.bin", &junk(b"other junk"), true),
        ("d.gz", &[gz(50_000), gz(60_000)].concat(), false),
        ("e.bin", &gz(70_000), false),
    ]);
    let f = roundtrip(&d, &all());
    // (d.gz's two members one application)
    assert_eq!(modules(&f), [ZIP.name, FLATE.name, FLATE.name, FLAC.name, FLATE.name], "{f}");
    // Pixels are not looked into, embedded files are, and what an image's filter after
    // FlateDecode decodes is taken as such: a JPEG file for DCTDecode.
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    for (dict, data, found) in [
        ("/Subtype /Image /Filter /FlateDecode", &flac, None),
        ("/Type /EmbeddedFile /Filter /FlateDecode", &flac, Some(FLAC.name)),
        ("/Subtype /Image /Filter [/FlateDecode /DCTDecode]", &jpeg, Some(JPEG.name)),
        ("/Subtype /Image /Filter [/FlateDecode /JPXDecode]", &[b"junk", &jpeg[..]].concat(), None),
    ] {
        let d = pdf(&[
            ("/Filter /FlateDecode", zlib(&text(200_000), 6)),
            (dict, zlib(data, 6)),
            ("/Filter /LZWDecode", text(1_000_000)),
        ]);
        let f = roundtrip(&d, &all());
        let want: Vec<&str> = [PDF.name].into_iter().chain(found).chain([FLATE.name]).collect();
        assert_eq!(modules(&f), want, "{dict}: {f}");
    }
}

/// A DEX file goes to aqr-dex, by its start or its name: one of strings alone, its header's
/// checksum and signature left as zeros (kept as they are).
#[test]
fn dex() {
    let strings: Vec<String> = (0..300).map(|i| format!("Lcom/example/pkg{}/Class{i};", i % 7)).collect();
    let n = strings.len();
    let ids = 0x70;
    let data = ids + 4 * n;
    let mut d = vec![0u8; data];
    for (i, s) in strings.iter().enumerate() {
        let at = d.len() as u32;
        d[ids + 4 * i..ids + 4 * i + 4].copy_from_slice(&at.to_le_bytes());
        d.push(s.len() as u8);
        d.extend_from_slice(s.as_bytes());
        d.push(0);
    }
    while !d.len().is_multiple_of(4) {
        d.push(0);
    }
    let map = d.len();
    d.extend_from_slice(&4u32.to_le_bytes());
    for (t, c, o) in [(0u16, 1u32, 0usize), (1, n as u32, ids), (0x2002, n as u32, data), (0x1000, 1, map)] {
        d.extend_from_slice(&t.to_le_bytes());
        d.extend_from_slice(&[0, 0]);
        d.extend_from_slice(&c.to_le_bytes());
        d.extend_from_slice(&(o as u32).to_le_bytes());
    }
    let len = d.len() as u32;
    d[..8].copy_from_slice(b"dex\n035\0");
    for (at, v) in
        [(0x20, len), (0x24, 0x70), (0x28, 0x12345678), (0x34, map as u32), (0x38, n as u32), (0x3c, ids as u32)]
    {
        d[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["dex-recons"]);
    assert_eq!(aqr_compress::kind_by_name(b"x/classes.dex"), aqr_formula::Kind::Format("dex"));
    // (taking its plan, to the page)
    let module = [aqr_decompress::built(aqr_decompress::DEX).expect("built").sha512_256];
    assert_eq!(within_plans("DEX of strings", &d, &module, true), 1);
}

/// A resource table goes to aqr-arsc, by its start or its name.
#[test]
fn arsc() {
    // (a table of one UTF-8 pool of strings)
    let strings: Vec<String> = (0..200).map(|i| format!("Some text of the app, number {i}")).collect();
    let mut data = Vec::new();
    let mut offs = Vec::new();
    for s in &strings {
        offs.extend_from_slice(&(data.len() as u32).to_le_bytes());
        data.extend_from_slice(&[s.len() as u8, s.len() as u8]);
        data.extend_from_slice(s.as_bytes());
        data.push(0);
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let n = strings.len() as u32;
    let pool_len = 28 + offs.len() + data.len();
    let mut d = vec![2, 0, 12, 0];
    d.extend_from_slice(&((12 + pool_len) as u32).to_le_bytes());
    d.extend_from_slice(&1u32.to_le_bytes());
    d.extend_from_slice(&[1, 0, 28, 0]);
    for v in [pool_len as u32, n, 0, 0x100, 28 + 4 * n, 0] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&offs);
    d.extend_from_slice(&data);
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["arsc-recons"]);
    // (taking its plan, to the page)
    let module = [aqr_decompress::built(aqr_decompress::ARSC).expect("built").sha512_256];
    assert_eq!(within_plans("resource table", &d, &module, true), 1);
    assert_eq!(aqr_compress::kind_by_name(b"x/resources.arsc"), aqr_formula::Kind::Format("arsc"));
}

/// A FASTA file of nucleotides goes to aqr-fasta, by its start or its name.
#[test]
fn fasta() {
    let mut d = b">chr test\n".to_vec();
    for i in 0..4000 {
        let line: Vec<u8> =
            (0..60).map(|j| if i % 500 < 5 { b'N' } else { b"ACGTacgtTTAG"[(i * 13 + j * 7 + j / 5) % 12] }).collect();
        d.extend_from_slice(&line);
        d.push(b'\n');
    }
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["fasta-recons"]);
    assert_eq!(aqr_compress::kind_by_name(b"x/chr1.fa"), aqr_formula::Kind::Format("fasta"));
}

/// A Wasm module goes to aqr-wasm, at the start of a file or within other data.
#[test]
fn wasm() {
    let d = fixture("crates/aqr-modules/wasm/bcj-x86.wasm");
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["wasm-recons"]);
    let inside = [&text(20_000)[..], &d, &text(20_000)].concat();
    let f = roundtrip(&inside, &all());
    assert_eq!(modules(&f), ["wasm-recons"], "{f}");
    assert_eq!(aqr_compress::kind_by_name(b"x/a.wasm"), aqr_formula::Kind::Format("wasm"));
}

/// A raw photograph (a TIFF holding lossless JPEGs) goes to jpeg-lossless-recons, and its
/// container's other JPEG (a preview of a kind this does not take) stays another's; a TIFF
/// without one is no business of it. The names CR2 and DNG tell the format.
#[test]
fn lossless_jpeg() {
    use aqr_jpeg::lossless::synthetic;
    let mut cr2 = b"II*\0\x08\0\0\0CR\x02\0 container ".to_vec();
    cr2.extend_from_slice(&synthetic(14, 200, 120, &[(1, 1), (1, 1)], 1, 0, 0, 1));
    cr2.extend_from_slice(&text(5_000));
    let f = roundtrip(&cr2, &all());
    assert!(modules(&f).contains(&"jpeg-lossless-recons"), "{f}");
    assert_eq!(aqr_compress::kind_by_name(b"x/IMG_1.cr2"), aqr_formula::Kind::Format("jpeg-lossless"));
    assert_eq!(aqr_compress::kind_by_name(b"x/a.dng"), aqr_formula::Kind::Format("jpeg-lossless"));
    // (the same file in other data is a TIFF no longer at the start)
    let tiff = [&b"II*\0\x08\0\0\0"[..], &text(30_000)].concat();
    let f = roundtrip(&tiff, &all());
    assert!(!modules(&f).contains(&"jpeg-lossless-recons"), "{f}");
}

/// A FITS file of a 16-bit image and a binary table, `n` × `n` pixels and rows.
fn fits_file(n: usize) -> Vec<u8> {
    let header = |cards: &[String]| {
        let mut h: Vec<u8> = cards.iter().flat_map(|c| format!("{c:<80}").into_bytes()).collect();
        h.extend(format!("{:<80}", "END").bytes());
        h.resize(h.len().next_multiple_of(2880), b' ');
        h
    };
    let kv = |k: &str, v: &dyn std::fmt::Display| format!("{k:<8}= {v:>20}");
    let mut d = header(&[kv("SIMPLE", &"T"), kv("BITPIX", &16), kv("NAXIS", &2), kv("NAXIS1", &n), kv("NAXIS2", &n)]);
    let noise = noise(n * n);
    for y in 0..n {
        for x in 0..n {
            d.extend(((x * 5 + y * 3) as i16 + (noise[y * n + x] % 16) as i16 - 1000).to_be_bytes());
        }
    }
    d.resize(d.len().next_multiple_of(2880), 0);
    d.extend(header(&[
        kv("XTENSION", &"'BINTABLE'"),
        kv("BITPIX", &8),
        kv("NAXIS", &2),
        kv("NAXIS1", &12),
        kv("NAXIS2", &n),
        kv("PCOUNT", &0),
        kv("GCOUNT", &1),
        kv("TFIELDS", &2),
        kv("TFORM1", &"'J       '"),
        kv("TFORM2", &"'D       '"),
    ]));
    for r in 0..n {
        d.extend((r as i32 * 4).to_be_bytes());
        d.extend((r as f64 / 3.0).to_be_bytes());
    }
    d.resize(d.len().next_multiple_of(2880), 0);
    d
}

/// A FITS file goes to aqr-fits, by its start (at the start of a file or in other data) or its
/// name.
#[test]
fn fits() {
    let d = fits_file(200);
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["fits-recons-image", "fits-recons-table"]);
    let f = roundtrip(&[&text(5000)[..], &d, b"after"].concat(), &all());
    assert_eq!(modules(&f), ["fits-recons-image", "fits-recons-table"]);
    assert_eq!(aqr_compress::kind_by_name(b"x/m31.fits"), aqr_formula::Kind::Format("fits"));
    assert_eq!(aqr_compress::kind_by_name(b"x/m31.fits.fz"), aqr_formula::Kind::Format("fits"));
}

/// A Wavefront OBJ file of a grid of `n` × `n` vertices, its normals and faces.
fn obj_file(n: usize) -> Vec<u8> {
    let mut d = b"# grid\nmtllib grid.mtl\no grid\n".to_vec();
    for y in 0..n {
        for x in 0..n {
            let h = ((x * 7 + y * 3) % 11) as f64 / 40.0;
            d.extend_from_slice(format!("v {:.6} {:.6} {:.6}\n", x as f64 / 8.0, h, y as f64 / 8.0).as_bytes());
        }
    }
    d.extend_from_slice(b"vn 0 1 0\nusemtl stone\ns 1\n");
    for y in 1..n {
        for x in 1..n {
            let (a, b) = ((y - 1) * n + x, y * n + x);
            d.extend_from_slice(format!("f {a}//1 {}//1 {}//1 {b}//1\n", a + 1, b + 1).as_bytes());
        }
    }
    d
}

/// A Wavefront OBJ file goes to aqr-obj, by its text: not an object file (COFF) of the same
/// extension, which its name does not tell apart.
#[test]
fn obj() {
    let d = obj_file(120);
    assert_eq!(aqr_compress::detect(&d), Some(aqr_compress::Format::Obj));
    let f = roundtrip(&d, &Options::default());
    assert_eq!(modules(&f), ["obj-recons"]);
    let mut coff = vec![0x64, 0x86, 2, 0, 0, 0, 0, 0, 0x40, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0];
    coff.extend_from_slice(b".text\0\0\0");
    coff.extend_from_slice(&d);
    // (text still, of so few other bytes: aqr-wrt's, which turns it down)
    assert_eq!(aqr_compress::detect(&coff), Some(aqr_compress::Format::Text));
    assert_eq!(aqr_compress::kind_by_name(b"x/mesh.obj"), aqr_formula::Kind::Unknown);
}

/// A git pack of `objects` (type and data), each a zlib stream at level 6, with its trailer.
fn git_pack(objects: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut d = b"PACK\0\0\0\x02".to_vec();
    d.extend_from_slice(&(objects.len() as u32).to_be_bytes());
    for (t, data) in objects {
        aqr_git::pack::put_header(*t, data.len() as u64, &mut d);
        d.extend_from_slice(&zlib(data, 6));
    }
    let sum = aqr_git::pack::sha1(&d);
    d.extend_from_slice(&sum);
    d
}

/// A git pack goes to aqr-git, its zlib streams to aqr-flate, at the start of a file only.
#[test]
fn git_pack_file() {
    let objects: Vec<(u8, Vec<u8>)> = (0..40)
        .map(|i| match i % 4 {
            0 => (1, format!("tree {i:040x}\nauthor A <a@b> 0 +0000\n\ncommit {i}\n").into_bytes()),
            _ => (3, prose(500 + i * 37)),
        })
        .collect();
    let d = git_pack(&objects);
    assert_eq!(aqr_compress::detect(&d), Some(aqr_compress::Format::GitPack));
    assert_eq!(aqr_compress::extent(aqr_compress::Format::GitPack, &d), Some(d.len()));
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f)[..2], ["git-pack-recons", "flate-set"]);
    // (not looked for in other data)
    let mut x = b"some bytes first".to_vec();
    x.extend_from_slice(&d);
    assert!(!modules(&recompress(&x, &all())).contains(&"git-pack-recons"));
}

/// A Minecraft region file of `n` chunks, each a zlib stream at level 6 (as Minecraft writes
/// them), laid out backwards, as aqr-minecraft's region files.
fn mca(n: usize) -> Vec<u8> {
    use aqr_minecraft::region::{HEADER, SECTOR};
    let mut d = vec![0; HEADER];
    for i in (0..n).rev() {
        let z = aqr_minecraft::layout::zlib_onto(&prose(3000 + 500 * i), Default::default(), Vec::new()).unwrap();
        let at = d.len();
        d.extend(((z.len() + 1) as u32).to_be_bytes());
        d.push(aqr_minecraft::region::ZLIB);
        d.extend_from_slice(&z);
        d.resize(d.len().next_multiple_of(SECTOR), 0);
        let l = ((at / SECTOR) as u32) << 8 | ((d.len() - at) / SECTOR) as u32;
        d[4 * i..][..4].copy_from_slice(&l.to_be_bytes());
    }
    d
}

/// A region file goes to aqr-minecraft, which makes its zlib streams again itself, at the start
/// of a file only.
#[test]
fn mca_file() {
    let d = mca(30);
    assert_eq!(aqr_compress::detect(&d), Some(aqr_compress::Format::Mca));
    assert_eq!(aqr_compress::kind_by_name(b"region/r.0.-1.mca"), aqr_formula::Kind::Format("mca"));
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["mca-recons"]);
    let mut x = b"some bytes first".to_vec();
    x.extend_from_slice(&d);
    assert!(!modules(&recompress(&x, &all())).contains(&"mca-recons"));
}

/// An HDF5 file goes to aqr-hdf5, its deflated chunks to aqr-flate (a dataset of floats by
/// aqr-hdf5's float model), also in other data.
#[test]
fn hdf5_file() {
    let d = fixture("codecs/aqr-hdf5/tests/data/sb0.h5");
    assert_eq!(aqr_compress::detect(&d), Some(aqr_compress::Format::Hdf5));
    assert_eq!(aqr_compress::extent(aqr_compress::Format::Hdf5, &d), Some(d.len()));
    assert_eq!(modules(&roundtrip(&d, &all())), [HDF5_FLOAT.name, FLATE.name]);
    let x = [&b"some bytes first"[..], &d, b"and after"].concat();
    assert_eq!(modules(&roundtrip(&x, &all())), [HDF5_FLOAT.name, FLATE.name]);
    // after a user block, at the start of a file
    let d = fixture("codecs/aqr-hdf5/tests/data/userblock.h5");
    assert_eq!(aqr_compress::detect(&d), Some(aqr_compress::Format::Hdf5));
    assert_eq!(modules(&roundtrip(&d, &all())), [FLATE.name]);
}

/// A DDS file of BC1 blocks of a smooth picture, `w` × `h` with `mips` mipmaps.
fn dds_file(w: u32, h: u32, mips: u32) -> Vec<u8> {
    let mut d = b"DDS ".to_vec();
    for v in [124, 0x2_1007, h, w, 0, 0, mips] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.resize(76, 0);
    for v in [32u32, 4] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(b"DXT1");
    d.resize(108, 0);
    d.extend_from_slice(&0x40_1008u32.to_le_bytes());
    d.resize(128, 0);
    for m in 0..mips {
        let (bw, bh) = ((w >> m).max(1).div_ceil(4), (h >> m).max(1).div_ceil(4));
        for by in 0..bh {
            for bx in 0..bw {
                let c1 = ((bx * 31 / bw) << 11 | (by * 63 / bh) << 5 | (m * 4)) as u16;
                d.extend_from_slice(&(c1 + 0x0821).to_le_bytes());
                d.extend_from_slice(&c1.to_le_bytes());
                let i = (bx * 7 + by * 13 + bx * by) as usize;
                d.extend_from_slice(&[0x00, 0x55, 0xaa, 0xff, 0x1b, 0xe4][i % 6..][..1].repeat(4));
            }
        }
    }
    d
}

/// A DDS texture goes to aqr-tex, by its start or its name, and is found in other data. A large
/// one is coded in stripes, decoded apart (as tasks of the Wasm module).
#[test]
fn dds() {
    let d = dds_file(64, 64, 7);
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f), ["bcn-recons"]);
    let mut other = vec![0x5a; 1000];
    other.extend_from_slice(&d);
    other.extend_from_slice(&[0x5a; 1000]);
    let f = roundtrip(&other, &all());
    assert_eq!(modules(&f), ["bcn-recons"]);
    assert_eq!(aqr_compress::kind_by_name(b"x/tex.DDS"), aqr_formula::Kind::Format("dds"));
    let f = roundtrip(&dds_file(1024, 1024, 2), &all());
    assert_eq!(modules(&f), ["bcn-recons"]);
}

/// Text goes to aqr-wrt where that pays: a whole file of text bytes, and data of a name telling
/// text (a gzip member's); not text that is short, or has many other bytes, or of no words.
#[test]
fn text_words() {
    let d = natural(400_000, false);
    assert_eq!(modules(&roundtrip(&d, &all())), [WRT.name]);
    assert_eq!(modules(&roundtrip(&gzip_named(&d, "a.txt"), &all())), [FLATE.name, WRT.name]);
    assert_eq!(modules(&roundtrip(&gzip(&d), &all())), [FLATE.name, WRT.name]);
    // as aqr-wrt tells, whatever the archive would make of the file without it
    assert_eq!(modules(&roundtrip(&d, &Options::default())), [WRT.name]);
    assert!(modules(&roundtrip(&d[..200_000], &all())).is_empty());
    // (a few other bytes taken, as DOS's end of file: not more than 1 in 1000)
    assert_eq!(modules(&roundtrip(&[&d[..], b"\x1a"].concat(), &all())), [WRT.name]);
    let mut odd = d.clone();
    (0..odd.len() / 500).for_each(|i| odd[i * 500 + 1] = 0);
    assert!(modules(&roundtrip(&odd, &all())).is_empty());
    // (lines of a few shapes, by aqr-log)
    assert_eq!(modules(&roundtrip(&text(400_000), &all())), [LOG.name]);
    // text of Hangul by its own module
    let d = natural(400_000, true);
    assert_eq!(modules(&roundtrip(&d, &all())), [WRT_HANGUL.name]);
}

/// A ustar header of `name` for a body of `n` bytes.
fn tar_header(name: &str, n: usize) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[124..136].copy_from_slice(format!("{n:011o}\0").as_bytes());
    h[136..148].copy_from_slice(b"14123456701\0");
    h[156] = b'0';
    h[257..265].copy_from_slice(b"ustar\x0000");
    let sum: u32 = h.iter().map(|&b| b as u32).sum::<u32>() + 8 * b' ' as u32;
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut d = Vec::new();
    for (name, body) in files {
        d.extend(tar_header(name, body.len()));
        d.extend_from_slice(body);
        d.resize(d.len().next_multiple_of(512), 0);
    }
    d.resize(d.len() + 10240 - d.len() % 10240, 0);
    d
}

/// A file alone whose members are sealed as they are made (a tar archive's), a member holding
/// formulas kept beside their data (a ZIP archive's PNG files, losing only by their module):
/// what was kept beside is resolved before the member is sealed (an MSI file's cabinet of
/// programs panicked so: "an alternative not resolved").
#[test]
fn sealed_member_with_alternatives() {
    let big = natural(100_000, false).repeat(10);
    let z = zip(&[
        ("big.txt", &big, true),
        ("a.png", &picture(160, 120, None), false),
        ("b.png", &picture(320, 240, None), false),
    ]);
    let t = tar(&[("a.zip", &z), ("a.txt", &text(5000))]);
    let c = compress(&t, &Options::default());
    assert!(decompress(&c, 1).unwrap() == t);
}

/// ar, tar and cpio archives go to aqr-bundle, and their members to their recompressors (by
/// their names, or found in them); a tar archive in a gzip file too.
#[test]
fn bundles() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let png = picture(64, 48, None);
    let t = tar(&[
        ("a.txt", &text(5000)),
        ("b.jpg", &jpeg),
        ("c.bin", &[&noise(100)[..], &zlib(&text(30_000), 6)].concat()),
        ("d.png", &png),
    ]);
    let f = roundtrip(&t, &all());
    assert_eq!(modules(&f), [BUNDLE.name, JPEG.name, FLATE.name, PNG.name], "{f}");
    let f = roundtrip(&gzip_named(&t, "x.tar"), &all());
    assert_eq!(modules(&f), [FLATE.name, BUNDLE.name, JPEG.name, FLATE.name, PNG.name], "{f}");
    // found where a file starts: ar and cpio of ASCII headers, not tar
    let ar = fixture("codecs/aqr-bundle/tests/data/llvm-gnu.a");
    let cpio = fixture("codecs/aqr-bundle/tests/data/bsdtar-newc.cpio");
    let d = [&noise(1000)[..], &ar, &noise(1000), &cpio, &t].concat();
    let f = roundtrip(&d, &all());
    // (the Mach-O objects of the ar archive by aqr-exe)
    assert_eq!(modules(&f).iter().filter(|&&m| m == BUNDLE.name).count(), 2, "{f}");
    assert_eq!(aqr_compress::kind_by_name(b"x/y.tar"), aqr_formula::Kind::Format("tar"));
}

/// An asar archive of `files` (name, contents), as @electron/asar writes one: a header of
/// their sizes and offsets, then their contents.
fn asar_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut json, mut data) = (String::from("{\"files\":{"), Vec::new());
    for (k, (name, body)) in files.iter().enumerate() {
        let entry = format!("{{\"size\":{},\"offset\":\"{}\"}}", body.len(), data.len());
        json.push_str(&format!("{}\"{name}\":{entry}", if k > 0 { "," } else { "" }));
        data.extend_from_slice(body);
    }
    json.push_str("}}");
    let pad = json.len().next_multiple_of(4) - json.len();
    let c = (4 + json.len() + pad) as u32;
    let mut d: Vec<u8> = [4, c + 4, c, json.len() as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
    d.extend_from_slice(json.as_bytes());
    d.resize(d.len() + pad, 0);
    d.extend_from_slice(&data);
    d
}

/// asar archives go to aqr-asar, and their files to their recompressors by their names.
#[test]
fn asar() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let png = picture(64, 48, None);
    let text = text(5000);
    let files: [(&str, &[u8]); 3] = [("a.txt", &text), ("img/b.jpg", &jpeg), ("img/d.png", &png)];
    let f = roundtrip(&asar_of(&files), &all());
    assert_eq!(modules(&f), [ASAR.name, JPEG.name, PNG.name], "{f}");
    assert_eq!(aqr_compress::kind_by_name(b"resources/app.asar"), aqr_formula::Kind::Format("asar"));
}

/// A file alone shares what its parts hold of each other, as a batch's files do: the same
/// member twice in a tar archive is stored once.
#[test]
fn file_alone_shares() {
    let body = noise(5000);
    let t = tar(&[("a.bin", &body), ("b.bin", &body)]);
    let (_, f) = aqr_compress::compress_formula(&t, &all());
    let bytes: usize = f.streams.iter().map(|s| s.data.len()).sum();
    assert!(bytes < 2 * body.len(), "{bytes} bytes: {f}");
}

/// A GIF file is not taken as compressed already, stored as it is: its LZW compresses poorly,
/// and some writers' far less (Dropbox's animations come to a sixth at zstd -3).
#[test]
fn gif_compressed_further() {
    let t = tar(&[("a.gif", &text(20_000))]);
    let c = compress(&t, &all());
    assert!(c.len() < 10_000, "{} bytes", c.len());
}

/// A bundle does not count as a format deeper: a JPEG file in a ZIP archive in a tar archive in
/// gzip is recompressed as one in a ZIP archive in gzip is.
#[test]
fn bundles_not_deeper() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let z = zip(&[("a.jpg", &jpeg, false), ("b.txt", &text(3000), false)]);
    let d = gzip_named(&tar(&[("x.zip", &z)]), "x.tar");
    let f = roundtrip(&d, &Options { smaller: false, ..Options::default() });
    assert_eq!(modules(&f), [FLATE.name, BUNDLE.name, ZIP.name, JPEG.name], "{f}");
}

/// The archive declares each application's memory limit from its module's plan, and the
/// modules run as WebAssembly within it: a FLAC file (a pipeline of tasks) and a JPEG, kept
/// recompressed however small, with verification on and off (the limits worked out by the
/// prevalidation, or of their own).
#[test]
fn memory_declared() {
    let files = [fixture("codecs/aqr-flac/tests/data/s16_f5.flac"), fixture("codecs/aqr-jpeg/tests/data/gradient.jpg")];
    for d in &files {
        for verify in [true, false] {
            let c = compress(d, &Options { verify, ..all() });
            let alone = WASM.write().unwrap_or_else(PoisonError::into_inner);
            aqr_decompress::record_applications(true);
            let out = aqr_archive::decode(&c, &aqr_decompress::Wasm);
            let applied = aqr_decompress::record_applications(false);
            drop(alone);
            assert!(out.as_ref().is_ok_and(|o| o == d), "{:?}", out.err());
            assert!(!applied.is_empty(), "no application");
            for a in applied {
                assert!(a.limit != u64::MAX, "no limit declared");
                assert!(a.limit >= a.working + a.imported, "{} < {} + {}", a.limit, a.working, a.imported);
            }
        }
    }
}

/// lz4-recons lays its memory out as a stack (`aqr_api::stack`), and its limit is its plan,
/// declared without room: each fixture decoded as WebAssembly within it, its working memory
/// that of the plan (to the page). Of blocks (mozlz4) and frames, empty to large, every size of
/// block and checksums.
#[test]
fn lz4_plan_holds() {
    let lz4 = aqr_decompress::built(LZ4).expect("built").sha512_256;
    let dir = format!("{}/../../codecs/aqr-lz4/tests/data", env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        if path.to_string_lossy().contains("linked") {
            continue;
        }
        let d = std::fs::read(&path).unwrap();
        let c = compress(&d, &Options { smaller: false, ..all() });
        let alone = WASM.write().unwrap_or_else(PoisonError::into_inner);
        aqr_decompress::record_applications(true);
        let out = aqr_archive::decode(&c, &aqr_decompress::Wasm);
        let applied = aqr_decompress::record_applications(false);
        drop(alone);
        assert!(out.as_ref().is_ok_and(|o| o == &d), "{path:?}: {:?}", out.err());
        for a in applied.iter().filter(|a| a.hash == lz4) {
            let plan = a.limit - a.imported;
            println!("{:?}: plan {plan} working {}", path.file_name().unwrap(), a.working);
            assert!(a.working <= plan && plan - a.working < 1 << 16, "{path:?}: plan {plan}, working {}", a.working);
            seen += 1;
        }
    }
    assert!(seen > 10, "{seen} applications of lz4-recons");
}

/// zip-recons lays its memory out as a stack too, its limit its plan: each fixture decoded as
/// WebAssembly within it (stored, deflated, kept and repeated bodies, descriptors, zip64).
#[test]
fn zip_plan_holds() {
    let zip = aqr_decompress::built(ZIP).expect("built").sha512_256;
    let dir = format!("{}/../../codecs/aqr-zip/tests/data", env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        let d = std::fs::read(&path).unwrap();
        seen += zip_within_plan(&path.to_string_lossy(), &d, zip);
    }
    // many entries, a large stored body, bodies taken again (stored and deflated), noise
    let text = |n: usize, s: usize| {
        (0..n).flat_map(|i| format!("line {i}: entry {s} of the set\n").into_bytes()).collect::<Vec<u8>>()
    };
    let mut entries: Vec<(String, Vec<u8>, bool)> =
        (0..3000).map(|i| (format!("dir{}/file{i:05}.txt", i % 40), text(20 + i % 50, i), true)).collect();
    let big = text(200_000, 7);
    for (name, deflate) in
        [("big-stored", false), ("big-deflated", true), ("again-stored", false), ("again-deflated", true)]
    {
        entries.push((name.into(), big.clone(), deflate));
    }
    entries.push(("noise".into(), noise(3 << 20), false));
    seen += zip_within_plan("made", &zip_of(&entries), zip);
    assert!(seen > 5, "{seen} applications of zip-recons");
}

/// A ZIP archive of `entries` (name, data, whether deflated), local headers then the central
/// directory, without descriptors.
fn zip_of(entries: &[(String, Vec<u8>, bool)]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, data, deflate) in entries {
        let body = match deflate {
            true => {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            false => data.clone(),
        };
        let crc = aqr_common::crc32::hash(data);
        let fields = |out: &mut Vec<u8>| {
            out.extend_from_slice(&[20, 0, 0, 0, if *deflate { 8 } else { 0 }, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
        };
        let at = out.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        fields(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&body);
        central.extend_from_slice(b"PK\x01\x02\x14\x00");
        fields(&mut central);
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&[0, 0, 0, 0]);
        central.extend_from_slice(&at.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let (cd, n) = (out.len() as u32, entries.len() as u16);
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

/// `d` compressed and decoded as WebAssembly, the applications of the module of hash `module`
/// within their plans: how many there were.
fn zip_within_plan(what: &str, d: &[u8], module: [u8; 32]) -> usize {
    within_plans(what, d, &[module], false)
}

/// `d` compressed and decoded as WebAssembly, the applications of the modules of hashes
/// `modules` within their plans (and their plans exactly, to the page, where `exact`): how many
/// there were.
fn within_plans(what: &str, d: &[u8], modules: &[[u8; 32]], exact: bool) -> usize {
    let mut seen = 0;
    {
        let c = compress(d, &Options { smaller: false, ..all() });
        let alone = WASM.write().unwrap_or_else(PoisonError::into_inner);
        aqr_decompress::record_applications(true);
        let out = aqr_archive::decode(&c, &aqr_decompress::Wasm);
        let applied = aqr_decompress::record_applications(false);
        drop(alone);
        let path = what;
        assert!(out.as_ref().is_ok_and(|o| o == d), "{path:?}: {:?}", out.err());
        for a in applied.iter().filter(|a| modules.contains(&a.hash)) {
            let plan = a.limit - a.imported;
            println!("{path}: plan {plan} working {}", a.working);
            assert!(a.working <= plan, "{path:?}: plan {plan}, working {}", a.working);
            assert!(!exact || plan - a.working < 1 << 16, "{path:?}: plan {plan}, working {}", a.working);
            seen += 1;
        }
    }
    seen
}

/// gif-recons takes its plan at most, to the page, on the test files.
#[test]
fn gif_plan_holds() {
    let modules = [aqr_decompress::built(aqr_decompress::GIF).expect("built").sha512_256];
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../codecs/aqr-gif/tests/data");
    let mut seen = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        seen += within_plans(&path.to_string_lossy(), &std::fs::read(&path).unwrap(), &modules, true);
    }
    assert!(seen >= 10, "{seen} applications");
}

/// A ZIP layout's `again` (the bytes of the deflated bodies taken again, which zip-recons
/// reserves) bounds them: one byte short, the archive is invalid, natively and as WebAssembly.
#[test]
fn zip_again_checked() {
    let big: Vec<u8> = (0..20_000).flat_map(|i| format!("line {i} of the body\n").into_bytes()).collect();
    let entries = [("a.txt".to_string(), big.clone(), true), ("b.txt".into(), big, true)];
    let d = zip_of(&entries);
    let mut f = recompress(&d, &all());
    let s = f.streams.iter().position(|s| s.class == "zip/layout").expect("a layout");
    let layout = f.streams[s].data.to_vec();
    let mut at = 0;
    aqr_common::varint::get(&layout, &mut at).unwrap();
    let start = at;
    let again = aqr_common::varint::get(&layout, &mut at).unwrap();
    assert!(again > 0, "no deflated body taken again");
    let mut short = layout[..start].to_vec();
    aqr_common::varint::put(&mut short, again - 1);
    short.extend_from_slice(&layout[at..]);
    assert_eq!(short.len(), layout.len());
    *f.streams[s].data.to_mut() = short;
    assert!(f.eval(&Native::default()).is_err(), "evaluated natively");
    let c = encoder().encode(&f, None).unwrap();
    let w = {
        let _shared = WASM.read().unwrap_or_else(PoisonError::into_inner);
        aqr_archive::decode(&c, &aqr_decompress::Wasm)
    };
    assert!(w.is_err(), "decoded as WebAssembly");
}

/// The filters of aqr-bcj (the branch converters, Delta, BCJ2, Swap2 and Swap4) lay their memory
/// out as a stack, their limits their plans, exactly: of the filtered streams of `.xz` and 7z
/// fixtures.
#[test]
fn bcj_plans_hold() {
    use aqr_decompress::*;
    let filters = MODULES.iter().filter(|m| m.name.starts_with("bcj"));
    let modules: Vec<[u8; 32]> = filters.map(|&m| built(m).expect("built").sha512_256).collect();
    let mut seen = 0;
    for t in ["x86", "powerpc", "ia64", "arm", "armthumb", "sparc", "arm64", "riscv", "delta", "chain"] {
        seen += within_plans(t, &fixture(&format!("codecs/aqr-lzma/tests/data/filter-{t}.xz")), &modules, true);
    }
    for t in ["bcj2", "arm64", "delta", "swap2", "swap4"] {
        seen += within_plans(t, &fixture(&format!("codecs/aqr-7z/tests/data/filter-{t}.7z")), &modules, true);
    }
    assert!(seen >= 15, "{seen} applications of the filters");
}

/// lzo-recons lays its memory out as a stack, its limit its plan, exactly: of the fixtures (lzop
/// files, and raw LZO1X streams).
#[test]
fn lzo_plan_holds() {
    let lzo = aqr_decompress::built(LZO).expect("built").sha512_256;
    let dir = format!("{}/../../codecs/aqr-lzo/tests/data", env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        seen += within_plans(&path.to_string_lossy(), &std::fs::read(&path).unwrap(), &[lzo], true);
    }
    assert!(seen >= 5, "{seen} applications of lzo-recons");
}

/// asar-recons and bundle-recons lay their memory out as stacks, their limits their plans,
/// exactly: of the ar, tar and cpio fixtures, and of asar archives of a few files and of many.
#[test]
fn asar_bundle_plans_hold() {
    let modules = [ASAR, BUNDLE].map(|m| aqr_decompress::built(m).expect("built").sha512_256);
    let dir = format!("{}/../../codecs/aqr-bundle/tests/data", env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        seen += within_plans(&path.to_string_lossy(), &std::fs::read(&path).unwrap(), &modules, true);
    }
    let bodies: Vec<(String, Vec<u8>)> =
        (0..2000).map(|i| (format!("d{}/f{i}.txt", i % 30), text(100 + i % 700))).collect();
    let files: Vec<(&str, &[u8])> = bodies.iter().map(|(n, b)| (&n[..], &b[..])).collect();
    seen += within_plans("asar of many", &asar_of(&files), &modules, true);
    seen += within_plans("asar of a few", &asar_of(&files[..3]), &modules, true);
    assert!(seen >= 15, "{seen} applications");
}

/// `f`, declared as the compressor declares it, decoded as WebAssembly: each application of
/// the `modules` took its plan, to the page, counted in `seen` (by module). The number of
/// applications of any of the `modules` in `f` is given.
fn formula_plans_hold(
    what: &str,
    mut f: aqr_formula::Formula,
    d: &[u8],
    modules: &[[u8; 32]],
    seen: &mut [usize],
) -> usize {
    aqr_compress::declare_memory(&mut f);
    let c = encoder().encode(&f, None).unwrap();
    let alone = WASM.write().unwrap_or_else(PoisonError::into_inner);
    aqr_decompress::record_applications(true);
    let out = aqr_archive::decode(&c, &aqr_decompress::Wasm);
    let applied = aqr_decompress::record_applications(false);
    drop(alone);
    assert!(out.as_ref().is_ok_and(|o| o == d), "{what}: {:?}", out.err());
    let mut n = 0;
    for a in &applied {
        let Some(k) = modules.iter().position(|&h| h == a.hash) else { continue };
        let plan = a.limit - a.imported;
        println!("{what}: plan {plan} working {}", a.working);
        assert!(a.working <= plan && plan - a.working < 1 << 16, "{what}: plan {plan}, working {}", a.working);
        seen[k] += 1;
        n += 1;
    }
    n
}

/// The modules of aqr-infer-recs lay their memory out as stacks, their limits their plans,
/// exactly: of a table of fields, entries by their lengths, and a catalogue of float fields
/// (as aqr-infer-recs' test makes it), each formula declared as the compressor declares it and
/// decoded as WebAssembly; and of the same cut into groups of rows (applications over slices of
/// the one stream of planes), several applications of each module.
#[test]
fn recs_plans_hold() {
    let modules = [RECS_FIELDS, RECS_ENTRIES, aqr_infer_recs::formula::FLOATS]
        .map(|m| aqr_decompress::built(m).expect("built").sha512_256);
    // stars of 28 bytes: two f64 and two f32 fields of radians by constants of their own
    let mut r = 3u64;
    let mut below = |n: u64| {
        r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (r >> 33) % n
    };
    let mut catalogue = Vec::new();
    for _ in 0..20_000 {
        let (ra, dec) = (below(86_400_000), below(3_600_000) as f64 - 1_800_000.0);
        catalogue.extend((ra as f64 / 3_600_000.0 * 15.0 * 0.0174532925199433).to_le_bytes());
        catalogue.extend((dec * (std::f64::consts::PI / 64_800_000.0)).to_le_bytes());
        catalogue.extend((600 + below(400) as i32).to_le_bytes());
        catalogue.extend((((below(2000) as f64 - 1000.0) * std::f64::consts::PI / 432_000_000.0) as f32).to_le_bytes());
        catalogue.extend((((below(2000) as f64 - 1000.0) * std::f64::consts::PI / 648_000_000.0) as f32).to_le_bytes());
    }
    let mut seen = [0; 3];
    for (what, d, chains) in
        [("table", table(20_000), false), ("entries", entries(3_000), true), ("catalogue", catalogue, false)]
    {
        let choices = aqr_infer_recs::choose(&d, aqr_infer_recs::candidates(&d, chains, 1), 1).0;
        let whole = aqr_infer_recs::formula::formula(&d, &choices);
        let n = formula_plans_hold(what, whole, &d, &modules, &mut seen);
        // (groups of a few thousand rows: the applications of the region over slices)
        let cut = aqr_infer_recs::formula::formula_in(&d, &choices, 40_000, 3_000);
        let m = formula_plans_hold(&format!("{what} in groups"), cut, &d, &modules, &mut seen);
        assert!(m > n, "{what}: {m} applications in groups, {n} in one");
    }
    assert!(seen.iter().all(|&n| n > 0), "{seen:?} applications of recs-fields, -entries, -floats");
}

/// xsv-recons lays its memory out as a stack, its limit its plan, exactly, for a table in
/// segments (applications over slices of the seven streams, a Concat of them), as for one
/// application: CSV and TSV tables of 20000 records, in segments of 40 KB.
#[test]
fn xsv_plans_hold() {
    let modules = [aqr_decompress::built(aqr_decompress::XSV).expect("built").sha512_256];
    let mut seen = [0];
    for delim in [",", "\t"] {
        let mut t = format!("id{delim}name{delim}price{delim}when\n");
        for i in 0..20_000 {
            t += &format!(
                "{i}{delim}\"item {}\"{delim}{}.{:02}{delim}2026-11-{:02}\n",
                i % 977,
                i % 300,
                i % 100,
                1 + i % 28
            );
        }
        let d = t.as_bytes();
        let whole = aqr_xsv::formula::encode_in(d, aqr_xsv::formula::SEGMENT, false).expect("a table");
        let n = formula_plans_hold(&format!("table {delim:?}"), whole, d, &modules, &mut seen);
        let cut = aqr_xsv::formula::encode_in(d, 40_000, false).expect("a table");
        let m = formula_plans_hold(&format!("table {delim:?} in segments"), cut, d, &modules, &mut seen);
        assert!(n == 1 && m >= 10, "{delim:?}: {m} applications in segments, {n} in one");
    }
}

/// xsv-recons and mszip-recons lay their memory out as stacks, their limits their plans: of CSV
/// and TSV tables (exactly, to the page), and of the cabinet fixtures (within their plans: theirs
/// counts the codes of fixed and of dynamic DEFLATE blocks, either of which a cabinet may lack).
#[test]
fn xsv_mszip_plans_hold() {
    let (xsv, mszip) = (aqr_decompress::XSV, aqr_decompress::MSZIP);
    let [xsv, mszip] = [xsv, mszip].map(|m| aqr_decompress::built(m).expect("built").sha512_256);
    let mut seen = 0;
    for delim in [",", "\t"] {
        let mut t = format!("id{delim}name{delim}price{delim}when\n");
        for i in 0..20_000 {
            t += &format!(
                "{i}{delim}\"item {}\"{delim}{}.{:02}{delim}2026-11-{:02}\n",
                i % 977,
                i % 300,
                i % 100,
                1 + i % 28
            );
        }
        seen += within_plans(&format!("table {delim}"), t.as_bytes(), &[xsv], true);
    }
    let dir = format!("{}/../../codecs/aqr-mszip/tests/data", env!("CARGO_MANIFEST_DIR"));
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        seen += within_plans(&path.to_string_lossy(), &std::fs::read(&path).unwrap(), &[mszip], false);
    }
    assert!(seen >= 5, "{seen} applications");
}

/// hdf5-recons-float and fits-recons-table lay their memory out as stacks, their limits their
/// plans, exactly: of the HDF5 and FITS fixtures.
#[test]
fn hdf5_fits_plans_hold() {
    let modules =
        [aqr_decompress::FITS_TABLE, aqr_decompress::HDF5_FLOAT, aqr_decompress::FITS_IMAGE, aqr_decompress::FITS_RICE];
    let modules = modules.map(|m| aqr_decompress::built(m).expect("built").sha512_256);
    let mut seen = 0;
    for dir in ["codecs/aqr-hdf5/tests/data", "codecs/aqr-fits/tests/data"] {
        for e in std::fs::read_dir(format!("{}/../../{dir}", env!("CARGO_MANIFEST_DIR"))).unwrap() {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|x| x == "py") {
                continue;
            }
            seen += within_plans(&path.to_string_lossy(), &std::fs::read(&path).unwrap(), &modules, true);
        }
    }
    // a binary table of 20000 rows: an integer, a float, a string
    let card = |s: String| format!("{s:<80}").into_bytes();
    let header = |cards: &[String]| {
        let mut h: Vec<u8> = cards.iter().flat_map(|c| card(c.clone())).collect();
        h.extend(card("END".into()));
        h.resize(h.len().next_multiple_of(2880), b' ');
        h
    };
    let kv = |k: &str, v: &str| format!("{k:<8}= {v:>20}");
    let rows: i32 = 20_000;
    let mut d = header(&[kv("SIMPLE", "T"), kv("BITPIX", "8"), kv("NAXIS", "0")]);
    let cards: Vec<String> = [
        ("XTENSION", "'BINTABLE'".to_string()),
        ("BITPIX", "8".into()),
        ("NAXIS", "2".into()),
        ("NAXIS1", "16".into()),
        ("NAXIS2", rows.to_string()),
        ("PCOUNT", "0".into()),
        ("GCOUNT", "1".into()),
        ("TFIELDS", "3".into()),
        ("TFORM1", "'1J      '".into()),
        ("TFORM2", "'1E      '".into()),
        ("TFORM3", "'8A      '".into()),
    ]
    .iter()
    .map(|(k, v)| kv(k, v))
    .collect();
    d.extend(header(&cards));
    for i in 0..rows {
        d.extend((i * 3).to_be_bytes());
        d.extend((i as f32 * 0.25).to_be_bytes());
        d.extend(format!("{:<8}", format!("row{}", i % 1000)).bytes());
    }
    d.resize(d.len().next_multiple_of(2880), 0);
    let tables = within_plans("binary table", &d, &modules[..1], true);
    assert!(tables > 0, "no application of fits-recons-table");
    // an image of 640 × 480 16-bit pixels, smooth with noise
    let (w, h) = (640, 480);
    let mut d =
        header(&[kv("SIMPLE", "T"), kv("BITPIX", "16"), kv("NAXIS", "2"), kv("NAXIS1", "640"), kv("NAXIS2", "480")]);
    let mut x = 1u32;
    for i in 0..w * h {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let v = (i % w) * 7 + (i / w) * 5 + (x >> 28) as i32;
        d.extend((v as i16).to_be_bytes());
    }
    d.resize(d.len().next_multiple_of(2880), 0);
    // (in the pyramid mode, whose plan takes each level's largest phase, a page over here)
    let images = within_plans("image", &d, &modules[2..3], false);
    assert!(images > 0, "no application of fits-recons-image");
    assert!(seen + tables + images >= 12, "{seen} + {tables} + {images} applications");
}

/// `d` as base64 of the standard alphabet, padded, in lines of `line` characters joined by `sep`.
fn base64_lines(d: &[u8], line: usize, sep: &[u8]) -> Vec<u8> {
    let table = aqr_b2t::module::STANDARD;
    let mut chars = Vec::new();
    for g in d.chunks(3) {
        let v = (g[0] as u32) << 16 | (*g.get(1).unwrap_or(&0) as u32) << 8 | *g.get(2).unwrap_or(&0) as u32;
        (0..g.len() + 1).for_each(|i| chars.push(table[(v >> (18 - 6 * i) & 63) as usize]));
        chars.resize(chars.len() + 3 - g.len(), b'=');
    }
    chars.chunks(line).collect::<Vec<_>>().join(sep)
}

/// A MIME message with JPEG attachments is the message without them (as text) and each
/// attachment as the file it is; a message with none of them is text.
#[test]
fn b2t_attachments() {
    let jpeg = [
        fixture("codecs/aqr-jpeg/tests/data/gradient.jpg"),
        fixture("codecs/aqr-jpeg/tests/data/prog_script_recode.jpg"),
    ];
    let mut d =
        b"From: a@example.org\r\nSubject: pictures\r\nContent-Type: multipart/mixed; boundary=XX\r\n\r\n".to_vec();
    d.extend_from_slice(&natural(3000, false));
    for (i, j) in jpeg.iter().enumerate() {
        d.extend_from_slice(b"--XX\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n\r\n");
        d.extend(base64_lines(j, 76, b"\r\n"));
        d.extend_from_slice(format!("\r\n\r\nattachment {i}\r\n").as_bytes());
    }
    d.extend_from_slice(b"--XX--\r\n");
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f).iter().filter(|&&m| m == "b2t-recons").count(), 1, "{f}");
    assert_eq!(modules(&f).iter().filter(|&&m| m == JPEG.name).count(), 2, "{f}");
    // (no block: the text, as before)
    let f = roundtrip(&text(5000), &all());
    assert!(!modules(&f).contains(&"b2t-recons"), "{f}");
}

/// `d` as hexadecimal of lowercase digits in lines of `line` characters joined by CRLF.
fn hex_lines(d: &[u8], line: usize) -> Vec<u8> {
    let chars: Vec<u8> = d
        .iter()
        .flat_map(|&b| [b"0123456789abcdef"[(b >> 4) as usize], b"0123456789abcdef"[(b & 15) as usize]])
        .collect();
    chars.chunks(line).collect::<Vec<_>>().join(&b"\r\n"[..])
}

/// An RTF file with JPEG pictures in `\pict` is the file without them (as text) and each
/// picture as the JPEG it is.
#[test]
fn b2t_hexadecimal_pictures() {
    let jpeg = [
        fixture("codecs/aqr-jpeg/tests/data/gradient.jpg"),
        fixture("codecs/aqr-jpeg/tests/data/prog_script_recode.jpg"),
    ];
    let mut d = b"{\\rtf1\\ansi\\deff0 ".to_vec();
    d.extend_from_slice(&natural(3000, false));
    for j in &jpeg {
        d.extend_from_slice(b"\r\n{\\pict\\jpegblip\\picw100\\pich100\r\n");
        d.extend(hex_lines(j, 128));
        d.extend_from_slice(b"}\r\n");
    }
    d.extend_from_slice(b"}\r\n");
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f).iter().filter(|&&m| m == "b2t-recons").count(), 1, "{f}");
    assert_eq!(modules(&f).iter().filter(|&&m| m == JPEG.name).count(), 2, "{f}");
}

/// The body of a message of quoted-printable HTML is its bytes decoded and recompressed as the
/// text they are; a message with a base64 attachment and a quoted-printable body is both, the
/// text left by the first looked at for the second.
#[test]
fn quopri_bodies_and_base64_together() {
    let jpeg = fixture("codecs/aqr-jpeg/tests/data/gradient.jpg");
    let words = natural(6000, false);
    let mut qp = Vec::new();
    for &b in &words {
        match b {
            b'\n' => qp.extend_from_slice(b"\r\n"),
            b'=' => qp.extend_from_slice(b"=3D"),
            0x20..=0x7e => qp.push(b),
            _ => qp.extend_from_slice(format!("={b:02X}").as_bytes()),
        }
    }
    // (lines cut at 76 with soft breaks, as an encoder does: a canonical one's soft breaks)
    let mut cut = Vec::new();
    let mut col = 0;
    let mut i = 0;
    while i < qp.len() {
        if qp[i..].starts_with(b"\r\n") {
            cut.extend_from_slice(b"\r\n");
            (col, i) = (0, i + 2);
            continue;
        }
        let w = if qp[i] == b'=' { 3 } else { 1 };
        let end = qp[i + w..].starts_with(b"\r\n") || i + w == qp.len();
        if col + w > if end { 76 } else { 75 } {
            cut.extend_from_slice(b"=\r\n");
            col = 0;
        }
        cut.extend_from_slice(&qp[i..i + w]);
        (col, i) = (col + w, i + w);
    }
    let mut d = b"From: a@example.org\r\nContent-Type: multipart/mixed; boundary=XX\r\n\r\n--XX\r\n".to_vec();
    d.extend_from_slice(
        b"Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n",
    );
    d.extend_from_slice(&cut);
    d.extend_from_slice(b"\r\n--XX\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n\r\n");
    d.extend(base64_lines(&jpeg, 76, b"\r\n"));
    d.extend_from_slice(b"\r\n--XX--\r\n");
    let f = roundtrip(&d, &all());
    let m = modules(&f);
    assert_eq!(m.iter().filter(|&&m| m == "b2t-recons").count(), 1, "{f}");
    assert_eq!(m.iter().filter(|&&m| m == "b2t-recons-quopri").count(), 1, "{f}");
    assert_eq!(m.iter().filter(|&&m| m == JPEG.name).count(), 1, "{f}");
    // (a message of quoted-printable alone)
    let mut d = b"From: a@example.org\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n".to_vec();
    d.extend_from_slice(&cut);
    let f = roundtrip(&d, &all());
    assert_eq!(modules(&f).iter().filter(|&&m| m == "b2t-recons-quopri").count(), 1, "{f}");
}
