//! FSB5 banks made here: their layout, and the formula of their head and samples giving them
//! back.

use aqr_archive::Evaluate;
use aqr_formula::{Apply, Formula};
use aqr_fsb::formula;
use aqr_fsb::fsb5::{Codec, Layout, extent, sample_sums, starts};

fn eval(f: &Formula) -> Vec<u8> {
    assert!(f.applies().is_empty());
    f.eval(&|_: &Apply, _: &[&[u8]]| unreachable!()).unwrap()
}

/// A bank of version 1 and `mode`, of samples of `sizes` bytes (multiples of 32), the first with
/// a chunk of 4 bytes, and `names` bytes of names.
fn bank(mode: u32, sizes: &[usize], names: usize) -> Vec<u8> {
    let mut headers = Vec::new();
    let mut offset = 0;
    for (i, &n) in sizes.iter().enumerate() {
        let more = (i == 0) as u64;
        let h = more | 8 << 1 | (offset as u64 / 32) << 7 | 1000 << 34;
        headers.extend_from_slice(&h.to_le_bytes());
        if i == 0 {
            // a chunk of type 2 (the frequency), 4 bytes, the last
            headers.extend_from_slice(&(2u32 << 25 | 4 << 1).to_le_bytes());
            headers.extend_from_slice(&44100u32.to_le_bytes());
        }
        offset += n;
    }
    let mut d = b"FSB5".to_vec();
    for v in [1, sizes.len() as u32, headers.len() as u32, names as u32, offset as u32, mode] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.resize(0x3C, 0xab);
    d.extend_from_slice(&headers);
    d.extend((0..names).map(|i| b'a' + (i % 26) as u8));
    for (i, &n) in sizes.iter().enumerate() {
        d.extend((0..n).map(|k| (k * 7 + i * 13) as u8));
    }
    d
}

#[test]
fn layout_of_banks() {
    let d = bank(15, &[64, 96, 32], 20);
    let l = Layout::of(&d).unwrap();
    let head = 0x3C + 8 * 3 + 8 + 20;
    assert_eq!((l.codec, l.head), (Codec::Vorbis, head));
    assert_eq!(l.samples, [head..head + 64, head + 64..head + 160, head + 160..head + 192]);
    assert_eq!(l.headers.iter().map(|h| (h.channels, h.chunks.len())).collect::<Vec<_>>(), [(1, 1), (1, 0), (1, 0)]);
    assert_eq!(l.headers[0].chunk(&d, 2), Some(&44100u32.to_le_bytes()[..]));
    assert_eq!(extent(&d), Some(d.len()));
    assert_eq!(Layout::of(&bank(7, &[32], 0)).unwrap().codec, Codec::ImaAdpcm);
    assert_eq!(Layout::of(&bank(17, &[32], 0)).unwrap().codec, Codec::Other(17));
    // bytes after a bank are not its
    let mut longer = d.clone();
    longer.extend_from_slice(b"trailing");
    assert_eq!(extent(&longer), Some(d.len()));
    // the sums of samples of at least 64 bytes
    assert_eq!(sample_sums(&d, 64).iter().map(|s| s.1).collect::<Vec<_>>(), [64, 96]);
}

/// A bank is known by its start alone (the head of a file, as aqr-compress looks at it for the
/// samples files share), though its data is not there.
#[test]
fn known_by_its_start() {
    let d = bank(15, &[64, 96, 32], 20);
    let head = 0x3C + 8 * 3 + 8 + 20;
    for n in [0x3C + 8, head, head + 10, d.len() - 1] {
        assert!(starts(&d[..n]), "{n}");
        assert!(Layout::of(&d[..n]).is_none());
    }
    // but not by its magic alone, nor with sample headers that do not parse
    assert!(!starts(&d[..0x3C]));
    let mut e = d.clone();
    e[0x3C + 16] = 0xff;
    e[0x3C + 17] = 0xff;
    assert!(!starts(&e[..head]));
}

#[test]
fn not_banks() {
    let d = bank(15, &[64, 96], 4);
    assert!(starts(&d));
    let corrupt = |at: usize, v: u8| {
        let mut e = d.clone();
        e[at] = v;
        e
    };
    // magic, version, no samples, sample headers' size; data past the end (a bank's start, but
    // no layout)
    assert!(!starts(&corrupt(0, b'G')));
    assert!(!starts(&corrupt(4, 2)));
    assert!(!starts(&corrupt(8, 0)));
    assert!(!starts(&corrupt(12, 30)));
    assert!(Layout::of(&d[..d.len() - 1]).is_none() && extent(&d[..d.len() - 1]).is_none());
    // offsets out of order (the second sample's before the first's end is fine; before 0 is not)
    let mut e = d.clone();
    let p = 0x3C + 8 + 8;
    let h = u64::from_le_bytes(e[p..p + 8].try_into().unwrap()) | ((1 << 27) - 1) << 7;
    e[p..p + 8].copy_from_slice(&h.to_le_bytes());
    assert!(!starts(&e));
    for n in 0..d.len() {
        let _ = Layout::of(&d[..n]);
    }
}

#[test]
fn formula_gives_banks_back() {
    for d in [bank(15, &[64, 96, 32], 20), bank(7, &[32], 0), bank(17, &[32, 0, 64], 3)] {
        let f = formula::encode(&d, 1).unwrap();
        assert_eq!(eval(&f), d);
        let mut longer = d.clone();
        longer.extend_from_slice(b"after");
        assert_eq!(eval(&formula::encode(&longer, 1).unwrap()), longer);
    }
    assert!(formula::encode(b"FSB5", 1).is_none());
}

/// Writes a packet of random values of `setup`, as the walk asks for them (floors mostly used).
struct Random<'a> {
    setup: &'a aqr_vorbis::setup::Setup,
    rng: aqr_common::rng::Rng,
    w: aqr_vorbis::bits::Writer,
}

impl aqr_vorbis::packet::Source for Random<'_> {
    fn bits(&mut self, f: aqr_vorbis::packet::Field, n: u32) -> Option<u32> {
        use aqr_vorbis::packet::Field;
        let v = match f {
            Field::Type => 0,
            Field::Mode => self.rng.below(self.setup.modes.len() as u64) as u32,
            Field::Nonzero { .. } => (self.rng.below(4) > 0) as u32,
            _ => self.rng.below(1 << n) as u32,
        };
        self.w.bits(v, n);
        Some(v)
    }

    fn entry(&mut self, _: aqr_vorbis::packet::Field, book: usize) -> Option<u32> {
        let b = &self.setup.codebooks[book];
        let used: Vec<u32> = (0..b.entries() as u32).filter(|&e| b.used(e)).collect();
        let e = used[self.rng.below(used.len() as u64) as usize];
        b.write(e, &mut self.w);
        Some(e)
    }
}

/// A Vorbis bank of one sample of `channels` (1, 2 or 6) and `packets` random packets, of the
/// database's setup of CRC-32 `crc`: framed packets, a length of 0, padding to 32 bytes.
fn vorbis_bank(crc: u32, channels: usize, packets: u64) -> Vec<u8> {
    vorbis_bank_with(crc, channels, packets, None)
}

/// [`vorbis_bank`] with a channels chunk (of the byte) before the sample's CRC-32 chunk.
fn vorbis_bank_with(crc: u32, channels: usize, packets: u64, chunk: Option<u8>) -> Vec<u8> {
    let db = aqr_vorbis::setups::database().unwrap();
    let setup = db.assemble_row(db.row(crc).unwrap()).unwrap();
    let ident = aqr_vorbis::setup::Ident { channels, blocksizes: [256, 2048], stripped: false };
    let s = aqr_vorbis::setup::Setup::parse(&setup, ident).unwrap();
    let mut data = Vec::new();
    for seed in 0..packets {
        let mut r = Random { setup: &s, rng: aqr_common::rng::Rng::new(seed), w: aqr_vorbis::bits::Writer::new() };
        aqr_vorbis::packet::walk(&s, &mut r).unwrap();
        let p = r.w.finish();
        data.extend_from_slice(&(p.len() as u16).to_le_bytes());
        data.extend_from_slice(&p);
    }
    data.extend_from_slice(&[0, 0]);
    data.resize(data.len().next_multiple_of(32), 0);
    let mut headers = Vec::new();
    let code = [1, 2, 6].iter().position(|&c| c == channels).unwrap() as u64;
    headers.extend_from_slice(&(1u64 | 9 << 1 | code << 5 | 1000 << 34).to_le_bytes());
    if let Some(c) = chunk {
        headers.extend_from_slice(&(1u32 << 25 | 4 << 1 | 1).to_le_bytes());
        headers.extend_from_slice(&[c, 0, 0, 0]);
    }
    headers.extend_from_slice(&(11u32 << 25 | 4 << 1).to_le_bytes());
    headers.extend_from_slice(&crc.to_le_bytes());
    let mut d = b"FSB5".to_vec();
    for v in [1, 1, headers.len() as u32, 0, data.len() as u32, 15] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.resize(0x3C, 0);
    d.extend_from_slice(&headers);
    d.extend_from_slice(&data);
    d
}

#[test]
fn vorbis_samples_through_the_module() {
    // mono, stereo (coupled), and six channels of a mono setup, as FMOD codes them
    for (crc, channels) in [(0x632b1fac, 1), (0x988e56d5, 2), (0x632b1fac, 6)] {
        let d = vorbis_bank(crc, channels, 40);
        let f = formula::encode(&d, 2).unwrap();
        assert_eq!(f.applies().len(), 1);
        let out = f
            .eval(&|a: &Apply, inputs: &[&[u8]]| {
                assert_eq!(a.module, aqr_vorbis::formula::MODULE);
                aqr_vorbis::formula::decode(&a.params, inputs, a.len).map_err(|e| aqr_formula::Error::new(e.0))
            })
            .unwrap();
        assert_eq!(out, d);
    }
    // a CRC-32 the database does not have: the sample is kept as it is
    let mut d = vorbis_bank(0x632b1fac, 1, 5);
    let at = 0x3C + 12;
    d[at..at + 4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    assert!(formula::encode(&d, 1).unwrap().applies().is_empty());
}

#[test]
fn ima_adpcm_samples_through_the_module() {
    // two samples of whole blocks and some bytes after them (stereo: 72 bytes a block; samples
    // of 32-byte units), and one of no whole block, kept as it is
    let mut d = bank(7, &[72 * 4 + 64, 72 * 3 + 8, 32], 4);
    let code = 1u64 << 5;
    for i in 0..3 {
        let p = 0x3C + 8 * i + if i > 0 { 8 } else { 0 };
        let h = u64::from_le_bytes(d[p..p + 8].try_into().unwrap()) | code;
        d[p..p + 8].copy_from_slice(&h.to_le_bytes());
    }
    let f = formula::encode(&d, 2).unwrap();
    assert_eq!(f.applies().len(), 2);
    let out = f
        .eval(&|a: &Apply, inputs: &[&[u8]]| {
            assert_eq!(a.module, aqr_ima::formula::MODULE);
            aqr_ima::formula::decode(&a.params, inputs, a.len).map_err(|e| aqr_formula::Error::new(e.0))
        })
        .unwrap();
    assert_eq!(out, d);
}

/// `d` through its formula and back, the modules applied as aqr-formula's callers do.
fn back(d: &[u8]) -> Option<Vec<u8>> {
    let f = formula::encode(d, 1)?;
    f.eval(&|a: &Apply, inputs: &[&[u8]]| {
        let r = if a.module == aqr_ima::formula::MODULE {
            aqr_ima::formula::decode(&a.params, inputs, a.len).map_err(|e| e.0.to_string())
        } else if a.module == aqr_mp3::formula::MODULE {
            let res: Vec<&[u8]> = a.resources.iter().map(|r| &r[..]).collect();
            aqr_mp3::formula::decode(&a.params, &res, inputs, a.len, 1).map_err(|e| e.0)
        } else if a.module == aqr_raw::formula::pcm::MODULE {
            let res: Vec<&[u8]> = a.resources.iter().map(|r| &r[..]).collect();
            aqr_raw::formula::pcm::decode(&a.params, &res, inputs, a.len, 1).map_err(|e| e.0)
        } else {
            aqr_vorbis::formula::decode(&a.params, inputs, a.len).map_err(|e| e.0.to_string())
        };
        r.map_err(aqr_formula::Error::new)
    })
    .ok()
}

/// A bank of version 0 (its header 4 bytes longer) from one of version 1.
fn version_0(d: &[u8]) -> Vec<u8> {
    let mut e = d.to_vec();
    e[4] = 0;
    e.splice(0x3C..0x3C, [0; 4]);
    e
}

#[test]
fn version_0_banks() {
    for d in [bank(15, &[64, 96, 32], 20), bank(7, &[32], 0), vorbis_bank(0x632b1fac, 1, 10)] {
        let e = version_0(&d);
        assert!(starts(&e));
        let (l1, l0) = (Layout::of(&d).unwrap(), Layout::of(&e).unwrap());
        assert_eq!((l0.codec, l0.head, l0.headers.len()), (l1.codec, l1.head + 4, l1.headers.len()));
        assert_eq!(extent(&e), Some(e.len()));
        assert_eq!(l0.samples.len(), l1.samples.len());
        // (the chunks of its first sample are where its header puts them)
        assert_eq!(l0.headers[0].chunks.len(), l1.headers[0].chunks.len());
        assert_eq!(l0.headers[0].chunks[0].1.start, l1.headers[0].chunks[0].1.start + 4);
        assert_eq!(back(&e).as_deref(), Some(&e[..]));
    }
    // cut inside the longer header, or taken as version 1: no bank
    let e = version_0(&bank(15, &[64], 0));
    for n in 0..0x40 + 8 {
        assert!(Layout::of(&e[..n]).is_none());
    }
    let mut e1 = e.clone();
    e1[4] = 1;
    assert!(Layout::of(&e1).is_none() || extent(&e1).is_some());
}

/// 16-bit PCM samples of 1, 2 and 6 channels (by the header's code), one of no bytes and one of
/// 9 channels (by a chunk; kept as it is): their whole frames through aqr-raw's `pcm-recons`,
/// the bytes after them as they are.
#[test]
fn pcm16_samples_through_the_module() {
    let mut d = bank(2, &[3200, 0, 320, 640, 96], 0);
    // a sine of 440 Hz at 44.1 kHz on every channel, but in the last sample
    let tone = |k: usize| ((k as f64 * 440.0 * std::f64::consts::TAU / 44100.0).sin() * 9000.0) as i16;
    let l = Layout::of(&d).unwrap();
    for r in &l.samples[..4] {
        for (k, at) in r.clone().step_by(2).enumerate() {
            d[at..at + 2].copy_from_slice(&tone(k).to_le_bytes());
        }
    }
    // stereo, 6 channels (320 bytes: 26 frames and 8 bytes), and 9 by a chunk in place of the
    // first sample's (frequency) chunk
    for (i, code) in [(2, 1u64), (3, 2), (4, 0)] {
        let p = 0x3C + 8 * i + 8;
        let h = u64::from_le_bytes(d[p..p + 8].try_into().unwrap()) | code << 5;
        d[p..p + 8].copy_from_slice(&h.to_le_bytes());
    }
    d[0x3C + 8..0x3C + 12].copy_from_slice(&(1u32 << 25 | 4 << 1).to_le_bytes());
    d[0x3C + 12] = 2;
    let l = Layout::of(&d).unwrap();
    assert_eq!(l.headers.iter().map(|h| h.channels).collect::<Vec<_>>(), [2, 1, 2, 6, 1]);
    let f = formula::encode(&d, 2).unwrap();
    assert_eq!(f.applies().len(), 4);
    assert!(f.applies().iter().all(|a| a.module == aqr_raw::formula::pcm::MODULE));
    assert_eq!(back(&d).as_deref(), Some(&d[..]));
    d[0x3C + 12] = 9;
    assert_eq!(formula::encode(&d, 1).unwrap().applies().len(), 3);
    assert_eq!(back(&d).as_deref(), Some(&d[..]));
}

/// MPEG samples (MP3 frames, of aqr-mp3's test data, then zeros to 32 bytes): through aqr-mp3's
/// `mp3-recons`, the zeros among what it keeps as it is.
#[test]
fn mpeg_samples_through_the_module() {
    let mp3 = |name: &str| std::fs::read(format!("../aqr-mp3/tests/data/{name}")).unwrap();
    let (a, b) = (mp3("cbr128.mp3"), mp3("mono.mp3"));
    let sizes = [a.len().next_multiple_of(32), b.len().next_multiple_of(32)];
    let mut d = bank(11, &sizes, 0);
    let l = Layout::of(&d).unwrap();
    for (r, m) in l.samples.iter().zip([&a, &b]) {
        d[r.clone()].fill(0);
        d[r.start..r.start + m.len()].copy_from_slice(m);
    }
    let f = formula::encode(&d, 1).unwrap();
    assert_eq!(f.applies().len(), 2);
    assert!(f.applies().iter().all(|a| a.module == aqr_mp3::formula::MODULE));
    assert_eq!(back(&d).as_deref(), Some(&d[..]));
}

/// `d` (a bank of version 1) with `n` bytes of `fill` after its samples' headers, counted in
/// their size, as Unity's banks pad them.
fn padded(d: &[u8], n: usize, fill: u8) -> Vec<u8> {
    let headers = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
    let mut e = d.to_vec();
    e.splice(0x3C + headers..0x3C + headers, std::iter::repeat_n(fill, n));
    e[12..16].copy_from_slice(&((headers + n) as u32).to_le_bytes());
    e
}

/// Samples' headers padded with fewer than 32 zeros: the bank is taken, its samples coded; with
/// 32 zeros or other bytes, it is not a bank.
#[test]
fn padded_samples_headers() {
    for d in [bank(15, &[64, 96, 32], 20), bank(7, &[72 * 2 + 32], 4), vorbis_bank(0x632b1fac, 1, 10)] {
        let l = Layout::of(&d).unwrap();
        for n in [1, 4, 28, 31] {
            let e = padded(&d, n, 0);
            assert!(starts(&e) && starts(&e[..0x3C + 8]), "{n}");
            let m = Layout::of(&e).unwrap();
            assert_eq!((m.codec, m.head, m.headers.len()), (l.codec, l.head + n, l.headers.len()));
            assert_eq!(extent(&e), Some(e.len()));
            let f = formula::encode(&e, 1).unwrap();
            assert_eq!(f.applies().len(), formula::encode(&d, 1).unwrap().applies().len());
            assert_eq!(back(&e).as_deref(), Some(&e[..]), "{n}");
        }
        for (n, fill) in [(32, 0), (1, 1), (8, 0xab)] {
            let e = padded(&d, n, fill);
            assert!(!starts(&e) && Layout::of(&e).is_none(), "{n} {fill}");
        }
    }
}

/// A channels chunk of 0, of more than 8 and of 255: the sample is coded or kept as it is, and
/// comes back.
#[test]
fn channels_chunk_out_of_range() {
    for c in [0u8, 1, 2, 7, 8, 9, 100, 255] {
        let d = vorbis_bank_with(0x632b1fac, 1, 6, Some(c));
        let l = Layout::of(&d).unwrap();
        assert_eq!(l.headers[0].channels, c as usize);
        assert_eq!(back(&d).as_deref(), Some(&d[..]), "vorbis {c}");
        // a stereo setup under any count
        let d = vorbis_bank_with(0x988e56d5, 2, 6, Some(c));
        assert_eq!(back(&d).as_deref(), Some(&d[..]), "stereo {c}");
        // Xbox ADPCM of whole blocks (36 bytes a channel) for the count, and of none
        let blocks = 3 * 36 * (c as usize).max(1);
        let mut d = bank(7, &[blocks.next_multiple_of(32) + 32], 0);
        // (the first sample's chunk is the channels chunk now)
        d[0x3C + 8..0x3C + 12].copy_from_slice(&(1u32 << 25 | 4 << 1).to_le_bytes());
        d[0x3C + 12] = c;
        assert_eq!(Layout::of(&d).unwrap().headers[0].channels, c as usize);
        assert_eq!(back(&d).as_deref(), Some(&d[..]), "ima {c}");
    }
    // a chunk of no bytes leaves the channels of the header
    let mut d = bank(7, &[64], 0);
    d[0x3C + 8..0x3C + 12].copy_from_slice(&(1u32 << 25).to_le_bytes());
    d.drain(0x3C + 12..0x3C + 16);
    d[12..16].copy_from_slice(&12u32.to_le_bytes());
    assert_eq!(Layout::of(&d).unwrap().headers[0].channels, 1);
}

/// Damaged banks of each kind: no panic, no hang, no allocation the data cannot hold, and what
/// has a formula gives the bank back.
#[test]
fn damaged_banks() {
    #[global_allocator]
    static ALLOC: aqr_testkit::Refusing = aqr_testkit::Refusing(1 << 28);
    let banks = [
        bank(15, &[64, 96, 32], 20),
        version_0(&bank(7, &[72 * 2 + 32], 4)),
        vorbis_bank_with(0x988e56d5, 2, 8, Some(2)),
    ];
    for d in banks {
        aqr_testkit::damaged(&d, 40, 0x80, std::time::Duration::from_secs(60), |v| {
            let _ = (starts(v), extent(v), sample_sums(v, 0));
            assert!(back(v).is_none_or(|o| o == v));
        });
    }
}
