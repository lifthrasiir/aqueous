//! Unity's AssetBundles of the format `UnityFS` (versions 6 to 8; Unity 5.3 on).
//!
//! The header, big endian: `UnityFS` and a NUL, the format's version (u32), the engine's version
//! and revision (strings of a NUL), the bundle's size (u64), the sizes of the blocks' table
//! compressed and not (u32 each) and the flags (u32: the table's compression in the low 6 bits,
//! 0x40 the table and the directory together, 0x80 the table at the end of the bundle, 0x200
//! the blocks after the table padded to 16 bytes). From version 7 the header is padded to 16
//! bytes. The table: a hash (16 bytes), the blocks (a count, u32; each its size not compressed
//! and compressed, u32, and flags, u16: the compression in the low 6 bits), then the nodes (a
//! count, u32; each its offset and size in the blocks' data decompressed, u64, flags, u32, and
//! path, a string). The blocks follow one another.
//!
//! The table is compressed by LZ4 (as Unity writes it) or not; a table of LZMA is not read. A
//! node is taken where all of it lies in blocks stored as they are (compression 0). Blocks of LZ4
//! (2 and 3) that liblz4's HC compressor gives (Unity's, level 12 of pieces of 128 KiB) are
//! rebuilt ([`encode_with`]): each run of them one after another an application of aqr-lz4's
//! `lz4hc-recons` on their data, whose nodes are contents as those of stored blocks are. Other
//! compressed blocks (LZ4 not reproduced, LZMA) are the rest.

use super::{cstr, file, u32be, u64be};
use aqr_disk::File;
use std::borrow::Cow;

const MAGIC: &[u8; 8] = b"UnityFS\0";
const AT_END: u32 = 0x80;
const PAD_BLOCKS: u32 = 0x200;

pub fn starts(d: &[u8]) -> bool {
    d.starts_with(MAGIC) && u32be(d, 8).is_some_and(|v| (6..=8).contains(&v))
}

/// The table of blocks of bundle `d` decompressed, and where its blocks start.
fn table(d: &[u8]) -> Option<(Cow<'_, [u8]>, usize)> {
    let version = u32be(d, 8)?;
    let (_, at) = cstr(d, 12)?;
    let (_, mut at) = cstr(d, at)?;
    let size = u64be(d, at)?;
    let (packed, unpacked, flags) = (u32be(d, at + 8)? as usize, u32be(d, at + 12)? as usize, u32be(d, at + 16)?);
    at += 20;
    if size > d.len() as u64 {
        return None;
    }
    if version >= 7 {
        at = at.next_multiple_of(16);
    }
    let (raw, mut blocks) = match flags & AT_END {
        0 => (d.get(at..at.checked_add(packed)?)?, at + packed),
        _ => (d.get((size as usize).checked_sub(packed)?..size as usize)?, at),
    };
    if flags & PAD_BLOCKS != 0 {
        blocks = blocks.next_multiple_of(16);
    }
    let table = match flags & 0x3f {
        0 if packed == unpacked => Cow::Borrowed(raw),
        2 | 3 => {
            // (a block of LZ4 gives 255 bytes for one at most: the size told does not size the buffer)
            let mut out = Vec::with_capacity(unpacked.min(packed.saturating_mul(255).saturating_add(64)));
            aqr_lz4::block::decode(raw, &mut out, 0, unpacked).ok()?;
            Cow::Owned((out.len() == unpacked).then_some(out)?)
        }
        _ => return None,
    };
    Some((table, blocks))
}

/// A block of the data: where it starts decompressed (`data`) and in the bundle (`at`), its
/// size decompressed and in the bundle, whether it is stored as it is, and whether it is of LZ4.
struct Block {
    data: u64,
    at: u64,
    size: u64,
    packed: u64,
    stored: bool,
    lz4: bool,
}

/// A node: where it starts in the data decompressed, its size and its path.
struct Entry {
    offset: u64,
    size: u64,
    path: Vec<u8>,
}

/// The blocks and the nodes (those of any bytes, within the data) of bundle `d`; None where it
/// is no bundle, or its table is not read.
fn parse(d: &[u8]) -> Option<(Vec<Block>, Vec<Entry>)> {
    if !starts(d) {
        return None;
    }
    let (t, start) = table(d)?;
    let n = u32be(&t, 16)? as usize;
    if n > t.len() / 10 {
        return None;
    }
    let (mut at, mut data, mut pos) = (20, 0u64, start as u64);
    let mut blocks = Vec::with_capacity(n);
    for _ in 0..n {
        let (size, packed) = (u32be(&t, at)? as u64, u32be(&t, at + 4)? as u64);
        let flags = u16::from_be_bytes(t.get(at + 8..at + 10)?.try_into().ok()?);
        let stored = flags & 0x3f == 0 && size == packed;
        let lz4 = matches!(flags & 0x3f, 2 | 3);
        blocks.push(Block { data, at: pos, size, packed, stored, lz4 });
        (data, pos, at) = (data + size, pos + packed, at + 10);
    }
    if pos > d.len() as u64 {
        return None;
    }
    let nodes = u32be(&t, at)? as usize;
    at += 4;
    if nodes > t.len().saturating_sub(at) / 21 {
        return None;
    }
    let mut entries = Vec::with_capacity(nodes);
    for _ in 0..nodes {
        let (offset, size) = (u64be(&t, at)?, u64be(&t, at + 8)?);
        let (path, next) = cstr(&t, at + 20)?;
        at = next;
        let end = offset.checked_add(size)?;
        if size == 0 || end > data {
            continue;
        }
        entries.push(Entry { offset, size, path: path.to_vec() });
    }
    Some((blocks, entries))
}

/// The nodes of `entries` that lie in blocks stored as they are.
fn stored(blocks: &[Block], entries: &[Entry]) -> Vec<File> {
    let mut files = Vec::with_capacity(entries.len());
    for e in entries {
        // (the blocks it lies in, all stored: then contiguous in `d`)
        let end = e.offset + e.size;
        let first = blocks.partition_point(|b| b.data + b.size <= e.offset);
        let last = blocks.partition_point(|b| b.data < end);
        if blocks[first..last].iter().all(|b| b.stored) {
            let b = &blocks[first];
            let s = (b.at + e.offset - b.data) as usize;
            files.push(file(e.path.clone(), s..s + e.size as usize));
        }
    }
    files
}

/// The nodes of bundle `d` that lie in blocks stored as they are; None where it is no bundle,
/// or its table is not read.
pub fn files(d: &[u8]) -> Option<Vec<File>> {
    let (blocks, entries) = parse(d)?;
    Some(stored(&blocks, &entries))
}

/// The levels of liblz4's HC compressor tried on a block of LZ4, in order (Unity's first).
const HC_LEVELS: [u8; 3] = [12, 11, 10];

/// The most bytes the blocks of LZ4 of a bundle are decompressed to, all together, to be rebuilt:
/// 64 MiB and 4 times the bundle, 1 GiB at most. Those past it are the rest.
fn lz4_limit(n: usize) -> u64 {
    ((64u64 << 20) + 4 * n as u64).min(1 << 30)
}

/// Blocks of LZ4 one after another that `lz4hc-recons` rebuilds in one application: the blocks
/// `blocks`, the module's parameters and their data.
struct Run {
    blocks: std::ops::Range<usize>,
    params: Vec<u8>,
    data: Vec<u8>,
}

/// The runs of `blocks` of LZ4 (of bundle `d`) that liblz4's HC compressor gives, each block
/// tried alone (`formula::hc_params`) on the pool's threads (`threads`): blocks of a level one
/// after another, all of the size of the first but the last (which may be shorter).
fn hc_runs(d: &[u8], blocks: &[Block], threads: usize) -> Vec<Run> {
    let (limit, mut taken) = (lz4_limit(d.len()), 0u64);
    let lz4: Vec<usize> = (0..blocks.len())
        .filter(|&i| {
            let b = &blocks[i];
            let take = b.lz4 && !b.stored && b.size > 0 && taken + b.size <= limit;
            taken += if take { b.size } else { 0 };
            take
        })
        .collect();
    let made = aqr_common::pool::par_map(lz4.len(), threads, |k| {
        let b = &blocks[lz4[k]];
        let raw = &d[b.at as usize..(b.at + b.packed) as usize];
        let mut data = Vec::with_capacity(b.size as usize);
        aqr_lz4::block::decode(raw, &mut data, 0, b.size as usize).ok()?;
        (data.len() as u64 == b.size).then_some(())?;
        let p = aqr_lz4::formula::hc_params(&data, data.len(), &[raw], &HC_LEVELS)?;
        Some((aqr_lz4::hc::params(&p).ok()?.0, data))
    });
    let mut runs: Vec<Run> = Vec::new();
    // (the run being made: its level, the size of its pieces and its last block's size)
    let mut open: Option<(u8, u64, u64)> = None;
    for (i, m) in lz4.into_iter().zip(made) {
        let Some((level, data)) = m else {
            open = None;
            continue;
        };
        let size = blocks[i].size;
        match (open, runs.last_mut()) {
            (Some((l, piece, last)), Some(r)) if r.blocks.end == i && l == level && last == piece && size <= piece => {
                r.blocks.end = i + 1;
                r.data.extend_from_slice(&data);
                open = Some((l, piece, size));
            }
            _ => {
                let params = aqr_lz4::hc::put_params(level, size as usize);
                runs.push(Run { blocks: i..i + 1, params, data });
                open = Some((level, size, size));
            }
        }
    }
    runs
}

/// The input of the application rebuilding `run` (whose data starts at `start`): the parts of
/// the nodes within it (`parts`: each where it starts in the data, its length and its node), the
/// bytes between them the rest's.
fn run_input(p: &mut super::Pieces, run: &Run, start: u64, parts: &mut [(u64, u64, aqr_formula::Node)]) -> aqr_formula::Node {
    use aqr_formula::Node;
    parts.sort_by_key(|q| q.0);
    let (mut nodes, mut at) = (Vec::new(), start);
    for (a, len, n) in parts.iter_mut() {
        if *a > at {
            nodes.push(p.rest_bytes(&run.data[(at - start) as usize..(*a - start) as usize]));
        }
        nodes.push(std::mem::replace(n, Node::Concat(Vec::new())));
        at = *a + *len;
    }
    if at < start + run.data.len() as u64 {
        nodes.push(p.rest_bytes(&run.data[(at - start) as usize..]));
    }
    Node::concat(nodes)
}

/// The node of the bytes `data` of a resource node, of the textures `textures` (their places in
/// it): their pixels rebuilt (`unity_assets::apply_pixels`), the bytes between them the rest's,
/// as `unity_assets::resource_pieces` makes them of bytes of the bundle.
fn resource_node(
    p: &mut super::Pieces,
    data: &[u8],
    textures: &[(std::ops::Range<u64>, super::unity_assets::Pixels)],
    threads: usize,
) -> aqr_formula::Node {
    let mut t: Vec<_> = textures.iter().filter(|(r, _)| r.end <= data.len() as u64).collect();
    t.sort_by_key(|(r, _)| r.start);
    let (mut parts, mut at) = (Vec::new(), 0usize);
    for (r, pixels) in t {
        let r = r.start as usize..r.end as usize;
        if r.start < at {
            continue;
        }
        let Some(node) = super::unity_assets::apply_pixels(&mut p.f, &data[r.clone()], pixels, threads) else { continue };
        if r.start > at {
            parts.push(p.rest_bytes(&data[at..r.start]));
        }
        parts.push(node);
        at = r.end;
    }
    if at < data.len() {
        parts.push(p.rest_bytes(&data[at..]));
    }
    aqr_formula::Node::concat(parts)
}

/// Where a part of a node's bytes is: in a run (its index), or in a stored block (its bytes in the
/// bundle).
enum Seg {
    Run(usize),
    Stored(std::ops::Range<usize>),
}

/// A node taken ([`encode_with`]): its entry, the blocks it lies in, and where in the bundle
/// where those are all stored.
type Taken<'e> = (&'e Entry, std::ops::Range<usize>, Option<std::ops::Range<usize>>);

/// The formula of bundle `d` where any of its blocks of LZ4 is rebuilt ([`hc_runs`]: each run an
/// application of `lz4hc-recons` on its data, [`run_input`]), or any node of a resource file
/// (`NAME.resS`) has textures that its serialized file (the node `NAME`) streams from it: their
/// pixels rebuilt (`unity_assets::apply_pixels`), the other nodes contents of their kinds by
/// `kind` (the serialized files taken apart in turn, as aqr-compress takes contents), the rest the
/// stream `unity-bundle/rest`. A node is taken where all of it lies in blocks stored or rebuilt;
/// one in part in rebuilt blocks is made whole (a content, or its textures rebuilt) and cut into
/// the runs' inputs and the stored blocks' bytes. None where no block is rebuilt and no texture
/// is (the bundle is then aqr-disk's formula).
pub fn encode_with(d: &[u8], kind: &aqr_formula::Kinds, threads: usize) -> Option<aqr_formula::Formula> {
    use super::unity_assets;
    use aqr_formula::Node;
    let (blocks, mut entries) = parse(d)?;
    let runs = hc_runs(d, &blocks, threads);
    let mut run_of = vec![None; blocks.len()];
    for (k, r) in runs.iter().enumerate() {
        run_of[r.blocks.clone()].fill(Some(k));
    }
    // the nodes taken, one after another in the data (those overlapping one before are the
    // rest's), with the blocks they lie in, and where in `d` if those are all stored
    entries.sort_by_key(|e| e.offset);
    let mut taken: Vec<Taken> = Vec::new();
    let mut end = 0;
    for e in &entries {
        let first = blocks.partition_point(|b| b.data + b.size <= e.offset);
        let last = blocks.partition_point(|b| b.data < e.offset + e.size);
        if e.offset < end || !(first..last).all(|i| blocks[i].stored || run_of[i].is_some()) {
            continue;
        }
        end = e.offset + e.size;
        let at = blocks[first..last].iter().all(|b| b.stored).then(|| {
            let s = (blocks[first].at + e.offset - blocks[first].data) as usize;
            s..s + e.size as usize
        });
        taken.push((e, first..last, at));
    }
    // the parts of node `e` in blocks `range`: each where it starts in the data, its length and
    // where it is (those of a run one part)
    let segments = |e: &Entry, range: std::ops::Range<usize>| {
        let mut segs: Vec<(u64, u64, Seg)> = Vec::new();
        for i in range {
            let b = &blocks[i];
            let (a, z) = (e.offset.max(b.data), (e.offset + e.size).min(b.data + b.size));
            if a == z {
                continue;
            }
            match (run_of[i], segs.last_mut()) {
                (Some(k), Some((_, len, Seg::Run(j)))) if *j == k => *len += z - a,
                (Some(k), _) => segs.push((a, z - a, Seg::Run(k))),
                (None, _) => {
                    let at = (b.at + a - b.data) as usize;
                    segs.push((a, z - a, Seg::Stored(at..at + (z - a) as usize)));
                }
            }
        }
        segs
    };
    let bytes = |e: &Entry, range: std::ops::Range<usize>, at: &Option<std::ops::Range<usize>>| -> Cow<'_, [u8]> {
        if let Some(r) = at {
            return Cow::Borrowed(&d[r.clone()]);
        }
        let mut data = Vec::with_capacity(e.size as usize);
        for (a, len, s) in segments(e, range) {
            match s {
                Seg::Run(k) => {
                    let start = blocks[runs[k].blocks.start].data;
                    data.extend_from_slice(&runs[k].data[(a - start) as usize..][..len as usize]);
                }
                Seg::Stored(r) => data.extend_from_slice(&d[r]),
            }
        }
        Cow::Owned(data)
    };
    let textures: Vec<_> = taken
        .iter()
        .map(|(e, _, _)| {
            let base = e.path.strip_suffix(b".resS")?;
            let (c, range, at) = taken.iter().find(|(c, _, _)| c.path == base)?;
            let t = unity_assets::streamed(&bytes(c, range.clone(), at), &e.path);
            (!t.is_empty()).then_some(t)
        })
        .collect();
    if textures.iter().all(Option::is_none) && runs.is_empty() {
        return None;
    }
    let mut p = super::Pieces::new(d, "unity-bundle", kind);
    // (the bytes of the nodes all stored, the runs and the stored parts of the others, in the
    // order of their bytes in `d`, which never overlap)
    enum Item {
        Node(usize),
        Run(usize),
        Part(Node),
    }
    let mut order: Vec<(std::ops::Range<usize>, Item)> = Vec::new();
    let mut run_parts: Vec<Vec<(u64, u64, Node)>> = runs.iter().map(|_| Vec::new()).collect();
    for (i, (e, range, at)) in taken.iter().enumerate() {
        if let Some(r) = at {
            order.push((r.clone(), Item::Node(i)));
            continue;
        }
        let data = bytes(e, range.clone(), at).into_owned();
        let segs = segments(e, range.clone());
        let node = match &textures[i] {
            Some(t) => resource_node(&mut p, &data, t, threads),
            None => p.push_content(&e.path, data),
        };
        // (a content whole, one slice of its stream: aqr-compress takes each slice of a content
        // as a content of its own, and a bank cut at a block's end is no bank)
        let nodes = match segs.len() {
            1 => vec![node],
            _ => p.f.split_node(node, segs.iter().map(|s| s.1).collect()),
        };
        for ((a, len, s), n) in segs.into_iter().zip(nodes) {
            match s {
                Seg::Run(k) => run_parts[k].push((a, len, n)),
                Seg::Stored(r) => order.push((r, Item::Part(n))),
            }
        }
    }
    for (k, run) in runs.iter().enumerate() {
        let (first, last) = (&blocks[run.blocks.start], &blocks[run.blocks.end - 1]);
        order.push((first.at as usize..(last.at + last.packed) as usize, Item::Run(k)));
    }
    order.sort_by_key(|o| o.0.start);
    for (r, item) in order {
        match item {
            Item::Node(i) => {
                // (nodes overlapping one before are the rest's)
                if r.start < p.at() {
                    continue;
                }
                match &textures[i] {
                    Some(t) => _ = unity_assets::resource_pieces(&mut p, r, t, threads),
                    None => p.content(&taken[i].0.path, r),
                }
            }
            Item::Part(n) => p.node(n, r),
            Item::Run(k) => {
                // (the bytes before it first, then those of its input, in the rest)
                p.rest_to(r.start);
                let start = blocks[runs[k].blocks.start].data;
                let input = run_input(&mut p, &runs[k], start, &mut run_parts[k]);
                let a = Node::apply(aqr_lz4::formula::HC_MODULE, runs[k].params.clone(), vec![input], r.len() as u64);
                p.node(a, r);
            }
        }
    }
    Some(p.finish())
}
