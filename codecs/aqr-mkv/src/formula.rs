//! aqr-mkv as an entry formula (see aqr-formula): the file as slices of two streams,
//! `mkv/keys`, the keyframes of its video tracks, and `mkv/data`, the rest of its bytes, but
//! for the frames seen before, each a slice of the stream where it was first, and the frames
//! of the tracks of FLAC, AC-3 and MP3, outputs of their recompressors' formulas (the track's
//! frames one after the other, split). `FORMAT.md` tells of the streams.

use std::collections::HashMap;

use aqr_formula::{Formula, Kind, Node, Region};

/// The class of the stream of the rest of the file, stream 0.
pub const DATA: &str = "mkv/data";

/// The class of the stream of the video tracks' keyframes, stream 1.
pub const KEYS: &str = "mkv/keys";

aqr_common::zopt_namespace!("mkv", "Matroska and WebM files (aqr-mkv)");

aqr_common::zopt! {
    /// The least bytes of a frame taken from where it was before, or into [`KEYS`]: a smaller one
    /// costs more as a slice than as its bytes.
    static FRAME_MIN: Opt<usize> = Opt::size("mkv:frame-min", 256, "least bytes of a frame taken from where it was before");
    /// The least bytes of frames seen before for any file to be taken ([`taken_min`]).
    static TAKEN_MIN: Opt<usize> = Opt::size("mkv:taken-min", 64 << 10, "least bytes of repeated frames for a file to be taken");
    /// The divisor of a file's length in [`taken_min`].
    pub static TAKEN_RATIO: Opt<usize> = Opt::value("mkv:taken-ratio", 100, "a file needs repeated frames of its length over this");
}

/// The least bytes of frames seen before for a file of `len` bytes to be taken: a hundredth of
/// it, and [`TAKEN_MIN`]. Fewer gain too little for a pass of zstd over all of the file, which
/// would otherwise be stored as it is (aqr-compress takes Matroska files as compressed).
fn taken_min(len: usize) -> usize {
    let n = len / TAKEN_RATIO.get();
    n.max(TAKEN_MIN.get())
}

/// The codecs whose tracks' frames are taken out to their recompressors ([`routed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// `A_FLAC`: the frames after the CodecPrivate (`fLaC` and the metadata blocks) are a FLAC
    /// file, aqr-flac's.
    Flac,
    /// `A_AC3`: the frames are an AC-3 stream, aqr-ac3's.
    Ac3,
    /// `A_MPEG/L3`: the frames are an MP3 stream, aqr-mp3's.
    Mp3,
}

impl Codec {
    /// The codec of track `t` whose frames are the codec's bytes as they are, if one is taken.
    pub fn of(t: &crate::Track) -> Option<Codec> {
        if t.encoded {
            return None;
        }
        match &t.codec[..] {
            b"A_FLAC" => Some(Codec::Flac),
            b"A_AC3" => Some(Codec::Ac3),
            b"A_MPEG/L3" => Some(Codec::Mp3),
            _ => None,
        }
    }
}

/// The bytes of the start of an AC-3 track coded first, to tell whether all of it is worth
/// coding.
const AC3_PROBE: usize = 2 << 20;

/// A track's elementary stream as its recompressor rebuilds it: the node of `parts` bytes, each
/// a span of the file, in the order of the stream (the CodecPrivate first where it leads the
/// stream, then the frames' payloads).
struct Routed {
    track: u64,
    /// The bytes of the stream less those of the streams of the node.
    saved: usize,
    node: Node,
    parts: Vec<std::ops::Range<usize>>,
}

/// The tracks of `walk` (over file `input`) whose codec is taken ([`Codec::of`]) and whose
/// frames' bytes the recompressor takes, each its elementary stream's node pushed into `f`.
fn routed(input: &[u8], walk: &crate::Walk, f: &mut Formula, threads: usize) -> Vec<Routed> {
    let mut out = Vec::new();
    for t in &walk.tracks {
        let Some(codec) = Codec::of(t) else { continue };
        // (a track numbered twice is not taken)
        if walk.tracks.iter().filter(|u| u.number == t.number).count() > 1 {
            continue;
        }
        let mut parts = Vec::new();
        if codec == Codec::Flac {
            match &t.private {
                Some(r) if input[r.clone()].starts_with(b"fLaC") => parts.push(r.clone()),
                _ => continue,
            }
        }
        let mut whole = true;
        for fr in walk.frames.iter().filter(|fr| fr.track == t.number) {
            match fr.payload() {
                Some(r) if !r.is_empty() => parts.push(r),
                Some(_) => {}
                None => whole = false,
            }
        }
        if !whole || parts.len() < 2 {
            continue;
        }
        let stream: Vec<u8> = parts.iter().flat_map(|r| input[r.clone()].iter().copied()).collect();
        let len = stream.len() as u64;
        let bytes = |g: &Formula| g.streams.iter().map(|s| s.data.len()).sum::<usize>();
        // the node, and the bytes of the streams it takes
        let made = match codec {
            // (aqr-flac takes any FLAC stream: what it makes must come to less)
            Codec::Flac => aqr_flac::formula::encode(&stream, threads).map(|g| (bytes(&g), g)),
            Codec::Mp3 => aqr_mp3::formula::encode(&stream, threads).map(|g| (bytes(&g), g)),
            // (AC-3 is coded slowly: a stream that its start tells will not come to less is
            // not tried)
            Codec::Ac3
                if stream.len() > 2 * AC3_PROBE
                    && aqr_ac3::formula::encode_with(&stream[..AC3_PROBE], threads).is_none() =>
            {
                None
            }
            Codec::Ac3 => aqr_ac3::formula::encode_with(&stream, threads).map(|coded| {
                let mut g = Formula::default();
                let input = g.push(aqr_ac3::formula::CODED, coded);
                g.root = Node::apply(aqr_ac3::formula::MODULE, vec![], vec![input], len);
                (bytes(&g), g)
            }),
        };
        if let Some((n, g)) = made.filter(|&(n, _)| n < stream.len()) {
            out.push(Routed { track: t.number, node: f.embed(g), parts, saved: stream.len() - n });
        }
    }
    out
}

/// The formula of Matroska or WebM file `input`, or None where it is none ([`crate::starts`])
/// or neither are frames taken to their recompressors ([`routed`]) nor do the frames seen
/// before come to [`taken_min`] of it and the bytes the formula's description takes at most.
/// The same whatever `threads` is.
pub fn encode(input: &[u8], threads: usize) -> Option<Formula> {
    if !crate::starts(input) {
        return None;
    }
    let walk = crate::walk(input);
    let mut f = Formula::default();
    // (streams 0 and 1 first, filled at the end)
    f.push(DATA, Vec::new());
    f.push(KEYS, Vec::new());
    let routed = routed(input, &walk, &mut f, threads);
    // the spans of the file given by other nodes than the data, in order
    let mut taken: Vec<(std::ops::Range<usize>, Node)> = Vec::new();
    let mut routed_tracks = Vec::new();
    let saved: usize = routed.iter().map(|r| r.saved).sum();
    for r in routed {
        routed_tracks.push(r.track);
        let sizes = r.parts.iter().map(|p| p.len() as u64).collect();
        taken.extend(r.parts.into_iter().zip(f.split_node(r.node, sizes)));
    }
    let mut keys = Vec::new();
    // the frames of FRAME_MIN bytes or more, by their hash: where they are in the file, and
    // in stream 1 where they are there
    let mut seen: HashMap<u64, Vec<(usize, Option<usize>)>> = HashMap::new();
    let mut repeated = 0;
    let frame_min = FRAME_MIN.get();
    // the frames taken out of the data: their spans, and where they are in the file (left in
    // the data) or in stream 1
    let mut rest: Vec<(std::ops::Range<usize>, Result<usize, usize>)> = Vec::new();
    for r in walk.frames.iter().filter(|f| f.span.len() >= frame_min && !routed_tracks.contains(&f.track)) {
        let (span, frame) = (r.span.clone(), &input[r.span.clone()]);
        let key = r.flags & 0x80 != 0 && walk.video.contains(&r.track);
        let kept = seen.entry(xxhash_rust::xxh3::xxh3_64(frame)).or_default();
        let before = kept.iter().find(|&&(q, _)| input[q..].starts_with(frame)).copied();
        match before {
            None if !key => kept.push((span.start, None)),
            Some((q, at)) => {
                repeated += frame.len();
                rest.push((span, at.ok_or(q)));
            }
            None => {
                kept.push((span.start, Some(keys.len())));
                rest.push((span, Ok(keys.len())));
                keys.extend_from_slice(frame);
            }
        }
    }
    // (frames taken to their recompressors are worth it where they save a hundredth of the
    // file, as frames seen before must: else it is weighed for little, a pass of zstd over all
    // of it)
    let any_routed = saved > 0 && saved >= input.len() / TAKEN_RATIO.get();
    // (a frame left in the data is in it where the file is, less the spans taken before it)
    let mut cut: Vec<(usize, usize)> =
        taken.iter().map(|(r, _)| (r.start, r.len())).chain(rest.iter().map(|(r, _)| (r.start, r.len()))).collect();
    cut.sort_unstable();
    let mut before = 0;
    let cut: Vec<(usize, usize)> = cut
        .into_iter()
        .map(|(start, len)| {
            before += len;
            (start, before)
        })
        .collect();
    let in_data = |q: usize| q - cut.partition_point(|&(s, _)| s < q).checked_sub(1).map_or(0, |i| cut[i].1);
    taken.extend(rest.into_iter().map(|(span, at)| {
        let len = span.len() as u64;
        let node = match at {
            Ok(at) => Node::slice(1, at as u64, len),
            Err(q) => Node::slice(0, in_data(q) as u64, len),
        };
        (span, node)
    }));
    taken.sort_by_key(|(r, _)| r.start);
    let mut data = Vec::with_capacity(input.len());
    let mut nodes = Vec::new();
    let mut p = 0;
    for (r, node) in taken {
        nodes.push(Node::slice(0, data.len() as u64, (r.start - p) as u64));
        data.extend_from_slice(&input[p..r.start]);
        nodes.push(node);
        p = r.end;
    }
    nodes.push(Node::slice(0, data.len() as u64, (input.len() - p) as u64));
    data.extend_from_slice(&input[p..]);
    let root = Node::concat(nodes);
    if !any_routed && repeated < taken_min(input.len()) + aqr_archive::description_bound(&root) {
        return None;
    }
    f.streams[0].data = data.into();

    f.streams[1].data = keys.into();
    f.root = root;
    Some(f)
}

/// What the parts of file `input` that [`encode`] turned down are: all of it compressed, not to
/// be looked into (its frames' bytes would be taken for files of other formats here and there).
pub fn regions(input: &[u8]) -> Option<Vec<Region>> {
    crate::starts(input).then(|| vec![Region { span: 0..input.len(), kind: Kind::Compressed, contents: Kind::Unknown }])
}

/// Whether formula `f` is one of [`encode`]'s, or holds one (a scan's of a file, say).
pub fn is(f: &Formula) -> bool {
    f.streams.iter().any(|s| s.class == DATA)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::file;
    use aqr_archive::Evaluate;

    /// The frames seen before are held once, the video's keyframes apart; the file given back.
    #[test]
    fn repeated_frames() {
        let key = [7u8; 70 << 10];
        let (other, sound): (Vec<u8>, Vec<u8>) =
            ((0..1000u32).map(|i| ((i * 37) >> 3) as u8).collect(), (0..300u32).map(|i| (i * 11) as u8).collect());
        let none = |_: &aqr_formula::Apply, _: &[&[u8]]| -> aqr_formula::Result<Vec<u8>> { unreachable!("no module") };
        for open in [false, true] {
            let d = file(
                &[
                    &[(1, true, &key), (2, true, &sound), (1, false, &other)],
                    &[(1, false, &other), (1, true, &key), (2, true, &sound), (1, false, b"p2")],
                    &[(1, true, &key)],
                ],
                open,
            );
            let f = encode(&d, 1).unwrap();
            assert!(is(&f));
            assert_eq!(f.streams[1].data.len(), key.len());
            assert_eq!(f.streams[0].data.len(), d.len() - 3 * key.len() - other.len() - sound.len(), "{open}");
            assert!(f.eval(&none).unwrap() == d, "{open}");
        }
        // (frames seen once only, or too few bytes of them, are not taken)
        assert!(encode(&file(&[&[(1, true, &key), (1, false, &other)]], false), 1).is_none());
        assert!(encode(&file(&[&[(1, false, &other), (1, false, &other)]], false), 1).is_none());
    }
}
