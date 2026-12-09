//! Tracks whose frames go to their recompressors (FLAC, MP3, AC-3): files made here of the
//! recompressors' own test files cut into blocks, laced or not, between the blocks of a video
//! track with keyframes seen before.

use aqr_archive::Evaluate;
use aqr_formula::{Apply, Formula};
use aqr_mkv::formula::{self, Codec};

#[global_allocator]
static ALLOC: aqr_testkit::Refusing = aqr_testkit::Refusing(1 << 29);

fn element(id: &[u8], data: &[u8], w: usize) -> Vec<u8> {
    let v = data.len() as u64 | 1 << (7 * w);
    [id, &v.to_be_bytes()[8 - w..], data].concat()
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

/// The bytes of FLAC file `d`'s metadata: `fLaC` and its blocks, up to the last.
fn flac_metadata(d: &[u8]) -> usize {
    let mut p = 4;
    loop {
        let last = d[p] & 0x80 != 0;
        p += 4 + (u32::from_be_bytes([0, d[p + 1], d[p + 2], d[p + 3]]) as usize);
        if last {
            return p;
        }
    }
}

/// The AC-3 stream of aqr-div3's AVI file, its audio chunks one after the other.
fn ac3() -> Vec<u8> {
    let avi = read("../../codecs/aqr-div3/tests/data/divx3-ac3.avi");
    let v = aqr_div3::formula::video(&avi).unwrap();
    v.audio.iter().flat_map(|r| avi[r.clone()].iter().copied()).collect()
}

fn noise(seed: u32, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2654435761) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 11) as u8
        })
        .collect()
}

/// How a block of the audio track is laced.
#[derive(Clone, Copy)]
enum Lacing {
    None,
    Xiph,
    Fixed,
    Ebml,
}

/// A SimpleBlock of `track` holding `frames`, laced by `lacing` (one frame where None).
fn block(track: u8, key: bool, lacing: Lacing, frames: &[&[u8]]) -> Vec<u8> {
    let mut head = vec![];
    let bits = match lacing {
        Lacing::None => 0,
        Lacing::Xiph => {
            head.push(frames.len() as u8 - 1);
            for f in &frames[..frames.len() - 1] {
                head.extend(std::iter::repeat_n(255, f.len() / 255));
                head.push((f.len() % 255) as u8);
            }
            2
        }
        Lacing::Fixed => {
            head.push(frames.len() as u8 - 1);
            4
        }
        Lacing::Ebml => {
            head.push(frames.len() as u8 - 1);
            head.extend((frames[0].len() as u16 | 0x4000).to_be_bytes());
            for w in frames[..frames.len() - 1].windows(2) {
                let diff = w[1].len() as i64 - w[0].len() as i64 + 0x1fff;
                head.extend((diff as u16 | 0x4000).to_be_bytes());
            }
            6
        }
    };
    let flags = if key { 0x80 } else { 0 } | bits;
    let data: Vec<u8> = frames.concat();
    element(&[0xa3], &[&[0x80 | track, 0, 0, flags][..], &head, &data].concat(), 4)
}

/// A file of a video track 1 (V_VP9) and an audio track 2 of `codec` and `private`
/// (`encoded`: with ContentEncodings), the stream `audio` cut into blocks of `cut` bytes, laced
/// in turn; between them blocks of the video, its keyframe repeated.
fn file(codec: &[u8], private: Option<&[u8]>, encoded: bool, audio: &[u8], cut: usize) -> Vec<u8> {
    let head = element(&[0x1a, 0x45, 0xdf, 0xa3], &element(&[0x42, 0x82], b"matroska", 1), 1);
    let video = element(
        &[0xae],
        &[element(&[0xd7], &[1], 1), element(&[0x83], &[1], 1), element(&[0x86], b"V_VP9", 1)].concat(),
        1,
    );
    let mut entry = [element(&[0xd7], &[2], 1), element(&[0x83], &[2], 1), element(&[0x86], codec, 1)].concat();
    if let Some(p) = private {
        entry.extend(element(&[0x63, 0xa2], p, 4));
    }
    if encoded {
        entry.extend(element(&[0x6d, 0x80], &element(&[0x62, 0x40], &[], 1), 1));
    }
    let mut seg = element(&[0x16, 0x54, 0xae, 0x6b], &[video, element(&[0xae], &entry, 4)].concat(), 4);
    let key = noise(1, 70 << 10);
    let mut body = element(&[0xe7], &[0], 1);
    let lacings = [Lacing::None, Lacing::Xiph, Lacing::Fixed, Lacing::Ebml];
    for (i, c) in audio.chunks(cut).enumerate() {
        if i % 4 == 0 {
            body.extend(block(1, true, Lacing::None, &[&key]));
            body.extend(block(1, false, Lacing::None, &[&noise(i as u32 + 2, 300)]));
        }
        let lacing = if c.len() < 30 { Lacing::None } else { lacings[i % 4] };
        let frames: Vec<&[u8]> = match lacing {
            Lacing::None => vec![c],
            Lacing::Fixed if c.len() % 3 == 0 => c.chunks(c.len() / 3).collect(),
            Lacing::Fixed => vec![c],
            _ => {
                let a = c.len() / 3;
                vec![&c[..a], &c[a..c.len() - 10], &c[c.len() - 10..]]
            }
        };
        body.extend(block(2, false, lacing, &frames));
    }
    seg.extend(element(&[0x1f, 0x43, 0xb6, 0x75], &body, 4));
    [head, element(&[0x18, 0x53, 0x80, 0x67], &seg, 8)].concat()
}

fn modules(a: &Apply, i: &[&[u8]]) -> aqr_formula::Result<Vec<u8>> {
    let err = |e: &dyn std::fmt::Display| aqr_formula::Error(e.to_string());
    let r: Vec<&[u8]> = a.resources.iter().map(|r| &r[..]).collect();
    match a.module.name {
        "ac3-recons" => aqr_ac3::formula::decode(&a.params, i, a.len, 2).map_err(|e| err(&e)),
        "mp3-recons" => aqr_mp3::formula::decode(&a.params, &r, i, a.len, 2).map_err(|e| err(&e)),
        "flac-recons" => aqr_flac::formula::decode(&a.params, &r, i, a.len, 2).map_err(|e| err(&e.0)),
        m => panic!("{m}"),
    }
}

/// The module that rebuilds the audio of `f`, if any.
fn routed_by(f: &Formula) -> Option<&'static str> {
    f.applies().first().map(|a| a.module.name)
}

/// The formula of `d`, given back; the bytes of its streams.
fn encoded(d: &[u8]) -> Option<(Formula, usize)> {
    let f = formula::encode(d, 2)?;
    assert!(f.eval(&modules).unwrap() == d, "given back");
    let g = formula::encode(d, 1).unwrap();
    assert!(g.streams.iter().map(|s| &s.data).eq(f.streams.iter().map(|s| &s.data)), "threads change the streams");
    let n = f.streams.iter().map(|s| s.data.len()).sum();
    Some((f, n))
}

#[test]
fn flac_track() {
    let flac = read("../../codecs/aqr-flac/tests/data/s16_f0.flac");
    let meta = flac_metadata(&flac);
    for cut in [1000, 4099] {
        let d = file(b"A_FLAC", Some(&flac[..meta]), false, &flac[meta..], cut);
        let (f, _) = encoded(&d).expect("taken");
        assert_eq!(routed_by(&f), Some("flac-recons"));
        // (the video's keyframe once in its stream, the audio smaller)
        assert_eq!(f.streams[1].data.len(), 70 << 10);
        let audio: usize = f.streams.iter().filter(|s| s.class.starts_with("flac/")).map(|s| s.data.len()).sum();
        assert!(audio < flac.len() * 95 / 100, "{audio} of {}", flac.len());
    }
    // without the metadata ahead of the frames, or with ContentEncodings, the track is kept
    let d = file(b"A_FLAC", None, false, &flac[meta..], 1000);
    assert_eq!(encoded(&d).map(|(f, _)| routed_by(&f)), Some(None));
    let d = file(b"A_FLAC", Some(&flac[..meta]), true, &flac[meta..], 1000);
    assert_eq!(encoded(&d).map(|(f, _)| routed_by(&f)), Some(None));
}

#[test]
fn mp3_track() {
    let mp3 = read("../../codecs/aqr-mp3/tests/data/cbr128.mp3");
    let d = file(b"A_MPEG/L3", None, false, &mp3, 1200);
    let (f, _) = encoded(&d).expect("taken");
    assert_eq!(routed_by(&f), Some("mp3-recons"));
    // (another codec ID: kept)
    let d = file(b"A_MPEG/L2", None, false, &mp3, 1200);
    assert_eq!(encoded(&d).map(|(f, _)| routed_by(&f)), Some(None));
}

/// A file taken for its track's frames alone, no frame seen before: where they save a hundredth
/// of it ([`formula::TAKEN_RATIO`]).
#[test]
fn routed_alone() {
    let mp3 = read("../../codecs/aqr-mp3/tests/data/cbr128.mp3");
    // (one keyframe of the video, the audio in two blocks)
    let d = file(b"A_MPEG/L3", None, false, &mp3, mp3.len() / 2 + 1);
    let (f, n) = encoded(&d).expect("taken");
    assert_eq!(routed_by(&f), Some("mp3-recons"));
    assert_eq!(f.streams[1].data.len(), 70 << 10);
    assert!(n < d.len(), "{n} of {}", d.len());
    // (saving less, the file is not taken)
    let _g = formula::TAKEN_RATIO.set_here(2);
    assert!(formula::encode(&d, 1).is_none());
}

#[test]
fn ac3_track() {
    let ac3 = ac3();
    let d = file(b"A_AC3", None, false, &ac3, 400);
    let (f, _) = encoded(&d).expect("taken");
    assert_eq!(routed_by(&f), Some("ac3-recons"));
}

/// Damaged files: what the formula gives back is the file, the track taken or not.
#[test]
fn damaged() {
    let mp3 = read("../../codecs/aqr-mp3/tests/data/cbr128.mp3");
    let d = file(b"A_MPEG/L3", None, false, &mp3[..12000], 1200);
    for i in (0..d.len()).step_by(97) {
        for v in [0u8, 0xff, d[i] ^ 0x40] {
            let mut e = d.clone();
            e[i] = v;
            let _ = encoded(&e);
        }
    }
    for n in (0..d.len()).step_by(1013) {
        let _ = encoded(&d[..n]);
    }
}

#[test]
fn codecs_taken() {
    let t = |codec: &[u8], encoded| aqr_mkv::Track { codec: codec.to_vec(), encoded, ..Default::default() };
    assert_eq!(Codec::of(&t(b"A_FLAC", false)), Some(Codec::Flac));
    assert_eq!(Codec::of(&t(b"A_AC3", false)), Some(Codec::Ac3));
    assert_eq!(Codec::of(&t(b"A_MPEG/L3", false)), Some(Codec::Mp3));
    assert_eq!(Codec::of(&t(b"A_AC3", true)), None);
    assert_eq!(Codec::of(&t(b"A_EAC3", false)), None);
    assert_eq!(Codec::of(&t(b"A_VORBIS", false)), None);
}
