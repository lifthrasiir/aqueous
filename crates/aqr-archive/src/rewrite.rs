//! An archive written again of what its tree, edited, still holds ([`rewrite`]): `aqr
//! --compact`. Segment by segment, as they are (a segment of none of the tree's contents left
//! out), each block it still needs copied as it is: its module, resource and dictionary blocks
//! (all of them, as the formula blocks refer to them by their indices in the segment), the leaf
//! blocks of the tree's contents, and the non-leaf blocks those refer to. Spacer blocks, the size
//! hint block and the blocks of no meaning known are left out.
//!
//! A non-leaf block that a file taken away sliced too is made again of the bytes still sliced
//! (the ranges of the Slice instructions of the formula blocks kept, merged), compressed again
//! without a dictionary: what was solid with the files taken away leaves the file too.
//!
//! A formula block refers to non-leaf blocks by their ordinals among those after it, and slices
//! them by offsets (spec, "Formula data"): where blocks between it and those it refers to are
//! left out, its ordinals are made again, and where those it slices are made again, the starts
//! of its slices; its formula data is then compressed again (without a dictionary). Its
//! instructions are otherwise kept as they are, its applications too.
//!
//! Each segment's metadata block is made again: the entries whose contents are of it, at their
//! paths in the tree, with the directories on the way (of no extra, which keeps theirs); the
//! entries of no content (directories, links, ...) in the last. No tombstone is left. The
//! archive-wide members (an `archive-comment`, an `archive-label`, extension keys) of the segments merged go in the
//! last of them. Extension keys are carried as they are ([`Extra::extensions`]); members of
//! integer keys of no meaning known would be lost, so an archive having any is not written
//! again.
//!
//! A file imported whole from the segments before its own ([`super::SegmentWriter::imports`]) is
//! written again as the file it imports, as far back as that is (spec, "Resolving an import"):
//! its entry goes in the segment of that file's leaf, the import's leaf and block left out. An
//! archive of other imports in the segments written again is not written again (but whole), as
//! what is before them changes.
//!
//! Written again whole ([`History::Whole`]: `aqr --convert`), every segment is as it was, but for
//! the blocks of no segment (spacer, mirror and size hint blocks) and the footer; what is around
//! the blocks may then be changed ([`Layers`]): mirror blocks written as `aqr -c -A` writes them,
//! and the size hint block of an encrypted archive's payload. An encrypted archive's payload is
//! read decrypting as it goes ([`rewrite_payload`]): its data blocks decrypted as they are copied,
//! and let go of after, so that not all of it is in memory at once.

use std::collections::HashMap;
use std::io::Write;

use aqr_common::varint;

use super::mirror::{FAR, Mirroring};
use super::segment::Copied;
use super::tree::{Entry, EntryNode, Extra, Journal, SegmentInfo, Status, Tree};
use super::{
    ContentAt, Encoder, Failure, HEADER_MAGIC, LeafBlock, Level, Payload, Reader, SegmentWriter, always_compressed,
    critical, decoded_with, decrypt_framing, footer_of, formula_block, frame, inspect, opened, opened_with,
};
use aqr_formula::{Error, Result};

/// What [`rewrite`] wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rewritten {
    /// The bytes of the archive.
    pub len: u64,
    /// The segments, of the archive written and of the one before.
    pub segments: (usize, usize),
    /// The leaf and non-leaf blocks left out, the non-leaf blocks made again of the bytes still
    /// sliced, and the formula blocks made again.
    pub leaves_left: usize,
    pub non_leaf_left: usize,
    pub non_leaf_packed: usize,
    pub formulas_made: usize,
    /// The leaf blocks made again (formula blocks), by their indices among those written: to be
    /// evaluated to check them.
    pub made: Vec<usize>,
}

/// A block written again: copied of the archive read (its bytes there), or made again.
enum Piece {
    Copied(std::ops::Range<usize>),
    Made(Vec<u8>),
}

impl Piece {
    fn len(&self) -> usize {
        match self {
            Piece::Copied(r) => r.len(),
            Piece::Made(b) => b.len(),
        }
    }
}

/// What writes the blocks of archive `c` ([`Piece`]), in the order they are in it: of an encrypted
/// archive's payload being decrypted (`sealed`), a piece of [`COPIED`] bytes at a time, decrypted
/// as it is copied (on `threads` threads), the chunks of what is copied let go of after it (those before `released`).
struct Copier<'c> {
    c: &'c [u8],
    sealed: Option<&'c super::envelope::Decrypting<'c>>,
    released: usize,
    threads: usize,
}

/// The bytes of a block copied at once ([`Copier`]).
const COPIED: usize = 4 << 20;

impl Copier<'_> {
    fn write(&mut self, out: &mut dyn Write, p: &Piece) -> Result<()> {
        let io = |e: std::io::Error| Error::new(e.to_string());
        let r = match p {
            Piece::Made(b) => return out.write_all(b).map_err(io),
            Piece::Copied(r) => r.clone(),
        };
        let mut from = r.start;
        while from < r.end {
            let to = (from + COPIED).min(r.end);
            if let Some(d) = self.sealed {
                d.get_on(from..to, self.threads).map_err(|f| Error::new(f.to_string()))?;
            }
            out.write_all(&self.c[from..to]).map_err(io)?;
            if let Some(d) = self.sealed {
                // SAFETY: of what is copied: the blocks are copied in order, and what is read of
                // those after (their formulas, metadata) is read before them; the chunk of what
                // follows not let go of
                unsafe { d.release(self.released..to) };
                self.released = to / super::mirror::CHUNK as usize * super::mirror::CHUNK as usize;
            }
            from = to;
        }
        Ok(())
    }
}

/// What becomes of the journal points of an archive written again ([`rewrite_as`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    /// Fails where the archive has any: they would be lost.
    Refuse,
    /// Every point dropped, and with them the states between: the archive is of its tree alone.
    Drop,
    /// The points from the time `since` on kept, with their states: the segments up to the one
    /// whose metadata block is at `from` (the first point's) written again as one state, those
    /// after it as they are.
    Keep { from: usize, since: u64 },
    /// Every segment written as it is (its entries, tombstones, `segment-status`, `journal` and
    /// archive-wide members, its blocks all copied): the archive as it was, but for what is
    /// around its blocks ([`Layers`]). The tree given is not used.
    Whole,
}

/// What is written around the blocks of an archive written again ([`rewrite_layered`]), and how
/// far it is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Layers {
    /// Mirror blocks, as `aqr -c -A` writes them ([`Mirroring`]; the last metadata block's before
    /// the last [`FAR`] bytes, [`SegmentWriter::finish_mirrored`]).
    pub mirrors: bool,
    /// A size hint block after the header, to be filled in, as an encrypted archive's payload has
    /// to begin ([`super::envelope::Sealer`]); its mirror blocks then placed as in a payload.
    pub size_hint: bool,
    /// The archive read as it is after the segment whose metadata block is at this offset
    /// ([`super::JournalPoint::metadata`]; `aqr --convert --keep-until`): the segments after it
    /// left out, as if the archive ended there, and the points of its `journal` with them; the
    /// segments up to it written as `history` tells.
    pub until: Option<usize>,
}

/// Where [`rewrite_layered`] writes: as it is, or through [`Mirroring`].
enum Sink<'a> {
    Plain(&'a mut dyn Write),
    Mirrored(Mirroring<&'a mut dyn Write>),
}

impl Write for Sink<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Sink::Plain(w) => w.write(buf),
            Sink::Mirrored(m) => m.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Sink::Plain(w) => w.flush(),
            Sink::Mirrored(m) => m.flush(),
        }
    }
}

/// What a block of the archive is, as it is written again.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Aux(Copied),
    /// A leaf block (by its index among all), and a non-leaf block (by its ordinal).
    Leaf(usize),
    NonLeaf(usize),
    /// Left out: a spacer block, the size hint block, a block of no meaning known.
    Dropped,
}

/// Archive `c` (an unencrypted standalone archive of a tree, as it is located) written again
/// to `out` of tree `t`: the archive's tree ([`super::Archive::tree`]), edited (entries taken
/// away, moved, their extras changed), its contents those of the archive (module). Its mirror
/// blocks, if any, are left out. Fails on an archive of metadata this crate does not read, and on
/// a tree of no entries.
pub fn rewrite(c: &[u8], t: &Tree, level: Level, threads: usize, out: &mut dyn Write) -> Result<Rewritten> {
    rewrite_as(c, t, level, threads, out, History::Refuse)
}

/// [`rewrite`], `history` telling what becomes of the journal points. With [`History::Keep`], `t`
/// is not used: the archive is of its own tree, the segments after the first point kept written
/// as they are (their entries, tombstones, `segment-status` and `journal`, their blocks all
/// copied), so that the states at the points still read as they did.
pub fn rewrite_as(
    c: &[u8],
    t: &Tree,
    level: Level,
    threads: usize,
    out: &mut dyn Write,
    history: History,
) -> Result<Rewritten> {
    rewrite_layered(c, t, level, threads, out, history, Layers::default())
}

/// [`rewrite_as`], what is around the blocks written as `layers` tells. [`Rewritten::len`] counts
/// the mirror blocks too.
pub fn rewrite_layered(
    c: &[u8],
    t: &Tree,
    level: Level,
    threads: usize,
    out: &mut dyn Write,
    history: History,
    layers: Layers,
) -> Result<Rewritten> {
    rewrite_payload(Payload::Plain(c), t, level, threads, out, history, layers)
}

/// [`rewrite_layered`] of archive `p`: of an encrypted archive's payload being decrypted, what
/// tells its blocks decrypted first ([`decrypt_framing`]), each data block as it is copied, and
/// the chunks of what is copied let go of (given back, as nothing reads them again). A chunk that
/// does not authenticate fails it.
pub fn rewrite_payload(
    p: Payload,
    t: &Tree,
    level: Level,
    threads: usize,
    out: &mut dyn Write,
    history: History,
    layers: Layers,
) -> Result<Rewritten> {
    let whole = history == History::Whole;
    let fail = |f: Failure| Error::new(f.to_string());
    let sealed = match p {
        Payload::Plain(_) => None,
        Payload::Sealed(d) => {
            decrypt_framing(d).map_err(fail)?;
            Some(d)
        }
    };
    let c: &[u8] = match p {
        Payload::Plain(c) => c,
        // SAFETY: what is read of it but its data blocks is got above, and each data block is got
        // before it is read (`ensure`); the chunks let go of are behind what is copied, never read
        // again
        Payload::Sealed(d) => unsafe { d.unread() },
    };
    // (a block's bytes, of `c`, decrypted where they are not yet)
    let ensure = |b: &[u8]| -> Result<()> {
        match sealed {
            None => Ok(()),
            Some(d) => {
                let r = d.range_of(b).ok_or_else(|| Error::new("a block not of the payload"))?;
                d.get(r).map(drop).map_err(fail)
            }
        }
    };
    if !c.starts_with(&HEADER_MAGIC) {
        return Err(Error::new("not a standalone archive"));
    }
    unknown_metadata(c, history != History::Refuse)?;
    let keeping = match history {
        History::Keep { from, since } => Some((from, since)),
        _ => None,
    };
    let until = layers.until;
    let (blocks, tree, _, _, mut archive) = opened(c, false, false, keeping.map(|k| k.0).or(until)).map_err(fail)?;
    let (own, mut refs) = tree.ok_or_else(|| Error::new("an archive of a single file, not of paths"))?;
    // (the segments before the first point kept, as one state; and each segment as it is told)
    let mut infos: Vec<SegmentInfo> = Vec::new();
    let at = |s: &super::Segmented| s.metadata.as_ref().map(|m| m.0);
    // (the segments read: up to the one it is to end with)
    let end_n = match until {
        Some(u) => {
            blocks
                .segments
                .iter()
                .position(|s| at(s) == Some(u))
                .ok_or_else(|| Error::new("no metadata block where the archive is to end"))?
                + 1
        }
        None => blocks.segments.len(),
    };
    let base_n = match keeping {
        None if whole => {
            opened_with(c, false, false, until, Some(&mut infos)).map_err(fail)?;
            0
        }
        Some((from, _)) => {
            opened_with(c, false, false, until, Some(&mut infos)).map_err(fail)?;
            let k = blocks.segments.iter().position(|s| at(s) == Some(from));
            let k = k.ok_or_else(|| Error::new("no metadata block where the first point is"))? + 1;
            if k > end_n {
                return Err(Error::new("the first point kept after the archive's end"));
            }
            k
        }
        None => end_n,
    };
    let t = if keeping.is_some() || whole { &own } else { t };
    if t.entries.is_empty() {
        return Err(Error::new("nothing left in it"));
    }
    // the contents of files imported whole, in the segments written again, at the files they import
    let segment_of_leaf =
        |leaf: usize| blocks.segments.iter().position(|s| (s.first.leaves..s.end.leaves).contains(&leaf));
    if !whole && !blocks.imports.is_empty() {
        if infos.is_empty() {
            opened_with(c, false, false, until, Some(&mut infos)).map_err(fail)?;
        }
        let wholes = whole_imports(&blocks).map_err(fail)?;
        let trees = Lookup::new(&infos);
        for r in refs.iter_mut() {
            let mut hops = 0;
            while let Some(&i) = wholes.get(&r.0) {
                if segment_of_leaf(r.0).is_none_or(|s| s >= base_n) {
                    break;
                }
                let i = &blocks.imports[i];
                let before = i.prior.and_then(|m| blocks.segments.iter().position(|s| at(s) == Some(m)));
                let found = before.and_then(|k| trees.find(k, &i.path)).filter(|f| f.2 == i.size);
                *r = found.ok_or_else(|| Error::new("an import of a file not there, not written again"))?;
                hops += 1;
                if hops > infos.len() {
                    return Err(Error::new("imports of each other"));
                }
            }
        }
    }
    let (footer, _) = footer_of(c).ok_or_else(|| Error::new("no footer"))?;

    // every block, by segment, as it is written again
    let mut segments: Vec<Vec<(usize, usize, Kind)>> = vec![Vec::new()];
    let (mut leaf, mut non_leaf) = (0, 0);
    for (start, ty, data, size) in frame(&c[HEADER_MAGIC.len()..footer.start]).map_err(fail)? {
        let at = HEADER_MAGIC.len() + start;
        let kind = match ty {
            0x10..=0x17 => {
                segments.push(Vec::new());
                if until == Some(at) {
                    break;
                }
                continue;
            }
            0x20..=0x37 | 0x70..=0x77 => {
                leaf += 1;
                Kind::Leaf(leaf - 1)
            }
            0x40..=0x4b => {
                non_leaf += 1;
                Kind::NonLeaf(non_leaf - 1)
            }
            // (where every segment is written as it is, so is what a data pointer block points to)
            super::DATA_POINTER if whole => {
                non_leaf += 1;
                Kind::NonLeaf(non_leaf - 1)
            }
            super::DATA_POINTER => {
                return Err(Error::new("an archive of data pointer blocks is not written again but whole yet"));
            }
            // (an item each import: their number first in the block's data; left out with the leaves
            // of the files imported whole, written again as the files they import)
            _ if super::import_type(ty).is_some() => {
                let d = super::decoded(data, true, true).map_err(fail)?;
                let n = super::leb(&d, &mut 0).map_err(fail)? as usize;
                non_leaf += n;
                Kind::NonLeaf(non_leaf - n)
            }
            0x51..=0x57 => Kind::Aux(Copied::Dictionary),
            0x61..=0x63 => Kind::Aux(Copied::Module),
            0x64..=0x67 => Kind::Aux(Copied::Resource),
            _ if super::mirror::is_mirror(ty) => Kind::Dropped,
            0x00..=0x04 => Kind::Dropped,
            _ if !critical(ty) => Kind::Dropped,
            _ => return Err(Error::new(format!("a block of type {ty:#x} not written again"))),
        };
        segments.last_mut().unwrap().push((at, size as usize, kind));
    }
    // (none after the last metadata block, as the archive opened)
    segments.pop();
    debug_assert_eq!(segments.len(), end_n);

    // the leaves the tree's contents are of, and the segment of each
    let mut live = vec![false; blocks.leaves.len()];
    let contents_of = |x: &Extra, node: Option<&EntryNode>| {
        let file = match node {
            Some(&EntryNode::File(k)) => Some(k),
            _ => None,
        };
        file.into_iter().chain(x.forks.iter().map(|f| f.1)).collect::<Vec<_>>()
    };
    let all = std::iter::once(contents_of(&t.root, None))
        .chain(t.entries.iter().map(|e| contents_of(&e.extra, Some(&e.node))))
        .collect::<Vec<_>>();
    for &k in all.iter().flatten() {
        let r = refs.get(k).ok_or_else(|| Error::new(format!("no content #{k} in the archive")))?;
        live[r.0] = true;
    }
    // (the segments after the first point kept are copied whole)
    for seg in &blocks.segments[base_n..end_n] {
        live[seg.first.leaves..seg.end.leaves].fill(true);
    }
    // (no import left in the segments written again: what is before them changes)
    if !whole && !blocks.imports.is_empty() {
        for seg in &blocks.segments[..base_n] {
            for l in (seg.first.leaves..seg.end.leaves).filter(|&l| live[l]) {
                if let Some(p) = referred(&blocks, l, seg.end.non_leaf).map_err(fail)?
                    && p.ordinals.iter().any(|&o| blocks.non_leaf[o].import.is_some())
                {
                    return Err(Error::new("an archive of imports of parts of files is not written again but whole"));
                }
            }
        }
    }
    let segment_of = |leaf: usize| blocks.segments.iter().position(|s| (s.first.leaves..s.end.leaves).contains(&leaf));
    let kept: Vec<usize> = (0..base_n)
        .filter(|&s| {
            let seg = &blocks.segments[s];
            live[seg.first.leaves..seg.end.leaves].iter().any(|&l| l)
        })
        .collect();
    let new_segment: HashMap<usize, usize> = kept.iter().enumerate().map(|(n, &s)| (s, n)).collect();
    let last = kept.len().saturating_sub(1);
    // (the segment each entry, and the root, goes in: that of its contents, else the last)
    let home = |cs: &[usize]| -> Result<usize> {
        let mut segs = cs.iter().map(|&k| new_segment[&segment_of(refs[k].0).expect("a leaf of a segment")]);
        let first = segs.next().unwrap_or(last);
        match segs.all(|s| s == first) {
            true => Ok(first),
            false => Err(Error::new("an entry of contents of several segments")),
        }
    };
    let homes = match whole {
        true => Vec::new(),
        false => all.iter().map(|cs| home(cs)).collect::<Result<Vec<usize>>>()?,
    };

    let enc = Encoder::with_threads(level, threads);
    // (the segments written: those of the state, then those after it as they are, but for those
    // of no entries, which name a state again: their points go to the segment before)
    let (mut base_status, mut base_journal) = match keeping {
        Some((_, since)) => {
            let first = &infos[base_n - 1];
            (first.status, first.journal.iter().filter(|p| p.0 >= since).cloned().collect::<Journal>())
        }
        None => (Status::None, Journal::new()),
    };
    let mut outs: Vec<Out> = Vec::new();
    for (s, told) in infos.iter().enumerate().skip(base_n) {
        let (status, journal) = match outs.last_mut() {
            Some(o) => (&mut o.status, &mut o.journal),
            None => (&mut base_status, &mut base_journal),
        };
        let merged = !whole
            && names_again(&blocks.segments[s], told)
            && told.journal.iter().all(|p| journal.iter().all(|q| q.0 != p.0));
        match merged {
            true => {
                journal.extend(told.journal.iter().cloned());
                journal.sort_by_key(|p| p.0);
                *status = Status::Complete;
            }
            false => outs.push(Out { s, status: told.status, journal: told.journal.clone() }),
        }
    }
    let base = if whole { 0 } else { kept.len().max(1) };
    let total = base + outs.len();
    let mut r = Rewritten { segments: (total, blocks.segments.len()), ..Rewritten::default() };
    let mut w = SegmentWriter::with_size_hint(layers.size_hint);
    let io = |e: std::io::Error| Error::new(e.to_string());
    let mut out = match layers.mirrors {
        true => Sink::Mirrored(Mirroring::new(out, layers.size_hint)),
        false => Sink::Plain(out),
    };
    out.write_all(w.head()).map_err(io)?;
    // (the bytes written but for the mirror blocks, and those before the last metadata block's:
    // [`Mirroring::added`] counts the others)
    let mut written = w.len() as u64;
    let mut front_mirror = 0;
    // (with mirror blocks, the last segment's blocks held back, the last [`FAR`] bytes of them, for
    // the last metadata block's mirror block to come before them; and where the metadata block
    // before ended, for those of the segments closed to come before the next one's)
    let mut held: std::collections::VecDeque<Piece> = std::collections::VecDeque::new();
    let mut copier = Copier { c, sealed, released: 0, threads };
    let mut held_len = 0;
    let mut metadata_end: Option<u64> = None;
    let mut leaf_at = vec![usize::MAX; blocks.leaves.len()];
    let mut leaves_written = 0;
    for n in 0..total {
        let s = if n < base { kept.get(n).copied() } else { Some(outs[n - base].s) };
        if let Some(s) = s {
            let seg = &blocks.segments[s];
            let leaves = seg.first.leaves..seg.end.leaves;
            // the non-leaf blocks still referred to, the bytes of each still sliced, and the
            // ordinals of each formula block's
            let whole = live[leaves.clone()].iter().all(|&l| l);
            let nl = seg.first.non_leaf;
            let mut keep = vec![whole; seg.end.non_leaf - nl];
            let mut programs: HashMap<usize, Referred> = HashMap::new();
            let mut packed: HashMap<usize, Packed> = HashMap::new();
            if !whole {
                let mut dead = vec![false; keep.len()];
                let mut sliced: Vec<Vec<(u64, u64)>> = vec![Vec::new(); keep.len()];
                // (those a patch is of, which stay stored as they are)
                let mut patched = vec![false; keep.len()];
                for l in leaves.clone() {
                    if let Some(p) = referred(&blocks, l, seg.end.non_leaf).map_err(fail)? {
                        for &o in &p.ordinals {
                            *if live[l] { &mut keep[o - nl] } else { &mut dead[o - nl] } = true;
                        }
                        p.slices.iter().filter(|x| x.patch).for_each(|x| patched[p.ordinals[x.block] - nl] = true);
                        if live[l] {
                            p.slices.iter().for_each(|x| {
                                sliced[p.ordinals[x.block] - nl].push((x.start, x.start.saturating_add(x.len)))
                            });
                            programs.insert(l, p);
                        }
                    }
                }
                // (those a file taken away sliced too: of the bytes still sliced alone)
                for i in (0..keep.len()).filter(|&i| keep[i] && dead[i] && !patched[i]) {
                    if let Some(p) = pack(&blocks, nl + i, &mut sliced[i], &enc, &ensure)? {
                        packed.insert(nl + i, p);
                    }
                }
            }
            // (of a non-leaf ordinal, those kept before it in the segment)
            let mut rank = Vec::with_capacity(keep.len() + 1);
            rank.push(0);
            for &k in &keep {
                rank.push(rank.last().unwrap() + k as usize);
            }
            let rank_of = |o: usize| rank[o - nl];
            for &(at, size, kind) in &segments[s] {
                let (what, made) = match kind {
                    Kind::Aux(a) => (a, None),
                    Kind::Leaf(l) if !live[l] => {
                        r.leaves_left += 1;
                        continue;
                    }
                    Kind::Leaf(l) => {
                        let dictionary = blocks.leaf_dictionary[l].map(|d| d - seg.first.dictionaries);
                        let again = match (programs.get(&l), &blocks.leaves[l]) {
                            (Some(p), &LeafBlock::Formula { outputs, non_leaf, .. }) => {
                                again(p, outputs, rank_of(non_leaf), &rank_of, &packed, &enc)?
                            }
                            _ => None,
                        };
                        leaf_at[l] = w.len();
                        leaves_written += 1;
                        match again {
                            Some(b) => {
                                r.formulas_made += 1;
                                r.made.push(leaves_written - 1);
                                (Copied::Leaf(None), Some(b))
                            }
                            None => (Copied::Leaf(dictionary), None),
                        }
                    }
                    Kind::NonLeaf(o) if !keep[o - seg.first.non_leaf] => {
                        r.non_leaf_left += 1;
                        continue;
                    }
                    Kind::NonLeaf(o) => match packed.remove(&o) {
                        Some(p) => {
                            r.non_leaf_packed += 1;
                            (Copied::NonLeaf, Some(p.block))
                        }
                        None => (Copied::NonLeaf, None),
                    },
                    Kind::Dropped => continue,
                };
                let piece = match made {
                    Some(b) => Piece::Made(b),
                    None => Piece::Copied(at..at + size),
                };
                w.copied(what, piece.len());
                written += piece.len() as u64;
                if layers.mirrors && n + 1 == total {
                    held_len += piece.len();
                    held.push_back(piece);
                    while let Some(b) = held.front()
                        && (held_len - b.len()) as u64 >= FAR
                    {
                        copier.write(&mut out, b)?;
                        held_len -= b.len();
                        held.pop_front();
                    }
                } else {
                    copier.write(&mut out, &piece)?;
                }
            }
        }
        // the entries of the segment
        if let (Some(end), Sink::Mirrored(m)) = (metadata_end, &mut out)
            && n + 1 < total
        {
            let k = m.mirror_before(end).map_err(io)? as usize;
            w.skip(k);
        }
        let (st, contents) = match n < base {
            true => segment_tree(t, &homes, n, &|k| {
                let (l, output, size) = refs[k];
                ContentAt { leaf: leaf_at[l], output, size }
            }),
            false => told_tree(&infos[outs[n - base].s], &leaf_at)?,
        };
        if n < base && st.entries.is_empty() {
            return Err(Error::new("a segment of no entries (of the root's forks alone)"));
        }
        // (the writing's end and the points: of the segment ended at, for the one the state is
        // of; as they were, after it)
        let (status, journal) = match keeping {
            None if whole => (outs[n].status, std::mem::take(&mut outs[n].journal)),
            None => (if n + 1 == total { Status::Complete } else { Status::None }, Vec::new()),
            Some(_) if n + 1 == base => (base_status, std::mem::take(&mut base_journal)),
            Some(_) if n < base => (Status::None, Vec::new()),
            Some(_) => (outs[n - base].status, std::mem::take(&mut outs[n - base].journal)),
        };
        w.set_journal(journal)?;
        // (the archive-wide members: those of the state, merged, in its last segment; as they were,
        // after it)
        match n.cmp(&base.wrapping_sub(1)) {
            _ if whole => w.set_archive_extra(infos[outs[n].s].archive.clone())?,
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => w.set_archive_extra(std::mem::take(&mut archive))?,
            std::cmp::Ordering::Greater => w.set_archive_extra(infos[outs[n - base].s].archive.clone())?,
        }
        if n + 1 < total {
            let end = w.close_as(&enc, &st, &contents, status)?;
            out.write_all(&end).map_err(io)?;
            written += end.len() as u64;
            metadata_end = Some(w.len() as u64);
            continue;
        }
        let front = w.len() - held_len;
        let mirrored = match layers.mirrors {
            true => w.finish_mirrored(&enc, &st, &contents, front, layers.size_hint, status)?,
            false => None,
        };
        let (mirror, end) = match mirrored {
            Some(m) => m,
            None => (Vec::new(), w.finish_as(&enc, &st, &contents, status)?.0),
        };
        out.write_all(&mirror).map_err(io)?;
        held.iter().try_for_each(|b| copier.write(&mut out, b))?;
        out.write_all(&end).map_err(io)?;
        (written, front_mirror) = (written + end.len() as u64, mirror.len() as u64);
    }
    out.flush().map_err(io)?;
    let added = match &out {
        Sink::Mirrored(m) => m.added(),
        Sink::Plain(_) => 0,
    };
    r.len = written + front_mirror + added;
    Ok(r)
}

/// Fails where archive `c` has metadata that [`Extra`] and [`ArchiveExtra`](super::tree::ArchiveExtra)
/// do not hold (members of integer keys of no meaning known, as a later version of the spec may
/// give them), which writing it again would lose.
fn unknown_metadata(c: &[u8], journal: bool) -> Result<()> {
    let i = inspect::inspect(c, false, &|_| None, None).map_err(|f| Error::new(f.to_string()))?;
    for s in &i.segments {
        let named = |m: &super::tree::Member| m.key.and_then(super::archive_key_name);
        if !journal && s.archive_extra.iter().any(|m| named(m) == Some("journal")) {
            return Err(Error::new("the journal's points would be lost in writing it again"));
        }
        let kept = |m: &super::tree::Member| {
            m.extension || matches!(named(m), Some("segment-status" | "journal" | "archive-comment" | "archive-label"))
        };
        if let Some(m) = s.archive_extra.iter().find(|m| !kept(m)) {
            return Err(Error::new(format!("archive-wide metadata not kept in writing it again: {}", m.key_text)));
        }
        for e in &s.entries {
            let members = e.members.iter().flatten();
            if let Some(m) =
                members.into_iter().find(|m| !m.extension && m.key.and_then(super::entry_key_name).is_none())
            {
                return Err(Error::new(format!("metadata not kept in writing it again: {}", m.key_text)));
            }
        }
    }
    Ok(())
}

/// A segment written after the state, as it was told: where it is among the segments read, how
/// the writing it ends did, and its points (those of the segments of no entries after it among
/// them: [`names_again`]).
struct Out {
    s: usize,
    status: Status,
    journal: Journal,
}

/// Whether segment `seg` (told as `told`) only names the state again: no blocks, no entries nor
/// tombstones, no extra of the root, and the end of a writing that completed (`-j` where nothing
/// changed, `--tag`). Its points can be those of the segment before it.
fn names_again(seg: &super::Segmented, told: &SegmentInfo) -> bool {
    let t = &told.tree;
    seg.first == seg.end
        && t.tree.entries.is_empty()
        && t.tombstones.is_empty()
        && t.refs.is_empty()
        && t.tree.root == Extra::default()
        && !t.given.iter().any(|&g| g)
        && told.archive.is_empty()
        && told.status == Status::Complete
}

/// The tree of a segment as it was told (`told`), its contents at their leaves in the archive
/// written (`leaf_at`, by the leaf's index in the one read): the tombstones among its entries,
/// after the others. Fails where an entry extra is told as a map of no member, which the entry
/// would lose (null) in it.
fn told_tree(told: &SegmentInfo, leaf_at: &[usize]) -> Result<(Tree, Vec<ContentAt>)> {
    let st = &told.tree;
    let empty = |k: usize| st.given.get(k) == Some(&true) && st.tree.entries[k - 1].extra == Extra::default();
    if (1..=st.tree.entries.len()).any(empty) || (st.given.first() == Some(&true) && st.tree.root == Extra::default()) {
        return Err(Error::new("an entry extra of no member (an empty map) is not kept in writing it again"));
    }
    let mut tree = st.tree.clone();
    for (parent, name) in &st.tombstones {
        tree.entries.push(Entry::tombstone(*parent, name.clone()));
    }
    let contents = (st.refs.iter()).map(|&(l, output, size)| ContentAt { leaf: leaf_at[l], output, size }).collect();
    Ok((tree, contents))
}

/// The leaves (by index) that are files imported whole, as [`super::SegmentWriter::imports`] writes
/// them, and the import of each (by index): formula blocks of a Slice of all of an import of a
/// whole file (and a Checksum instruction maybe), of nothing else.
fn whole_imports(blocks: &super::Blocks) -> super::Decoded<HashMap<usize, usize>> {
    let mut out = HashMap::new();
    for (l, leaf) in blocks.leaves.iter().enumerate() {
        let &LeafBlock::Formula { outputs: 1, data, non_leaf, .. } = leaf else { continue };
        let (d, dict) = blocks.formulas[data];
        let d = decoded_with(d, true, true, dict.map(|i| &blocks.dictionaries[i]))?;
        let mut r = Reader { d: &d, at: 0 };
        let (deltas, res, mods) = (r.nums()?, r.nums()?, r.nums()?);
        let [delta] = deltas[..] else { continue };
        if !res.is_empty() || !mods.is_empty() || d.get(r.at) != Some(&super::SLICE) {
            continue;
        }
        r.at += 1;
        let (block, start, len) = (r.num()?, r.num()?, r.num()?);
        if r.at + 9 == d.len() && d[r.at] == super::CHECKSUM {
            r.at += 9;
        }
        let item = usize::try_from(delta).ok().and_then(|x| blocks.non_leaf.get(non_leaf.checked_add(x)?));
        match item.and_then(|n| n.import) {
            Some(i) if block == 0 && start == 0 && r.at == d.len() => {
                let imp = &blocks.imports[i];
                if imp.offset == 0 && imp.size == len {
                    out.insert(l, i);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// An entry of a segment's tree by its directory (none for the root) and name.
type Named<'a> = (Option<usize>, &'a [u8]);

/// The trees of the segments of an archive as they were told, to look paths up in as the archive
/// is after a segment (spec, "Resolving an import").
struct Lookup<'a> {
    infos: &'a [SegmentInfo],
    /// By segment, its entries by their directories and names (none for the root).
    by: Vec<HashMap<Named<'a>, usize>>,
    tombstones: Vec<std::collections::HashSet<Named<'a>>>,
}

impl<'a> Lookup<'a> {
    fn new(infos: &'a [SegmentInfo]) -> Self {
        let by = (infos.iter())
            .map(|s| s.tree.tree.entries.iter().enumerate().map(|(i, e)| ((e.parent, &e.name[..]), i)).collect())
            .collect();
        let tombstones = infos.iter().map(|s| s.tree.tombstones.iter().map(|(p, n)| (*p, &n[..])).collect()).collect();
        Lookup { infos, by, tombstones }
    }

    /// The content (a leaf, its output, its size) of the file at `path` as the archive is after
    /// segment `last`: none where no file is there.
    fn find(&self, last: usize, path: &[Vec<u8>]) -> Option<(usize, usize, u64)> {
        if path.is_empty() {
            return None;
        }
        'segments: for s in (0..=last.min(self.infos.len().saturating_sub(1))).rev() {
            let st = &self.infos[s].tree;
            let mut dir = None;
            for (d, name) in path.iter().enumerate() {
                if self.tombstones[s].contains(&(dir, &name[..])) {
                    return None;
                }
                let Some(&i) = self.by[s].get(&(dir, &name[..])) else { continue 'segments };
                match st.tree.entries[i].node {
                    EntryNode::File(c) if d + 1 == path.len() => return st.refs.get(c).copied(),
                    EntryNode::Dir if d + 1 < path.len() => dir = Some(i),
                    _ => return None,
                }
            }
            return None;
        }
        None
    }
}

/// A formula block's references to non-leaf blocks ([`referred`]): their ordinals among all,
/// its formula data decoded, where the list of them ends in it, and its Slice instructions.
struct Referred {
    ordinals: Vec<usize>,
    data: Vec<u8>,
    prefix: usize,
    slices: Vec<SliceAt>,
}

/// A Slice instruction, or a patch slice of a PatchSlice instruction (`patch`): of the
/// referenced item `block` (by its index in the formula's list), and where its start operand is
/// in the formula data.
struct SliceAt {
    block: usize,
    start: u64,
    len: u64,
    at: std::ops::Range<usize>,
    patch: bool,
}

/// A non-leaf block made again of the bytes still sliced ([`pack`]): its bytes, and where each
/// range kept (start, end) starts in it.
struct Packed {
    block: Vec<u8>,
    ranges: Vec<(u64, u64, u64)>,
}

impl Packed {
    /// Where a slice of `len` bytes at `start` of the block before is in this one.
    fn start(&self, start: u64, len: u64) -> u64 {
        let i = self.ranges.partition_point(|r| r.1 < start + len.max(1)).min(self.ranges.len().saturating_sub(1));
        match self.ranges.get(i) {
            Some(&(s, e, at)) if s <= start && start + len <= e => at + (start - s),
            // (an empty slice where no range is)
            _ => 0,
        }
    }
}

/// What formula block `l` refers to of the non-leaf blocks (those before `end`, its segment's);
/// none of a leaf data block.
fn referred(blocks: &super::Blocks, l: usize, end: usize) -> super::Decoded<Option<Referred>> {
    let LeafBlock::Formula { data, non_leaf, .. } = blocks.leaves[l] else { return Ok(None) };
    let (d, dict) = blocks.formulas[data];
    let d = decoded_with(d, true, true, dict.map(|i| &blocks.dictionaries[i]))?;
    let mut r = Reader { d: &d, at: 0 };
    let mut next = non_leaf;
    let mut ordinals = Vec::new();
    for delta in r.nums()? {
        let o = usize::try_from(delta).ok().and_then(|d| next.checked_add(d)).filter(|&o| o < end);
        let o =
            o.ok_or_else(|| Failure::Invalid("a formula block refers to a non-leaf block not of its segment".into()))?;
        ordinals.push(o);
        next = o + 1;
    }
    let prefix = r.at;
    let slices = slices(&d, prefix, ordinals.len())?;
    Ok(Some(Referred { ordinals, data: d, prefix, slices }))
}

/// The Slice instructions and patch slices of formula data `d`, its resources' and modules' lists from `at` on,
/// of `blocks` referenced items: the instructions' operands read (spec, "Formula data"), not
/// checked further than they have to be to be read.
fn slices(d: &[u8], at: usize, blocks: usize) -> super::Decoded<Vec<SliceAt>> {
    use super::{
        APPLY, APPLY_OLD, CHECKSUM, CONCAT, DROP, LITERAL, MODULE_BYTES, NOP, PACK, PATCH, RESOURCE_BYTES, SLICE,
        SPLIT, SWAP,
    };
    let mut r = Reader { d, at };
    r.nums()?;
    r.nums()?;
    let mut out = Vec::new();
    while r.at < d.len() {
        let op = d[r.at];
        r.at += 1;
        match op {
            NOP | DROP => {}
            LITERAL => _ = r.bytes()?,
            MODULE_BYTES | RESOURCE_BYTES => _ = (r.num()?, r.num()?),
            SWAP | CONCAT | PACK => _ = r.num()?,
            SLICE => {
                let block = r.index(blocks)?;
                let s = r.at;
                let start = r.num()?;
                let at = s..r.at;
                out.push(SliceAt { block, start, len: r.num()?, at, patch: false });
            }
            PATCH => {
                for _ in 0..r.count()? {
                    let block = r.index(blocks)?;
                    let s = r.at;
                    let start = r.num()?;
                    let at = s..r.at;
                    out.push(SliceAt { block, start, len: r.num()?, at, patch: true });
                }
                r.num()?;
            }
            APPLY | APPLY_OLD => {
                r.num()?;
                r.nums()?;
                r.bytes()?;
                r.num()?;
                if op == APPLY {
                    r.nums()?;
                }
                r.num()?;
                r.nums()?;
            }
            SPLIT => _ = r.nums()?,
            CHECKSUM if r.at + 8 <= d.len() => r.at += 8,
            _ => return Err(Failure::Invalid(format!("formula data not read at opcode {op:#04x}"))),
        }
    }
    Ok(out)
}

/// Non-leaf block `o` made again of its bytes in `sliced` (the ranges sliced of it, sorted and
/// merged here), compressed at the level of `enc` without a dictionary: none where they are all
/// of it.
fn pack(
    blocks: &super::Blocks,
    o: usize,
    sliced: &mut Vec<(u64, u64)>,
    enc: &Encoder,
    ensure: &dyn Fn(&[u8]) -> Result<()>,
) -> Result<Option<Packed>> {
    let super::NonLeaf { data, zstd, dict, .. } = blocks.non_leaf[o];
    ensure(data)?;
    let d =
        decoded_with(data, zstd, true, dict.map(|i| &blocks.dictionaries[i])).map_err(|f| Error::new(f.to_string()))?;
    sliced.retain(|r| r.0 < r.1);
    sliced.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for &(s, e) in sliced.iter() {
        match merged.last_mut() {
            Some(m) if s <= m.1 => m.1 = m.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    if merged == [(0, d.len() as u64)] {
        return Ok(None);
    }
    let mut kept = Vec::new();
    let mut ranges = Vec::with_capacity(merged.len());
    for (s, e) in merged {
        ranges.push((s, e, kept.len() as u64));
        let sliced = d.get(s as usize..e as usize);
        kept.extend_from_slice(sliced.ok_or_else(|| Error::new("a formula block slices past its block"))?);
    }
    let mut block = Vec::new();
    enc.content_block(&mut block, false, &[&kept], super::How::Usual, None)?;
    Ok(Some(Packed { block, ranges }))
}

/// Formula block of `outputs` outputs referring as `p` does, made again where the non-leaf
/// blocks kept before it are `first` and before each, `rank`, and where those it slices were
/// `packed`: none where it refers to them the same.
fn again(
    p: &Referred,
    outputs: u64,
    first: usize,
    rank: &dyn Fn(usize) -> usize,
    packed: &HashMap<usize, Packed>,
    enc: &Encoder,
) -> Result<Option<Vec<u8>>> {
    let d = &p.data;
    let mut deltas = Vec::with_capacity(p.ordinals.len());
    let mut next = first;
    for &o in &p.ordinals {
        let n = rank(o);
        deltas.push((n - next) as u64);
        next = n + 1;
    }
    // (none left out between it and those it refers to, nor of them: as it is)
    let before = Reader { d, at: 0 }.nums().map_err(|f| Error::new(f.to_string()))?;
    let moved: Vec<(&SliceAt, u64)> = (p.slices.iter())
        .filter_map(|x| packed.get(&p.ordinals[x.block]).map(|k| (x, k.start(x.start, x.len))))
        .collect();
    if before == deltas && moved.is_empty() {
        return Ok(None);
    }
    let mut data = Vec::with_capacity(d.len());
    varint::put(&mut data, deltas.len() as u64);
    deltas.iter().for_each(|&x| varint::put(&mut data, x));
    let mut from = p.prefix;
    for (x, start) in moved {
        data.extend_from_slice(&d[from..x.at.start]);
        varint::put(&mut data, start);
        from = x.at.end;
    }
    data.extend_from_slice(&d[from..]);
    let mut out = Vec::new();
    formula_block(&mut out, outputs, &always_compressed(&mut enc.cctx(), &[&data], enc.base_level(), enc.threads)?);
    Ok(Some(out))
}

/// Of tree `t` (its entries in segment `homes[k + 1]`, the root's extra in `homes[0]`), the
/// tree of segment `n`: its own entries, with the directories on the way (of no extra), and
/// their contents (each where `at` puts it).
fn segment_tree(t: &Tree, homes: &[usize], n: usize, at: &dyn Fn(usize) -> ContentAt) -> (Tree, Vec<ContentAt>) {
    let own = |k: usize| homes[k + 1] == n;
    let len = t.entries.len();
    let mut taken: Vec<bool> = (0..len).map(own).collect();
    for k in (0..len).rev() {
        if taken[k]
            && let Some(p) = t.entries[k].parent
        {
            taken[p] = true;
        }
    }
    let mut contents: Vec<ContentAt> = Vec::new();
    let mut number: HashMap<usize, usize> = HashMap::new();
    let mut content = |k: usize, contents: &mut Vec<ContentAt>| {
        *number.entry(k).or_insert_with(|| {
            contents.push(at(k));
            contents.len() - 1
        })
    };
    let mut index = vec![None; len];
    let mut entries = Vec::new();
    for k in (0..len).filter(|&k| taken[k]) {
        let e = &t.entries[k];
        let mut extra = if own(k) { e.extra.clone() } else { Extra::default() };
        extra.forks.iter_mut().for_each(|f| f.1 = content(f.1, &mut contents));
        let node = match e.node {
            EntryNode::File(c) => EntryNode::File(content(c, &mut contents)),
            ref other => other.clone(),
        };
        index[k] = Some(entries.len());
        let parent = e.parent.map(|p| index[p].expect("a directory on the way taken"));
        entries.push(Entry { parent, name: e.name.clone(), node, extra });
    }
    let mut root = if homes[0] == n { t.root.clone() } else { Extra::default() };
    root.forks.iter_mut().for_each(|f| f.1 = content(f.1, &mut contents));
    (Tree { root, entries }, contents)
}

#[cfg(test)]
mod tests {
    use super::super::tests::natives;
    use super::super::{Leaf, Segment, Value, checksum, decode_value, open};
    use super::*;
    use aqr_formula::{Formula, Node};

    fn text(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                b"abcdefgh "[(x >> 60) as usize % 9]
            })
            .collect()
    }

    /// An archive of a group of leaves over two streams (the first sliced by the first leaf
    /// alone), and a leaf data block; its files' contents.
    fn grouped() -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut f = Formula::default();
        let (a, b) = (text(1, 30_000), text(2, 30_000));
        f.push("a", a.clone());
        f.push("b", b.clone());
        let own = f.push("own", text(3, 5000));
        let outs =
            [Node::Concat(vec![Node::slice(0, 0, 1000), Node::slice(1, 0, 1000)]), Node::slice(1, 500, 2000), own];
        let want = vec![[&a[..1000], &b[..1000]].concat(), b[500..2500].to_vec(), text(3, 5000)];
        let leaves: Vec<Leaf> = outs
            .into_iter()
            .zip(&want)
            .map(|(o, w)| Leaf { outputs: vec![o], sums: vec![Some(checksum(w))] })
            .collect();
        let mut tree = Tree::default();
        tree.entries.push(Entry { parent: None, name: b"d".to_vec(), node: EntryNode::Dir, extra: Extra::default() });
        for (c, name) in ["x", "y", "z"].iter().enumerate() {
            let extra = Extra { mode: Some(0o600 + c as u32), ..Extra::default() };
            tree.entries.push(Entry {
                parent: Some(0),
                name: name.as_bytes().to_vec(),
                node: EntryNode::File(c),
                extra,
            });
        }
        let contents = [(0, 0), (1, 0), (2, 0)];
        let seg = Segment { f: &f, leaves: &leaves, tree: &tree, contents: &contents };
        (Encoder::new(Level::Zstd(3)).encode_segment(&seg).unwrap().0, want)
    }

    fn written(c: &[u8], t: &Tree) -> (Vec<u8>, Rewritten) {
        let mut out = Vec::new();
        let r = rewrite(c, t, Level::Zstd(3), 1, &mut out).unwrap();
        assert_eq!(r.len, out.len() as u64);
        (out, r)
    }

    /// Written again whole, an archive is the same, byte for byte.
    #[test]
    fn whole_the_same() {
        let (c, _) = grouped();
        let t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        let (out, r) = written(&c, &t);
        assert_eq!(out, c);
        assert_eq!((r.leaves_left, r.non_leaf_left, r.non_leaf_packed, r.formulas_made), (0, 0, 0, 0));
    }

    /// The first leaf taken away: the stream it alone slices left out, the formula block after
    /// it made again of its ordinals; the files left the same, at the paths of the tree.
    #[test]
    fn ordinals_made_again() {
        let (c, want) = grouped();
        let mut t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        let x = t.entries.iter().position(|e| e.name == b"x").unwrap();
        t.entries.remove(x);
        // (and one moved to the top, renamed)
        let y = t.entries.iter().position(|e| e.name == b"y").unwrap();
        (t.entries[y].parent, t.entries[y].name) = (None, b"w".to_vec());
        let (out, r) = written(&c, &t);
        assert_eq!((r.leaves_left, r.non_leaf_left, r.non_leaf_packed, r.formulas_made), (1, 1, 1, 1));
        assert_eq!(r.made, [0]);
        assert!(out.len() < c.len());
        let Ok(Value::Tree(got, files)) = decode_value(&out, &natives()) else { panic!() };
        let by_name = |n: &[u8]| {
            let e = got.entries.iter().find(|e| e.name == n).unwrap();
            let EntryNode::File(k) = e.node else { panic!() };
            (e.parent.map(|p| got.entries[p].name.clone()), files[k].clone(), e.extra.mode)
        };
        assert_eq!(by_name(b"w"), (None, want[1].clone(), Some(0o601)));
        assert_eq!(by_name(b"z"), (Some(b"d".to_vec()), want[2].clone(), Some(0o602)));
        assert_eq!(got.entries.len(), 3);
    }

    /// The extension keys of the entries kept, written again as they are; archive-wide ones
    /// still refused.
    #[test]
    fn extension_keys_kept() {
        let (c, _) = grouped();
        let mut t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        let y = t.entries.iter().position(|e| e.name == b"y").unwrap();
        let key: Vec<super::super::tree::Extension> =
            vec![(b"org.example.k"[..].into(), [0x82, 0x01, 0x02][..].into())];
        t.entries[y].extra.extensions = key.clone();
        let (with_key, _) = written(&c, &t);
        let x = t.entries.iter().position(|e| e.name == b"x").unwrap();
        let mut u = open(&with_key, &natives()).unwrap().tree().unwrap().clone();
        assert_eq!(u.entries[y].extra.extensions, key);
        u.entries.remove(x);
        let (out, _) = written(&with_key, &u);
        let Ok(Value::Tree(got, _)) = decode_value(&out, &natives()) else { panic!() };
        let e = got.entries.iter().find(|e| e.name == b"y").unwrap();
        assert_eq!((&e.extra.extensions, e.extra.mode), (&key, Some(0o601)));
    }

    /// Archive-wide members (`archive-comment`, `archive-label`, extension keys) of the segments merged into one
    /// segment, each the latest of its key; entries' comments and ZIP extra fields kept.
    #[test]
    fn comments_and_archive_wide_kept() {
        use super::super::tree::ArchiveExtra;
        let ext = |k: &str, v: u8| -> super::super::tree::Extension { (k.as_bytes().into(), [v][..].into()) };
        let archive = [
            ArchiveExtra {
                comment: Some(b"one"[..].into()),
                extensions: vec![ext("org.example.k", 1), ext("j", 0)],
                ..ArchiveExtra::default()
            },
            ArchiveExtra {
                label: Some(b"vol"[..].into()),
                extensions: vec![ext("org.example.k", 2)],
                ..ArchiveExtra::default()
            },
            ArchiveExtra::default(),
        ];
        let mut f = Formula::default();
        let names = ["a", "b", "c"];
        let lits: Vec<Node> = names.iter().map(|n| f.push(*n, n.repeat(500).into_bytes())).collect();
        let enc = Encoder::new(Level::Zstd(3));
        let mut w = SegmentWriter::new();
        let mut c = SegmentWriter::header().to_vec();
        for (k, a) in archive.iter().enumerate() {
            let b = w.batch(&enc, &f, &[Leaf { outputs: vec![lits[k].clone()], sums: vec![None] }]).unwrap();
            w.commit(&b);
            c.extend_from_slice(b.blocks());
            let extra = Extra {
                comment: Some(format!("file {k}").into_bytes().into()),
                zip_extras: vec![(0x7075, vec![k as u8][..].into()), (-1 - 0x7075, Vec::new().into())],
                ..Extra::default()
            };
            let entry = Entry { parent: None, name: names[k].into(), node: EntryNode::File(0), extra };
            let t = Tree { root: Extra::default(), entries: vec![entry] };
            let contents = [ContentAt { leaf: b.leaf_at[0], output: 0, size: 500 }];
            w.set_archive_extra(a.clone()).unwrap();
            match k {
                2 => c.extend_from_slice(&w.finish_as(&enc, &t, &contents, Status::Complete).unwrap().0),
                _ => c.extend_from_slice(&w.close_as(&enc, &t, &contents, Status::None).unwrap()),
            }
        }
        let merged = ArchiveExtra {
            comment: Some(b"one"[..].into()),
            label: Some(b"vol"[..].into()),
            extensions: vec![ext("org.example.k", 2), ext("j", 0)],
        };
        assert_eq!(opened(&c, false, false, None).unwrap().4, merged);
        // (the first file taken away: the segments of the others written again, the second
        // telling what the three told)
        let mut t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        t.entries.retain(|e| e.name != b"a");
        let (out, r) = written(&c, &t);
        assert_eq!(r.segments, (2, 3));
        assert_eq!(opened(&out, false, false, None).unwrap().4, merged);
        let mut infos = Vec::new();
        opened_with(&out, false, false, None, Some(&mut infos)).unwrap();
        assert_eq!((infos[0].archive.is_empty(), &infos[1].archive), (true, &merged));
        let got = open(&out, &natives()).unwrap().tree().unwrap().clone();
        for (e, k) in got.entries.iter().zip(1..) {
            assert_eq!(e.extra.comment.as_deref(), Some(format!("file {k}").as_bytes()));
            assert_eq!(e.extra.zip_extras, [(0x7075, vec![k as u8][..].into()), (-1 - 0x7075, Vec::new().into())]);
        }
    }

    /// An archive of three segments (a file each, the last of a tombstone of the first's too),
    /// the second telling a journal point, an archive comment and a label.
    fn segmented() -> Vec<u8> {
        segmented_of(20_000)
    }

    /// [`segmented`] of files of `n` bytes.
    fn segmented_of(size: usize) -> Vec<u8> {
        use super::super::tree::ArchiveExtra;
        let mut f = Formula::default();
        let names = ["a", "b", "c"];
        let lits: Vec<Node> = (names.iter().zip(9..)).map(|(n, k)| f.push(*n, text(k, size))).collect();
        let enc = Encoder::new(Level::Zstd(3));
        let mut w = SegmentWriter::new();
        let mut c = SegmentWriter::header().to_vec();
        for (k, name) in names.iter().enumerate() {
            let b = w.batch(&enc, &f, &[Leaf { outputs: vec![lits[k].clone()], sums: vec![None] }]).unwrap();
            w.commit(&b);
            c.extend_from_slice(b.blocks());
            let file = Entry {
                parent: None,
                name: name.as_bytes().to_vec(),
                node: EntryNode::File(0),
                extra: Extra::default(),
            };
            let mut entries = vec![file];
            if k == 2 {
                entries.push(Entry::tombstone(None, b"a".to_vec()));
            }
            let t = Tree { root: Extra::default(), entries };
            let contents = [ContentAt { leaf: b.leaf_at[0], output: 0, size: size as u64 }];
            if k == 1 {
                w.set_journal(vec![(1_700_000_000_000, "one".into())]).unwrap();
                let a = ArchiveExtra {
                    comment: Some(b"hi"[..].into()),
                    label: Some(b"vol"[..].into()),
                    ..ArchiveExtra::default()
                };
                w.set_archive_extra(a).unwrap();
            }
            match k {
                2 => c.extend_from_slice(&w.finish_as(&enc, &t, &contents, Status::Complete).unwrap().0),
                _ => c.extend_from_slice(&w.close_as(&enc, &t, &contents, Status::None).unwrap()),
            }
        }
        c
    }

    fn whole(c: &[u8], layers: Layers) -> (Vec<u8>, Rewritten) {
        let mut out = Vec::new();
        let r = rewrite_layered(c, &Tree::default(), Level::Zstd(3), 1, &mut out, History::Whole, layers).unwrap();
        assert_eq!(r.len, out.len() as u64);
        (out, r)
    }

    /// Written again up to a segment ([`Layers::until`]), an archive is as it was after it, as
    /// each `history` has it: whole (its segments as they were, the point of the last), the
    /// points from one on kept, or dropped (the state alone).
    #[test]
    fn until_a_segment() {
        let c = segmented();
        let nat = natives();
        let whole_a = open(&c, &nat).unwrap();
        let ends = whole_a.segment_metadata().unwrap();
        let point = whole_a.journal()[0].clone();
        assert_eq!(point.metadata, ends[1]);
        let names = |a: &[u8]| -> Vec<Vec<u8>> {
            let mut n: Vec<_> = open(a, &nat).unwrap().tree().unwrap().entries.iter().map(|e| e.name.clone()).collect();
            n.sort();
            n
        };
        let upto = |m: usize| {
            let a = super::super::open_upto(&c, &nat, m).unwrap();
            let mut n: Vec<_> = a.tree().unwrap().entries.iter().map(|e| e.name.clone()).collect();
            n.sort();
            n
        };
        // (the tree of the state, as the caller gives it: of use dropping the points alone)
        let written = |history: History, until: usize| {
            let mut out = Vec::new();
            let t = super::super::open_upto(&c, &nat, until).unwrap().tree().unwrap().clone();
            let layers = Layers { until: Some(until), ..Layers::default() };
            let r = rewrite_layered(&c, &t, Level::Zstd(3), 1, &mut out, history, layers).unwrap();
            assert_eq!(r.len, out.len() as u64);
            (out, r)
        };
        for (history, segments, points) in [
            (History::Whole, 2, 1),
            (History::Keep { from: point.metadata, since: point.time }, 2, 1),
            (History::Drop, 2, 0),
        ] {
            let (out, r) = written(history, ends[1]);
            assert_eq!(r.segments, (segments, 3), "{history:?}");
            assert_eq!(names(&out), upto(ends[1]), "{history:?}");
            assert_eq!(names(&out), [b"a".to_vec(), b"b".to_vec()]);
            assert_eq!(open(&out, &nat).unwrap().journal().len(), points, "{history:?}");
        }
        let (out, r) = written(History::Whole, ends[0]);
        assert_eq!((r.segments, names(&out)), ((1, 3), vec![b"a".to_vec()]));
        assert!(open(&out, &nat).unwrap().journal().is_empty());
        // (the first point kept after the end, or no segment ending there)
        let mut out = Vec::new();
        let keep = History::Keep { from: point.metadata, since: point.time };
        let layers = Layers { until: Some(ends[0]), ..Layers::default() };
        assert!(rewrite_layered(&c, &Tree::default(), Level::Zstd(3), 1, &mut out, keep, layers).is_err());
        let layers = Layers { until: Some(ends[0] + 1), ..Layers::default() };
        assert!(rewrite_layered(&c, &Tree::default(), Level::Zstd(3), 1, &mut out, History::Whole, layers).is_err());
    }

    /// Written again whole, an archive of several segments, a journal point and a tombstone is the
    /// same, byte for byte; with mirror blocks, mirrored, and the same again once they are left out.
    #[test]
    fn whole_as_it_is() {
        let c = segmented();
        let (out, r) = whole(&c, Layers::default());
        assert_eq!(out, c);
        assert_eq!(r.segments, (3, 3));
        let (m, _) = whole(&c, Layers { mirrors: true, size_hint: false, until: None });
        assert!(m.len() > c.len());
        let check = super::super::mirror::check(&m);
        assert!(check.mirrored(&m, false), "{check:?}");
        let Ok(Value::Tree(got, files)) = decode_value(&m, &natives()) else { panic!() };
        let Ok(Value::Tree(want, files_want)) = decode_value(&c, &natives()) else { panic!() };
        assert_eq!((got, files), (want, files_want));
        assert_eq!(open(&m, &natives()).unwrap().journal().len(), 1);
        assert_eq!(whole(&m, Layers::default()).0, c);
        // (the metadata block's mirror block before the last segment's blocks, as `-c -A` has it)
        let (_, meta) = footer_of(&m).unwrap();
        let found = check.mirrors.iter().find(|f| Some(f.target) == meta).unwrap();
        assert!(found.at < found.target, "{found:?}");
    }

    /// Of a size hint block, mirrored as in a payload, the archive sealed opens and decrypts to
    /// an archive that is the one written again, as it was.
    #[test]
    fn whole_sealed() {
        use super::super::envelope;
        let c = segmented();
        for mirrors in [false, true] {
            let mut s = envelope::Sealer::new(std::io::Cursor::new(Vec::new()), b"p", 12, mirrors).unwrap();
            let layers = Layers { mirrors, size_hint: true, until: None };
            rewrite_layered(&c, &Tree::default(), Level::Zstd(3), 1, &mut s, History::Whole, layers).unwrap();
            let sealed = s.into_inner().unwrap().into_inner();
            let d = envelope::open(&sealed).unwrap().unlock(b"p").unwrap().decrypt(1).unwrap();
            assert_eq!(super::super::mirror::check(&d).mirrored(&d, true), mirrors);
            assert_eq!(whole(&d, Layers::default()).0, c);
        }
    }

    /// Of an encrypted archive's payload decrypted as it is read, the archive written again is
    /// the one written of the payload decrypted whole: as it is, and with a file taken away (a
    /// block solid with it packed again, of its bytes decrypted as it is read).
    #[test]
    fn decrypting_as_read() {
        use super::super::envelope;
        let seal = |c: &[u8]| {
            let mut s = envelope::Sealer::new(std::io::Cursor::new(Vec::new()), b"p", 12, false).unwrap();
            let layers = Layers { mirrors: false, size_hint: true, until: None };
            rewrite_layered(c, &Tree::default(), Level::Zstd(3), 1, &mut s, History::Whole, layers).unwrap();
            s.into_inner().unwrap().into_inner()
        };
        let (g, _) = grouped();
        let mut t = open(&g, &natives()).unwrap().tree().unwrap().clone();
        t.entries.retain(|e| e.name != b"y");
        for (c, t, history) in [(segmented_of(300_000), Tree::default(), History::Whole), (g, t, History::Refuse)] {
            let sealed = seal(&c);
            assert!(history != History::Whole || sealed.len() > 4 * super::super::mirror::CHUNK as usize);
            let e = envelope::open(&sealed).unwrap();
            let u = e.unlock(b"p").unwrap();
            let plain = u.decrypt(1).unwrap();
            let mut want = Vec::new();
            rewrite_layered(&plain, &t, Level::Zstd(3), 1, &mut want, history, Layers::default()).unwrap();
            let d = e.unlock(b"p").unwrap().decrypting();
            let mut got = Vec::new();
            let r = rewrite_payload(Payload::Sealed(&d), &t, Level::Zstd(3), 1, &mut got, history, Layers::default());
            assert_eq!(r.unwrap().len, got.len() as u64);
            assert_eq!(got, want);
            // (a chunk that does not authenticate: an error)
            let mut bad = sealed.clone();
            let n = bad.len();
            bad[n / 2] ^= 1;
            let e = envelope::open(&bad).unwrap();
            let d = e.unlock(b"p").unwrap().decrypting();
            let r = rewrite_payload(
                Payload::Sealed(&d),
                &t,
                Level::Zstd(3),
                1,
                &mut Vec::new(),
                history,
                Layers::default(),
            );
            assert!(r.is_err());
        }
    }

    /// The second leaf taken away: the stream solid with the first made again of the bytes the
    /// first slices alone, about a thirtieth of it; the first leaf's slices made again into it.
    #[test]
    fn solid_packed() {
        let (c, want) = grouped();
        let mut t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        let y = t.entries.iter().position(|e| e.name == b"y").unwrap();
        t.entries.remove(y);
        let (out, r) = written(&c, &t);
        assert_eq!((r.leaves_left, r.non_leaf_left, r.non_leaf_packed, r.formulas_made), (1, 0, 1, 1));
        // (the second stream, of 30,000 bytes, down to the 1,000 the first leaf slices of it)
        assert!(c.len() - out.len() > 5000, "{} -> {}", c.len(), out.len());
        let Ok(Value::Tree(got, files)) = decode_value(&out, &natives()) else { panic!() };
        let names: Vec<&[u8]> = got.entries.iter().map(|e| &e.name[..]).collect();
        assert_eq!(names, [&b"d"[..], b"x", b"z"]);
        assert_eq!(files, [want[0].clone(), want[2].clone()]);
    }

    /// The Slice instructions of formula data are found past every other instruction, whatever its
    /// operands (an application's lists and old form, checksums), and where they are: the bytes of
    /// the start; data of a reserved opcode, a cut checksum or a block not listed is not read.
    #[test]
    fn slices_past_every_opcode() {
        use super::super::{
            APPLY, APPLY_OLD, CHECKSUM, CONCAT, DROP, LITERAL, MODULE_BYTES, NOP, PACK, PATCH, RESOURCE_BYTES, SLICE,
            SPLIT, SWAP,
        };
        let d: Vec<u8> = [
            // (a resource list and a module list, empty; then each instruction)
            &[0, 0, NOP, LITERAL, 2, b'a', b'b', MODULE_BYTES, 0, 1, RESOURCE_BYTES, 0, 2, SWAP, 1, CONCAT, 2][..],
            &[PACK, 3, PATCH, 1, 0, 4, 9, 5, DROP, SLICE, 1, 130, 1, 20],
            // an application: module, resources (two), params (three bytes), memory limit, task limits (two),
            // inputs, outputs (two)
            &[APPLY, 0, 2, 0, 1, 3, 9, 9, 9, 7, 2, 4, 5, 1, 2, 6, 8],
            // the old form (no task limits)
            &[APPLY_OLD, 0, 0, 0, 7, 1, 1, 6],
            &[SPLIT, 2, 3, 4, SLICE, 0, 0, 0],
            &[CHECKSUM, 1, 2, 3, 4, 5, 6, 7, 8, SLICE, 1, 5, 6],
        ]
        .concat();
        let got = slices(&d, 0, 2).unwrap();
        let view: Vec<(usize, u64, u64)> = got.iter().map(|s| (s.block, s.start, s.len)).collect();
        assert_eq!(view, [(0, 4, 9), (1, 130, 20), (0, 0, 0), (1, 5, 6)]);
        // (the start of the patch slice; of the first Slice, as two bytes of a varint)
        assert!(got[0].patch && !got[1].patch);
        assert_eq!(d[got[0].at.clone()], [4]);
        assert_eq!(&d[got[1].at.clone()], &[130, 1]);
        assert_eq!(d[got[3].at.clone()], [5]);
        // a block past those listed, a reserved opcode, a checksum cut short
        assert!(slices(&[0, 0, SLICE, 2, 0, 0], 0, 2).is_err());
        assert!(slices(&[0, 0, 0x7f], 0, 2).is_err());
        assert!(slices(&[0, 0, CHECKSUM, 1, 2, 3], 0, 2).is_err());
        // a literal cut short
        assert!(slices(&[0, 0, LITERAL, 9, 1], 0, 2).is_err());
    }

    /// Nothing left, and contents not of the archive, are errors.
    #[test]
    fn refused() {
        let (c, _) = grouped();
        let mut out = Vec::new();
        assert!(rewrite(&c, &Tree::default(), Level::Zstd(3), 1, &mut out).is_err());
        let mut t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        t.entries[1].node = EntryNode::File(9);
        assert!(rewrite(&c, &t, Level::Zstd(3), 1, &mut out).is_err());
    }

    /// `c` with formula block of leaf `l` changed by `edit` (its decoded data, of the same length;
    /// the block stores it as it is, and its checksum made again).
    fn damaged(c: &[u8], l: usize, edit: impl FnOnce(&mut [u8])) -> Vec<u8> {
        let nat = natives();
        let a = open(c, &nat).unwrap();
        let blocks = a.parsed().unwrap();
        let LeafBlock::Formula { data, .. } = blocks.leaves[l] else { panic!("a formula block") };
        let (d, _) = blocks.formulas[data];
        let at = d.as_ptr() as usize - c.as_ptr() as usize;
        let mut got = decoded_with(d, true, true, None).unwrap();
        // (a Zstandard block of raw bytes, after its three bytes of header and its block header)
        let start = at + d.len() - 8 - got.len();
        assert_eq!(&c[start..start + got.len()], &got[..]);
        edit(&mut got);
        let mut c = c.to_vec();
        c[start..start + got.len()].copy_from_slice(&got);
        let end = start + got.len();
        c[end..end + 8].copy_from_slice(&checksum(&got).to_le_bytes());
        c
    }

    /// A formula block of an ordinal past those of its segment, or slicing past its block (a
    /// damaged archive) is an error where an archive is written again without a file, not a panic.
    #[test]
    fn damaged_formulas() {
        let (c, _) = grouped();
        let mut t = open(&c, &natives()).unwrap().tree().unwrap().clone();
        let x = t.entries.iter().position(|e| e.name == b"x").unwrap();
        t.entries.remove(x);
        let mut out = Vec::new();
        assert!(rewrite(&c, &t, Level::Zstd(3), 1, &mut out).is_ok());
        // (the second leaf: 1 ordinal, 1 after the first stream's; slice of 500, 2000)
        let ordinal = damaged(&c, 1, |d| d[1] = 7);
        assert!(rewrite(&ordinal, &t, Level::Zstd(3), 1, &mut out).is_err());
        let slice = damaged(&c, 1, |d| d[6..10].copy_from_slice(&[0xff, 0x7f, 0xff, 0x7f]));
        assert!(rewrite(&slice, &t, Level::Zstd(3), 1, &mut out).is_err());
    }
}
