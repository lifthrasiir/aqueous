//! aqr-obj as a module of entry formulas (see aqr-formula): the streams of the coded
//! blocks, one input slot per kind of stream across blocks, with an index of the blocks.
//! `FORMAT.md` specifies it. The archive compresses the slots, and checksums the output.

use crate::ans;
use crate::block::{self, NSTREAMS};
pub use crate::codec::PORTION;
use crate::codec::{self, AC_STREAMS, MAX_BLOCK, Options, Streams};
use crate::varint::put_uv;
use aqr_formula::{Formula, Module, Node};

pub use crate::module::decode;

pub const MODULE: Module = Module::new("obj-recons", 1).with_plan(memory);

/// The memory of the module: its initial memory, and its plan ([`crate::module::plan`]), of
/// the index.
fn memory(u: &aqr_formula::Usage<'_>) -> Option<u64> {
    let &[len] = u.outputs else { return None };
    Some(u.initial() + crate::module::plan(u.inputs, u.content(0)?, len)?)
}

aqr_common::zopt_namespace!("obj", "the OBJ recompressor (aqr-obj)");

aqr_common::zopt! {
    /// Level of the zstd trial that decides rANS against storing (0: against the raw size): the
    /// archive codes a stored stream with zstd, which sees the runs that rANS order 0 loses.
    static ANS_ZSTD: Opt<usize> = Opt::value("obj:ans-zstd", 1, "zstd level of the trial deciding rANS against storing (0: raw size)");
    /// Streams of this many bytes or fewer are not coded by rANS.
    static ANS_MIN: Opt<usize> = Opt::value("obj:ans-min", 64, "streams of this many bytes or fewer are not coded by rANS");
}

/// Statement keywords of OBJ files (the specification's, those of its free-form geometry
/// included), the comment aside.
const STATEMENTS: [&[u8]; 37] = [
    b"v",
    b"vt",
    b"vn",
    b"vp",
    b"f",
    b"l",
    b"p",
    b"g",
    b"o",
    b"s",
    b"mg",
    b"usemtl",
    b"mtllib",
    b"usemap",
    b"maps",
    b"lod",
    b"bevel",
    b"c_interp",
    b"d_interp",
    b"shadow_obj",
    b"trace_obj",
    b"cstype",
    b"deg",
    b"bmat",
    b"step",
    b"curv",
    b"curv2",
    b"surf",
    b"parm",
    b"trim",
    b"hole",
    b"scrv",
    b"sp",
    b"end",
    b"con",
    b"call",
    b"csh",
];

/// Whether `d` starts like a Wavefront OBJ file: in its first 64 KiB (its whole lines), text
/// only, of statements, comments and blank lines, but one line in 32 at most, with three vertices
/// (`v` and at least three numbers) or more. An object file of the same extension (COFF, OMF)
/// is binary, and does not.
pub fn starts(d: &[u8]) -> bool {
    let head = &d[..d.len().min(64 << 10)];
    let head = match head.len() < d.len() {
        true => &head[..head.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1)],
        false => head,
    };
    // (given up as soon as the lines of other words are too many for those of statements, which
    // are at most the lines left: of 48,933 files of a Linux tree, the whole heads looked at took
    // 1.3 of 9.9 thread-seconds of reading them)
    let lines = memchr::memchr_iter(b'\n', head).count() + 1;
    let (mut known, mut other, mut verts) = (0usize, 0usize, 0usize);
    for line in head.split(|&b| b == b'\n') {
        let mut words = line.split(|&b| matches!(b, b' ' | b'\t' | b'\r')).filter(|w| !w.is_empty());
        let Some(kw) = words.next() else { continue };
        if kw.starts_with(b"#") {
            continue;
        }
        if !STATEMENTS.contains(&kw) {
            other += 1;
            if other * 33 > lines {
                return false;
            }
            continue;
        }
        known += 1;
        let number = |w: &[u8]| std::str::from_utf8(w).is_ok_and(|w| w.parse::<f64>().is_ok());
        if kw == b"v" && words.take(3).filter(|w| number(w)).count() == 3 {
            verts += 1;
        }
    }
    verts >= 3
        && other * 32 <= known
        && !head.iter().any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r') || b == 0x7f)
}

/// A block as coded: stored whole, or its streams.
enum Blk<'a> {
    Whole(&'a [u8]),
    Coded(usize, Box<Streams>),
}

/// The formula rebuilding `input`, or None where it is empty or no block could be coded.
pub fn encode(input: &[u8], threads: usize) -> Option<Formula> {
    encode_with(input, &Options { threads, ..Options::default() })
}

/// `encode` with `opt`. A file of more than `opt.portion` bytes is cut into portions
/// ([`portions`]), each coded apart, from no state, on the threads: an application of the
/// module each, of slices of the same streams (their parts one after another, so that the
/// archive compresses each kind of stream as one), and a Concat of them.
pub fn encode_with(input: &[u8], opt: &Options) -> Option<Formula> {
    if input.is_empty() {
        return None;
    }
    encode_portions(input, opt)
}

/// Where the portions of `input` end, each of `portion` bytes at most, about: at a line start,
/// the last one in its last quarter where the statement changes (its keyword: a run of `v` lines
/// to `vt`, vertices to faces, a group's `g` or `usemtl`), where the state the portion ends
/// with would serve the next little, else the last line start before `portion` bytes. A line
/// longer than a portion is one by itself.
pub fn portions(input: &[u8], portion: usize) -> Vec<usize> {
    let portion = portion.max(1);
    let keyword = |p: usize| {
        let l = &input[p..];
        &l[..l.iter().position(|&c| matches!(c, b' ' | b'\t' | b'\r' | b'\n')).unwrap_or(l.len())]
    };
    let mut ends = Vec::new();
    let mut from = 0;
    while from < input.len() {
        let target = from.saturating_add(portion);
        if target >= input.len() {
            ends.push(input.len());
            break;
        }
        // the line starts before `target`, from the last one back to the quarter's start
        let end = match memchr::memrchr(b'\n', &input[from..target]) {
            None => memchr::memchr(b'\n', &input[target..]).map_or(input.len(), |i| target + i + 1),
            Some(i) => {
                let (last, low) = (from + i + 1, from + portion - portion / 4);
                let mut e = last;
                loop {
                    if e <= low {
                        break last;
                    }
                    let Some(j) = memchr::memrchr(b'\n', &input[from..e - 1]) else { break last };
                    let q = from + j + 1;
                    if keyword(e) != keyword(q) {
                        break e;
                    }
                    e = q;
                }
            }
        };
        ends.push(end);
        from = end;
    }
    ends
}

/// A portion coded: its length, and the index, the blocks stored whole and the streams.
struct Portion {
    len: u64,
    parts: Vec<Vec<u8>>,
}

fn encode_portions(input: &[u8], opt: &Options) -> Option<Formula> {
    let ends = portions(input, opt.portion);
    let starts: Vec<usize> = std::iter::once(0).chain(ends.iter().copied()).collect();
    let one = |k: usize, threads: usize| encode_blocks(&input[starts[k]..ends[k]], &Options { threads, ..*opt });
    let segs: Vec<Option<Portion>> = match ends.len() {
        1 => vec![one(0, opt.threads)],
        n => aqr_common::pool::par_map(n, opt.threads, |k| one(k, 1)),
    };
    if segs.iter().all(Option::is_none) {
        return None;
    }
    // (a portion of no block coded: its blocks stored whole, of an index alone)
    let segs: Vec<Portion> = (segs.into_iter().zip(starts.windows(2)))
        .map(|(s, r)| s.unwrap_or_else(|| stored(&input[r[0]..r[1]], opt)))
        .collect();
    let mut f = Formula::default();
    let names = ["index", "whole"].into_iter().chain(block::STREAM_NAMES.iter().copied());
    let lens: Vec<Vec<u64>> = segs.iter().map(|s| s.parts.iter().map(|p| p.len() as u64).collect()).collect();
    let mut data: Vec<Vec<u8>> = vec![Vec::new(); 2 + NSTREAMS];
    for s in segs.iter() {
        for (d, p) in data.iter_mut().zip(&s.parts) {
            d.extend_from_slice(p);
        }
    }
    let whole: Vec<Node> = names.zip(data).map(|(name, d)| f.push(format!("obj/{name}"), d)).collect();
    if let [s] = &segs[..] {
        f.root = Node::apply(MODULE, Vec::new(), whole, s.len);
        return Some(f);
    }
    let base = f.streams.len() - (2 + NSTREAMS);
    let mut at = vec![0u64; 2 + NSTREAMS];
    let nodes: Vec<Node> = (segs.iter().zip(&lens))
        .map(|(s, lens)| {
            let inputs: Vec<Node> = (0..2 + NSTREAMS).map(|j| Node::slice(base + j, at[j], lens[j])).collect();
            at.iter_mut().zip(lens).for_each(|(a, n)| *a += n);
            Node::apply(MODULE, Vec::new(), inputs, s.len)
        })
        .collect();
    f.root = Node::concat(nodes);
    Some(f)
}

/// A portion of its blocks stored whole (of `opt.block` bytes).
fn stored(d: &[u8], opt: &Options) -> Portion {
    let bsize = opt.block.clamp(1 << 10, MAX_BLOCK);
    let mut index = Vec::new();
    let mut p = 0;
    while p < d.len() {
        let e = codec::block_end(d, p, bsize);
        put_uv(&mut index, ((e - p) as u64) << 1);
        p = e;
    }
    let mut parts = vec![index, d.to_vec()];
    parts.resize(2 + NSTREAMS, Vec::new());
    Portion { len: d.len() as u64, parts }
}

/// The portion `input` coded: None where no block of it could be.
fn encode_blocks(input: &[u8], opt: &Options) -> Option<Portion> {
    let bsize = opt.block.clamp(1 << 10, MAX_BLOCK);
    let mut enc = block::Encoder::default();
    let mut dec = block::Decoder::default();
    let mut streams = codec::new_streams();
    let mut blocks = Vec::new();
    let mut p = 0;
    while p < input.len() {
        let e = codec::block_end(input, p, bsize);
        let b = &input[p..e];
        let (em, dm) = (enc.mark(), dec.mark());
        enc.encode(b, &mut streams);
        let mut ok = opt.force_whole >> (blocks.len() % 64) & 1 == 0;
        if ok && opt.verify {
            let mut check = block::Check::new(b, enc.told());
            ok = dec.decode(&streams, &mut check) && check.same();
        }
        if ok {
            blocks.push(Blk::Coded(b.len(), Box::new(std::mem::replace(&mut streams, codec::new_streams()))));
        } else {
            enc.reset(&em);
            dec.reset(&dm);
            blocks.push(Blk::Whole(b));
        }
        p = e;
    }
    if blocks.iter().all(|b| matches!(b, Blk::Whole(_))) {
        return None;
    }

    // Per stream of a coded block, its rANS coding where that is smaller than storing it.
    let ans_min = ANS_MIN.get();
    let zlevel = ANS_ZSTD.get();
    let ans_of = |b: &Blk| -> Vec<Option<Vec<u8>>> {
        let Blk::Coded(_, streams) = b else { return Vec::new() };
        let mut ac = Vec::new();
        streams
            .iter()
            .enumerate()
            .map(|(i, s)| {
                ac.clear();
                (AC_STREAMS[i]
                    && s.len() > ans_min
                    && ans::encode(s, &mut ac).is_some()
                    && ac.len() < if zlevel > 0 { packed(s, zlevel as i32).min(s.len()) } else { s.len() })
                .then(|| std::mem::take(&mut ac))
            })
            .collect()
    };
    let mut coded: Vec<Vec<Option<Vec<u8>>>> = vec![Vec::new(); blocks.len()];
    if opt.threads > 1 && blocks.len() > 1 {
        coded = aqr_common::pool::par_map(blocks.len(), opt.threads, |i| ans_of(&blocks[i]));
    } else {
        for (c, b) in coded.iter_mut().zip(&blocks) {
            *c = ans_of(b);
        }
    }

    let mut index = Vec::new();
    let mut whole = Vec::new();
    let mut slots: Vec<Vec<u8>> = vec![Vec::new(); NSTREAMS];
    for (b, a) in blocks.iter().zip(&coded) {
        match b {
            Blk::Whole(d) => {
                put_uv(&mut index, (d.len() as u64) << 1);
                whole.extend_from_slice(d);
            }
            Blk::Coded(n, streams) => {
                put_uv(&mut index, (*n as u64) << 1 | 1);
                for (i, s) in streams.iter().enumerate() {
                    let raw = (s.len() as u64) << 1;
                    match &a[i] {
                        _ if s.is_empty() => put_uv(&mut index, 0),
                        Some(d) => {
                            put_uv(&mut index, raw | 1);
                            put_uv(&mut index, d.len() as u64);
                            slots[i].extend_from_slice(d);
                        }
                        None => {
                            put_uv(&mut index, raw);
                            slots[i].extend_from_slice(s);
                        }
                    }
                }
            }
        }
    }
    let mut parts = vec![index, whole];
    parts.extend(slots);
    Some(Portion { len: input.len() as u64, parts })
}

/// The size of `s` as zstd at `level` codes it.
fn packed(s: &[u8], level: i32) -> usize {
    zstd::bulk::compress(s, level).map_or(s.len(), |c| c.len())
}
