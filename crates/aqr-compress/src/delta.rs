//! Files changed since the archive appended to held them, patched against the blocks of their
//! version there rather than stored again (docs/append-design.md, "바뀐 파일의 delta"; spec, "Data
//! pointer block"): what a file is made of in a batch's formula, its streams of its own, put
//! against the non-leaf data blocks its earlier version was made of ([`Earlier`]), which data
//! pointer blocks point to ([`aqr_formula::Stream::pointer`]), by Patch instructions.
//!
//! The streams a file takes alone (not with another file of the batch, nor through an
//! application another takes), each of slices apart from each other, are the *target*, one after
//! another in their order, their slices' bytes alone; the ranges of blocks of the earlier version,
//! one after another, the *source*. The target is patched in chunks of [`CHUNK`] bytes at most
//! (a Patch instruction's output is made whole), each against the source whole where it is less
//! than twice that, else against the part of it where the chunk is in the target, by their
//! lengths, and a chunk's length more on either side. A chunk whose patch is not
//! [`KEEP`]% at most of its bytes compressed at zstd's level 3 is left as it is. The streams are
//! of the formula as it is made, so that the patches are against the streams of the earlier
//! formula wherever the two are made alike: the blocks a recompressor's streams went to (but for
//! those of a data block alone, a leaf, which no pointer can point to).
//!
//! A pointer never points to a pointer (spec, D29): where the earlier version was patched in turn,
//! its sources are the blocks it was patched against (its patches are no part of them), so that a
//! version is patched against the last one stored whole, a key frame, until a patch takes more
//! than storing a chunk whole would.

use std::collections::HashMap;
use std::ops::Range;

use aqr_archive::Sourced;
use aqr_formula::{Bytes, Formula, Kind, Node, Pointed};

aqr_common::zopt_namespace!(
    "delta",
    "files changed since the archive appended to, patched against their earlier version (aqr-compress)"
);

aqr_common::zopt! {
    /// Whether files of an earlier version in the archive appended to are patched against it.
    pub(crate) static ON: Opt<bool> = Opt::flag("delta", true, "patch the files changed since the archive appended to against their earlier version");
    /// The most bytes a patch makes, of a file's streams.
    static CHUNK: Opt<usize> = Opt::size("delta:chunk", 32 << 20, "most bytes of a file's streams made by one patch against its earlier version");
    /// The zstd level of the patches (stored as they are).
    static LEVEL: Opt<i32> = Opt::value("delta:level", 9, "zstd level of the patches against earlier versions");
    /// The most a patch takes, in percent of its chunk compressed at zstd's level 3.
    static KEEP: Opt<usize> = Opt::value("delta:keep", 75, "most bytes of a patch, in percent of its chunk compressed at zstd -3, to be kept");
}

/// Whether files are patched against their earlier versions (`-Z delta`).
pub fn on() -> bool {
    ON.get()
}

/// The earlier versions of the contents to archive, in the archive appended to.
pub trait Earlier: Sync {
    /// What the earlier version of content `c` is made of, where it is to be patched against
    /// ([`aqr_archive::Archive::content_sources`]).
    fn sources(&self, c: usize) -> Option<Vec<Sourced>>;

    /// The content of the block of item `item` ([`Sourced::item`]).
    fn block(&self, item: usize) -> Option<Bytes>;
}

/// What [`patch`] made of a batch, or of an archive's.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Patched {
    /// Files patched, the bytes of their chunks patched and of the patches.
    pub files: usize,
    pub bytes: u64,
    pub patches: u64,
}

impl Patched {
    pub(crate) fn add(&mut self, o: Patched) {
        (self.files, self.bytes, self.patches) = (self.files + o.files, self.bytes + o.bytes, self.patches + o.patches);
    }
}

/// A piece of the target: its stream, and the range of it.
type Piece = (usize, u64, u64);

/// Patches the files of batch formula `f` (each a part of its root; `files[k]`, its content, or
/// none where it is not to be patched) against their earlier versions ([module](self)), on up to
/// `threads` threads. A file of an earlier version is left a formula block's output whatever
/// becomes of it, not a leaf data block's (the whole of a stream of its own), so that the next
/// version may be patched against its blocks: a key frame.
pub(crate) fn patch(f: &mut Formula, files: &[Option<usize>], earlier: &dyn Earlier, threads: usize) -> Patched {
    let Node::Concat(parts) = &mut f.root else { return Patched::default() };
    if parts.len() != files.len() || !files.iter().any(Option::is_some) {
        return Patched::default();
    }
    let _s = aqr_common::trace::span("delta");
    let sources: Vec<Option<Vec<Sourced>>> = files.iter().map(|c| c.and_then(|c| earlier.sources(c))).collect();
    for (p, s) in parts.iter_mut().zip(&sources) {
        if s.is_some() && matches!(p, Node::Slice { .. }) {
            *p = Node::Concat(vec![p.clone()]);
        }
    }
    let Node::Concat(parts) = &f.root else { unreachable!("parts") };
    // of each file, the streams and applications of several outputs it takes; of each stream,
    // the files taking it
    let taken: Vec<(Vec<usize>, Vec<usize>)> = parts.iter().map(|p| takes(f, p)).collect();
    let mut takers = vec![0usize; f.streams.len()];
    taken.iter().for_each(|(ss, _)| ss.iter().for_each(|&s| takers[s] += 1));
    let mut shared_takers = vec![0usize; f.shared.len()];
    taken.iter().for_each(|(_, sh)| sh.iter().for_each(|&s| shared_takers[s] += 1));
    // of each file to patch, its target
    let targets: Vec<(usize, Vec<Piece>)> = (0..parts.len())
        .filter(|&k| sources[k].as_ref().is_some_and(|s| !s.is_empty()))
        .filter_map(|k| {
            let (ss, sh) = &taken[k];
            // (not of an application another takes: its inputs would be another's too)
            if sh.iter().any(|&s| shared_takers[s] > 1) {
                return None;
            }
            let own: Vec<usize> = ss
                .iter()
                .copied()
                .filter(|&s| takers[s] == 1 && f.streams[s].pointer.is_none() && f.streams[s].data.sunk_in().is_none())
                .collect();
            let pieces = pieces(f, &parts[k], sh, &own);
            (!pieces.is_empty()).then_some((k, pieces))
        })
        .collect();
    if targets.is_empty() {
        return Patched::default();
    }
    // the patches made: of each file, its chunks (pieces of its target) and of each the source
    // (ranges of its earlier version's blocks) and patch, where kept
    type Made = (Vec<(Vec<Piece>, Option<(Vec<Sourced>, Vec<u8>)>)>, HashMap<usize, Bytes>);
    let streams = &f.streams;
    let made: Vec<Option<Made>> = aqr_common::pool::par_map(targets.len(), threads, |t| {
        let (k, ref pieces) = targets[t];
        let sources = sources[k].as_ref()?;
        let mut blocks = HashMap::new();
        let chunks = made_of(streams, pieces, sources, &mut |item| {
            Some(Bytes::clone(match blocks.entry(item) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(earlier.block(item)?),
            }))
        });
        Some((chunks, blocks))
    });
    // the formula changed: a pointer stream for each block, a patch stream and an application
    // of several outputs (the Patch instruction, split) for each chunk kept
    let mut out = Patched::default();
    let mut pointers: HashMap<usize, usize> = HashMap::new();
    let first_new = f.shared.len();
    // (of each piece of a file's target, what takes its place)
    let mut replaced: Vec<HashMap<(usize, u64), Vec<Node>>> = Vec::new();
    let mut of_file: Vec<usize> = Vec::new();
    for ((k, target), m) in targets.iter().zip(made) {
        let Some((chunks, mut blocks)) = m else { continue };
        if chunks.iter().all(|c| c.1.is_none()) {
            continue;
        }
        // (of each piece of a chunk, the start of the slice of the target it is of)
        let slice_of = |(s, a, _): Piece| {
            let i = target.partition_point(|&(ts, ta, _)| (ts, ta) <= (s, a));
            target[i - 1].1
        };
        let mut by: HashMap<(usize, u64), Vec<Node>> = HashMap::new();
        for (pieces, kept) in chunks {
            let Some((sources, patch)) = kept else {
                for &(s, a, n) in &pieces {
                    by.entry((s, slice_of((s, a, n)))).or_default().push(Node::slice(s, a, n));
                }
                continue;
            };
            let mut source = Vec::new();
            for s in &sources {
                let st = *pointers.entry(s.item).or_insert_with(|| {
                    let at = Pointed { segment: s.segment, ordinal: s.ordinal, sum: s.sum };
                    f.push_pointer(at, blocks.remove(&s.item).expect("read for the patch"));
                    f.streams.len() - 1
                });
                source.push(Node::slice(st, s.start, s.len));
            }
            let n: u64 = pieces.iter().map(|p| p.2).sum();
            out.bytes += n;
            out.patches += patch.len() as u64;
            let p = f.push_as("delta", Kind::Patch, patch);
            let outputs = f.split_patch(Node::concat(source), p, pieces.iter().map(|p| p.2).collect());
            for (&p, o) in pieces.iter().zip(outputs) {
                by.entry((p.0, slice_of(p))).or_default().push(o);
            }
        }
        out.files += 1;
        replaced.push(by);
        of_file.push(*k);
    }
    if out.files == 0 {
        return out;
    }
    // the slices replaced, in the files' parts and the inputs of the applications they alone take
    let Node::Concat(parts) = &mut f.root else { unreachable!("parts") };
    for (by, &k) in replaced.iter().zip(&of_file) {
        replace(&mut parts[k], by);
    }
    for (by, &k) in replaced.iter().zip(&of_file) {
        for &s in &taken[k].1 {
            f.shared[s].inputs_mut().iter_mut().for_each(|n| replace(n, by));
        }
    }
    // (the Patch instructions first: their inputs take no outputs, and those of the applications
    // before may now take theirs)
    let order: Vec<usize> = (first_new..f.shared.len()).chain(0..first_new).collect();
    f.reorder_shared(&order);
    f.compact();
    out
}

/// The streams and applications of several outputs that node `n` of `f` takes, directly or
/// through those applications' inputs.
fn takes(f: &Formula, n: &Node) -> (Vec<usize>, Vec<usize>) {
    let (mut streams, mut shared) = (Vec::new(), Vec::new());
    let mut todo = vec![n];
    while let Some(n) = todo.pop() {
        n.visit(&mut |n| match *n {
            Node::Slice { stream, len: 1.., .. } if !streams.contains(&stream) => streams.push(stream),
            Node::Output { shared: s, .. } if !shared.contains(&s) => {
                shared.push(s);
                todo.extend(f.shared[s].inputs());
            }
            _ => {}
        });
    }
    streams.sort_unstable();
    shared.sort_unstable();
    (streams, shared)
}

/// The target of a file, part `n` of `f` taking the applications `shared`: the slices of
/// streams `own` (none of others'), by stream and start, but those of a stream whose slices
/// overlap or go past it.
fn pieces(f: &Formula, n: &Node, shared: &[usize], own: &[usize]) -> Vec<Piece> {
    let mut of: HashMap<usize, Vec<(u64, u64)>> = HashMap::new();
    let mut visit = |n: &Node| {
        n.visit(&mut |n| {
            if let Node::Slice { stream, start, len: len @ 1.. } = *n
                && own.binary_search(&stream).is_ok()
            {
                of.entry(stream).or_default().push((start, len));
            }
        })
    };
    visit(n);
    shared.iter().flat_map(|&s| f.shared[s].inputs()).for_each(&mut visit);
    let mut out = Vec::new();
    for &s in own {
        let Some(mut sl) = of.remove(&s) else { continue };
        sl.sort_unstable();
        let len = f.streams[s].data.len() as u64;
        let apart = sl.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0);
        if apart && sl.last().is_some_and(|&(a, n)| a.checked_add(n).is_some_and(|e| e <= len)) {
            out.extend(sl.into_iter().map(|(a, n)| (s, a, n)));
        }
    }
    out
}

/// The chunks of target `pieces` (of `streams`) and of each, where kept, its source (ranges of
/// the blocks of `sources`, read by `block`) and its patch.
#[allow(clippy::type_complexity)]
fn made_of(
    streams: &[aqr_formula::Stream],
    pieces: &[Piece],
    sources: &[Sourced],
    block: &mut dyn FnMut(usize) -> Option<Bytes>,
) -> Vec<(Vec<Piece>, Option<(Vec<Sourced>, Vec<u8>)>)> {
    let chunk = CHUNK.get().max(1) as u64;
    let target: u64 = pieces.iter().map(|p| p.2).sum();
    let source: u64 = sources.iter().map(|s| s.len).sum();
    let mut out = Vec::new();
    // the pieces cut into chunks
    let mut chunks: Vec<(u64, Vec<Piece>)> = Vec::new();
    let (mut at, mut cur, mut cur_at) = (0u64, Vec::new(), 0u64);
    let mut cur_len = 0u64;
    for &(s, a, n) in pieces {
        let mut off = 0;
        while off < n {
            let k = (n - off).min(chunk - cur_len);
            cur.push((s, a + off, k));
            (off, cur_len, at) = (off + k, cur_len + k, at + k);
            if cur_len == chunk {
                chunks.push((cur_at, std::mem::take(&mut cur)));
                (cur_at, cur_len) = (at, 0);
            }
        }
    }
    if !cur.is_empty() {
        chunks.push((cur_at, cur));
    }
    for (start, ps) in chunks {
        let n: u64 = ps.iter().map(|p| p.2).sum();
        let window = if source <= 2 * chunk {
            0..source
        } else {
            // (where the chunk is in the target, by the lengths, and its length more on either side)
            let mid = (start as u128 * source as u128 / target.max(1) as u128) as u64;
            mid.saturating_sub(n)..(mid + 2 * n).min(source)
        };
        let mut kept = || {
            let within = cut(sources, window.clone());
            let mut src = Vec::with_capacity((window.end - window.start) as usize);
            for s in &within {
                let b = block(s.item)?;
                src.extend_from_slice(b.get(s.start as usize..(s.start + s.len) as usize)?);
            }
            let mut tgt = Vec::with_capacity(n as usize);
            ps.iter().for_each(|&(s, a, k)| tgt.extend_from_slice(&streams[s].data[a as usize..(a + k) as usize]));
            let patch = aqr_formula::patch::make(&src, &tgt, LEVEL.get()).ok()?;
            let z = zstd::bulk::compress(&tgt, 3).map_or(tgt.len(), |c| c.len());
            ((patch.len() as u64) * 100 <= z as u64 * KEEP.get() as u64).then_some((within, patch))
        };
        let kept = kept();
        out.push((ps, kept));
    }
    out
}

/// The ranges of `sources`, one after another, within `r` of them.
fn cut(sources: &[Sourced], r: Range<u64>) -> Vec<Sourced> {
    let mut out = Vec::new();
    let mut at = 0u64;
    for s in sources {
        let (a, b) = (at.max(r.start), (at + s.len).min(r.end));
        if a < b {
            out.push(Sourced { start: s.start + (a - at), len: b - a, ..*s });
        }
        at += s.len;
    }
    out
}

/// The slices of `n` that `by` replaces (by stream and start), replaced, not looked into again.
fn replace(n: &mut Node, by: &HashMap<(usize, u64), Vec<Node>>) {
    if let Node::Slice { stream, start, .. } = *n {
        if let Some(r) = by.get(&(stream, start)) {
            *n = Node::concat(r.iter().cloned());
        }
        return;
    }
    n.for_each_child_mut(&mut |c| replace(c, by));
}

#[cfg(test)]
mod tests {
    use super::*;
    use aqr_archive::Evaluate;

    /// Earlier versions of one block each (item `c`, the content of content `c`), or of none.
    struct Blocks(Vec<Option<Vec<u8>>>);

    impl Earlier for Blocks {
        fn sources(&self, c: usize) -> Option<Vec<Sourced>> {
            let d = self.0.get(c)?.as_ref()?;
            let n = d.len() as u64;
            let sum = aqr_archive::checksum(d);
            Some(vec![Sourced { item: c, segment: 0, ordinal: c as u64, size: n, sum, start: 0, len: n }])
        }

        fn block(&self, item: usize) -> Option<Bytes> {
            self.0.get(item)?.clone().map(Into::into)
        }
    }

    fn text(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed;
        let mut t = Vec::new();
        while t.len() < n {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            t.extend_from_slice(format!("word{} {} ", (x >> 61), (x >> 40) % 1000).as_bytes());
        }
        t.truncate(n);
        t
    }

    /// Files of earlier versions are made of patches against them (a pointer stream each), and
    /// evaluate to themselves; a file of an earlier version of nothing alike is left as it is, a
    /// formula block's output still; one of no earlier version is left alone.
    #[test]
    fn patched_against_earlier() {
        let old = text(1, 300_000);
        let mut new = old.clone();
        new.splice(100_000..100_000, b"something new".iter().copied());
        let other = text(2, 50_000);
        let alone = text(3, 20_000);
        let mut f = Formula::default();
        let parts = vec![f.push("raw", new.clone()), f.push("raw", other.clone()), f.push("raw", alone.clone())];
        f.root = Node::Concat(parts);
        let earlier = Blocks(vec![Some(old.clone()), Some(text(9, 40_000)), None]);
        let p = patch(&mut f, &[Some(0), Some(1), Some(2)], &earlier, 2);
        assert_eq!((p.files, p.bytes), (1, new.len() as u64));
        assert!(p.patches < 1000, "{p:?}");
        let pointers: Vec<Pointed> = f.streams.iter().filter_map(|s| s.pointer).collect();
        assert_eq!(pointers, [Pointed { segment: 0, ordinal: 0, sum: aqr_archive::checksum(&old) }]);
        let Node::Concat(parts) = &f.root else { panic!("parts") };
        assert!(matches!(&parts[1], Node::Concat(c) if c.len() == 1), "{:?}", parts[1]);
        assert!(matches!(&parts[2], Node::Slice { .. }), "{:?}", parts[2]);
        let back = f.eval(&aqr_decompress::Native::default()).unwrap();
        assert!(back == [&new[..], &other, &alone].concat());
    }

    /// A target of several chunks (cut across its streams), each patched against its part of the
    /// source; a chunk of no match left as it is, between those patched.
    #[test]
    fn patched_in_chunks() {
        let _c = CHUNK.set_here(64 << 10);
        let old = text(4, 1 << 20);
        let mut new = old.clone();
        // (the sixth chunk of bytes that do not compress, whose patch is no smaller)
        let mut x = 5u64;
        new[5 << 16..6 << 16].fill_with(|| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 56) as u8
        });
        new[700_000..700_010].copy_from_slice(b"0123456789");
        let mut f = Formula::default();
        let a = f.push("a", new[..500_000].to_vec());
        let b = f.push("b", new[500_000..].to_vec());
        f.root = Node::Concat(vec![Node::concat([a, b])]);
        let p = patch(&mut f, &[Some(0)], &Blocks(vec![Some(old.clone())]), 4);
        assert_eq!(p.files, 1);
        assert_eq!(p.bytes, new.len() as u64 - (64 << 10), "{p:?}");
        let back = f.eval(&aqr_decompress::Native::default()).unwrap();
        assert!(back == new);
    }
}
