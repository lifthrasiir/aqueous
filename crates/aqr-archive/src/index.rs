//! Archives opened by what tells where their blocks are ([`super::open_indexed`]; spec, "Partial
//! access"): the footer, and the metadata blocks back from it. The blocks of the leaves taken
//! are read as they are evaluated ([`Index::blocks_for`]): each leaf block where its files tell,
//! the module, resource and dictionary blocks where the metadata block tells, and the non-leaf
//! blocks a formula block refers to by their ordinals among those after it, found by reading
//! the blocks after it one after another (their generic structure alone) as far as the last of
//! them. What a walk over the blocks finds is kept, so that the formula blocks of a parcel of
//! several, each walking over those after it, read each block once.
//!
//! Where every leaf is evaluated, or the archive is told of as a whole, its blocks are all read
//! as [`super::open`] reads them ([`Index::parsed`]), and checked to be those its metadata tells.

use crate::Runner;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use super::JournalPoint;
use super::parse::{FormulaRecord, LeafRecord, ModuleRecord, NonLeafRecord, ResourceRecord, frame_head};
use super::tree::{self, Read, Status, Tree};
use super::{
    BlockSizes, Blocks, ContentRef, Counts, DATA_POINTER, Decoded, Failure, HEADER_MAGIC, Import, LeafBlock, ModuleSrc,
    NonLeaf, Payload, Pointer, Resource, SIZE_HINT, Segmented, critical, decoded, decoded_with, defined, dict,
    formula_head, import_type, imports_of, invalid, leb, opened, parsed_dictionary, parsed_module, parsed_resource,
    pointed_size_holds, pointer_fields, shorthand_dictionary_of, tree_of,
};

/// A segment's blocks as its metadata block tells where they are.
#[derive(Clone)]
pub(super) struct SegmentIndex {
    /// Where its blocks may start, and where its metadata block is (where they end); and where
    /// the metadata block before it is (the end of the header magic less 1 where it is the first).
    start: usize,
    end: usize,
    prev: usize,
    module_at: Vec<usize>,
    resource_at: Vec<usize>,
    dictionary_at: Vec<usize>,
    /// The module, resource and dictionary blocks of the segments before it.
    first: Counts,
}

/// An archive's blocks as its metadata blocks tell where they are.
pub(super) struct Index<'c> {
    p: Payload<'c>,
    /// The threads its payload is decrypted on where it is read whole.
    threads: usize,
    /// Whether it is of all the segments (not only of those some paths were looked up in).
    whole: bool,
    /// Whether it was opened for some paths (its tree of those alone).
    of_paths: bool,
    /// Whether it is an overlay archive (of external import blocks).
    overlay: bool,
    segments: Vec<SegmentIndex>,
    /// Where each leaf block is (in their order, of all segments), and its segment.
    leaf_at: Vec<usize>,
    leaf_segment: Vec<usize>,
    /// The dictionary each leaf block's files tell (1-based in its segment, 0 none; none where
    /// only forks are at it).
    leaf_dictionary: Vec<Option<u64>>,
    /// The blocks read whole, once all of them are wanted ([`Index::parsed`]).
    parsed: OnceLock<Decoded<Blocks<'c>>>,
    /// Where it is read to ([`super::Ends`]).
    ends: super::Ends,
}

/// An import as it is not to be repeated in its segment (O25): where the segment starts, and
/// the import's external, path, offset and size.
type ImportKey = (usize, bool, Vec<Vec<u8>>, u64, u64);

/// What [`open`] makes of an archive: its index, its tree and contents, its status, its journal
/// points and the archive-wide members of the metadata blocks read.
pub(super) type Indexed<'c> =
    (Index<'c>, Option<(Tree, Vec<ContentRef>)>, Option<Status>, Vec<JournalPoint>, tree::ArchiveExtra);

/// The block of `p` at `at`, ending by `end`, by the generic structure: its type, its data and
/// where it ends (after its padding).
fn frame<'c>(p: Payload<'c>, at: usize, end: usize) -> Decoded<(u64, &'c [u8], usize)> {
    let (ty, data, next) = frame_at(p, at, end)?;
    let data = p.get(data)?;
    if critical(ty) && defined(ty) {
        super::parse::capped(ty, data)?;
    }
    Ok((ty, data, next))
}

/// [`frame`], of the block's data where it is alone (not read).
pub(super) fn frame_at(p: Payload<'_>, at: usize, end: usize) -> Decoded<(u64, std::ops::Range<usize>, usize)> {
    // (the type and the size field: 10 bytes of LEB128 and 8 at most)
    if at >= end {
        return invalid("truncated block");
    }
    let window = p.get(at..end.min(at + 18))?;
    // (relative to the block's start)
    let head = frame_head(window, 0)?;
    let (data, next) = head.extent(0, end - at)?;
    Ok((head.ty, at + data.start..at + data.end, at + next))
}

/// Of a segment of `entries`, the paths `open` (each its names in turn) looked up, their names
/// matching those of entries of their keys where `key` is given ([`super::NameKey`]): those it
/// settles taken out of `open`; and by entry (by number from the root), whether it is at one of
/// those or under one, whose extras are to be read; and whether it is of the segment's tree
/// ([`super::tree_of`]): those, and those on the way to each path (the directories above it, or
/// the entry other than a directory that settles it), which tell what the segments merged have
/// at the paths.
///
/// A path is settled, the segments looked up from the last back (spec, "Partial access"), where
/// it, or an entry above it, is there as other than a directory (a tombstone too), so that the
/// segments before it do not change what is at it; of names not their keys alone, never (the
/// segments before it may have other names of those keys).
fn wanted(entries: &tree::Entries, open: &mut Vec<&[Vec<u8>]>, key: Option<&super::NameKey>) -> (Vec<bool>, Vec<bool>) {
    let keyed = |n: &[u8]| -> Option<Vec<u8>> { key.and_then(|k| k(n)) };
    let mut by: HashMap<(usize, Cow<[u8]>), Vec<usize>> = HashMap::new();
    for (k, (dir, name, _)) in entries.iter().enumerate() {
        let n = keyed(name).map_or(Cow::Borrowed(&name[..]), Cow::Owned);
        by.entry((*dir, n)).or_default().push(k + 1);
    }
    let mut wanted = vec![false; entries.len() + 1];
    let mut kept = vec![false; entries.len() + 1];
    kept[0] = true;
    open.retain(|names| {
        let (mut dirs, mut settled, mut alone) = (vec![0], false, true);
        for (d, name) in names.iter().enumerate() {
            let n = match keyed(name) {
                Some(n) => {
                    alone = false;
                    Cow::Owned(n)
                }
                None => Cow::Borrowed(&name[..]),
            };
            let mut next = Vec::new();
            for dir in dirs {
                for &k in by.get(&(dir, n.clone())).into_iter().flatten() {
                    kept[k] = true;
                    let is_dir = matches!(entries[k - 1].2, Read::Dir);
                    if d + 1 == names.len() {
                        wanted[k] = true;
                    }
                    match is_dir {
                        true => next.push(k),
                        false => settled = true,
                    }
                }
            }
            dirs = next;
        }
        !(settled && alone)
    });
    // (each entry after its parent)
    for (k, (dir, ..)) in entries.iter().enumerate() {
        wanted[k + 1] |= *dir != 0 && wanted[*dir];
        kept[k + 1] |= wanted[k + 1];
    }
    (wanted, kept)
}

/// Archive `p` (of the footer's fields from `fields_start`, and `size_hint`) indexed by its
/// metadata blocks, the last at `metadata` (the footer's backward offset, not 0). Of `paths`
/// (each its names in turn, matched by their keys where one is given), only the segments back
/// from the last as far as each of them is settled ([`wanted`]): its tree of those paths as the
/// archive's has them, of other entries maybe not.
pub(super) fn open<'c>(
    p: Payload<'c>,
    threads: usize,
    footer: (usize, usize, Option<u64>, u64),
    paths: Option<super::Lookup<'_>>,
    ends: super::Ends,
) -> Decoded<Indexed<'c>> {
    let (paths, key) = paths.unzip();
    let key = key.flatten();
    let (fields_start, archive_end, size_hint, metadata) = footer;
    let upto = match ends {
        super::Ends::Upto(u) | super::Ends::PrefixUpto(_, u) => Some(u),
        _ => None,
    };
    if p.sealed() {
        let (ty, data, _) = frame(p, HEADER_MAGIC.len(), archive_end)?;
        let mut q = 0;
        if ty != SIZE_HINT {
            return invalid("an encrypted archive's payload without a size hint block");
        }
        if Some(leb(data, &mut q)?) != size_hint || q != data.len() {
            return invalid("bad size hint block");
        }
    }
    // the metadata blocks, from the last back to the first (as far as the paths are settled):
    // where each is and ends, and what it tells
    let mut metas = Vec::new();
    let mut open: Vec<&[Vec<u8>]> = paths.map_or_else(Vec::new, |p| p.iter().map(|n| &n[..]).collect());
    // (where the segments read start: after the metadata block before them, or the header)
    let start;
    let mut at = usize::try_from(metadata)
        .ok()
        .and_then(|b| fields_start.checked_sub(b))
        .filter(|&at| at >= HEADER_MAGIC.len())
        .ok_or_else(|| Failure::Invalid("no metadata block where the footer points".into()))?;
    // (the archive ended before its own end: from the metadata block of its last segment)
    if let Some(u) = upto {
        if u < HEADER_MAGIC.len() || u > at {
            return invalid("no metadata block where the archive is to end");
        }
        at = u;
    }
    loop {
        let (ty, data, next) = frame(p, at, archive_end)?;
        if !crate::locate::metadata(ty) {
            return invalid(match metas.is_empty() {
                true => "no metadata block where the footer points",
                false => "a metadata block not pointing to the one before it",
            });
        }
        // (a prefix ends with its last metadata block)
        if metas.is_empty() && matches!(ends, super::Ends::Prefix(_)) && next != archive_end {
            return invalid("bytes after the metadata block the archive is to end with");
        }
        // (of paths looked up, the extras of the entries at them and under them alone)
        // (and of those, the entries on the way to them alone in the tree: `wanted`)
        let mut kept = None;
        let m = tree::read_with(&decoded(data, ty & 0x04 != 0, true)?, &mut |entries| {
            paths.map(|_| {
                let (w, k) = wanted(entries, &mut open, key);
                kept = Some(k);
                w
            })
        })?;
        // (a metadata block points to one before it: 0 is itself, a loop)
        let prev = usize::try_from(m.prev).ok().filter(|&b| b > 0).and_then(|b| at.checked_sub(b));
        let settled = paths.is_some() && open.is_empty();
        metas.push((at, next, m, kept));
        match prev {
            Some(b) if b == HEADER_MAGIC.len() - 1 => {
                start = HEADER_MAGIC.len();
                break;
            }
            Some(b) if b >= HEADER_MAGIC.len() && settled => {
                let (ty, _, end) = frame_at(p, b, at)?;
                if !crate::locate::metadata(ty) {
                    return invalid("a metadata block not pointing to the one before it");
                }
                start = end;
                break;
            }
            Some(b) if b >= HEADER_MAGIC.len() => at = b,
            _ => return invalid("a first metadata block not pointing to the header"),
        }
    }
    let whole = start == HEADER_MAGIC.len();
    metas.reverse();
    // each segment's blocks, and the leaf blocks of all (in order)
    let mut segments: Vec<SegmentIndex> = Vec::with_capacity(metas.len());
    let mut leaves: Vec<(usize, usize)> = Vec::new();
    let mut first = Counts::default();
    for (k, (at, _, m, _)) in metas.iter().enumerate() {
        let start = if k == 0 { start } else { metas[k - 1].1 };
        let (s, at) = segment_index(*at, start, m, first)?;
        leaves.extend(at.into_iter().map(|b| (b, k)));
        first = s.after();
        segments.push(s);
    }
    leaves.sort_unstable();
    leaves.dedup();
    let (leaf_at, leaf_segment): (Vec<usize>, Vec<usize>) = leaves.into_iter().unzip();
    let mut leaf_dictionary = vec![None; leaf_at.len()];
    // each segment's tree, then merged (spec, "Interpreting an archive")
    let mut trees = Vec::with_capacity(metas.len());
    // (the metadata block before the first read, or the end of the header magic less 1)
    let mut prev = metas[0].0 - metas[0].2.prev as usize;
    let mut status = None;
    let mut journal = Vec::new();
    let mut archive = tree::ArchiveExtra::default();
    for (k, (at, _, m, kept)) in metas.into_iter().enumerate() {
        if k == 0 && whole && m.entries.is_empty() {
            return invalid("the first segment of no entries");
        }
        status = Some(m.status);
        journal.extend(m.journal.iter().map(|(time, label)| JournalPoint {
            metadata: at,
            time: *time,
            label: label.clone(),
        }));
        archive.merge(m.archive.clone());
        let mut leaf_of = |b: usize, dictionary: Option<u64>| -> Decoded<Option<(usize, Option<u64>)>> {
            let Ok(l) = leaf_at.binary_search(&b) else { return Ok(None) };
            if let Some(d) = dictionary {
                match leaf_dictionary[l] {
                    None => leaf_dictionary[l] = Some(d),
                    Some(e) if e != d => return invalid("files of a leaf block of other dictionaries"),
                    Some(_) => {}
                }
            }
            Ok(Some((l, None)))
        };
        trees.push(tree_of(m, at, prev, &mut leaf_of, leaf_at.len(), None, kept.as_deref())?);
        prev = at;
    }
    let tree = match trees.len() {
        1 => trees.pop().map(|t| (t.tree, t.refs)),
        _ => Some(tree::merge(trees)),
    };
    let index = Index {
        p,
        threads,
        whole,
        of_paths: paths.is_some(),
        overlay: p.get(0..HEADER_MAGIC.len())? == super::OVERLAY_HEADER_MAGIC,
        segments,
        leaf_at,
        leaf_segment,
        leaf_dictionary,
        parsed: OnceLock::new(),
        ends,
    };
    Ok((index, tree, status, journal, archive))
}

/// The segment whose metadata block `m` is at `at` (its blocks from `start`, the module, resource
/// and dictionary blocks of those before it `first`), indexed: and where its leaf blocks are
/// (those of its files and forks, maybe more than once).
fn segment_index(at: usize, start: usize, m: &tree::Metadata, first: Counts) -> Decoded<(SegmentIndex, Vec<usize>)> {
    let within = |o: u64| usize::try_from(o).ok().and_then(|o| at.checked_sub(o)).filter(|&b| b >= start);
    let places = |offsets: &[u64]| -> Decoded<Vec<usize>> {
        let at: Option<Vec<usize>> = offsets.iter().map(|&o| within(o)).collect();
        match at {
            Some(at) if at.is_sorted_by(|a, b| a < b) => Ok(at),
            _ => invalid("module, resource or dictionary offsets not those of the blocks"),
        }
    };
    let s = SegmentIndex {
        start,
        end: at,
        prev: at.wrapping_sub(m.prev as usize),
        module_at: places(&m.modules)?,
        resource_at: places(&m.resources)?,
        dictionary_at: places(&m.dictionaries)?,
        first,
    };
    let files = m.entries.iter().filter_map(|(_, _, r)| match *r {
        Read::File { offset, .. } => Some(offset),
        _ => None,
    });
    let forks = m.forks.iter().flatten().map(|(_, f)| f.0);
    let leaves = files.chain(forks).map(|o| within(o).ok_or(())).collect::<Result<Vec<_>, ()>>();
    match leaves {
        Ok(leaves) => Ok((s, leaves)),
        Err(()) => invalid("a file or a fork not at a leaf block"),
    }
}

impl SegmentIndex {
    /// The module, resource and dictionary blocks of the segments up to this one.
    fn after(&self) -> Counts {
        Counts {
            leaves: 0,
            non_leaf: 0,
            modules: self.first.modules + self.module_at.len(),
            resources: self.first.resources + self.resource_at.len(),
            dictionaries: self.first.dictionaries + self.dictionary_at.len(),
        }
    }
}

/// What [`Growing::read`] reads of a segment.
pub(super) struct SegmentRead {
    pub status: Status,
    pub journal: Vec<JournalPoint>,
    pub archive: tree::ArchiveExtra,
    pub tree: tree::SegmentTree,
}

/// The segments of an archive coming in, read one after another as each comes whole
/// ([`super::incoming::Segments`]): what [`open`] makes of them, kept, so that each metadata
/// block is read once.
#[derive(Default)]
pub(super) struct Growing {
    segments: Vec<SegmentIndex>,
    leaf_at: Vec<usize>,
    leaf_segment: Vec<usize>,
    leaf_dictionary: Vec<Option<u64>>,
    /// Where the last metadata block read is, and where it ends.
    last: Option<(usize, usize)>,
}

impl Growing {
    /// Reads the segment after those read, whose metadata block is at `at` of `p`, ending by
    /// `end`: its status, journal points and archive-wide members, and its tree alone (its contents numbered among its own, of the leaf
    /// blocks of all segments). Nothing is kept of a segment that does not read.
    pub(super) fn read(&mut self, p: Payload, at: usize, end: usize) -> Decoded<SegmentRead> {
        let (prev, start) = self.last.unwrap_or((HEADER_MAGIC.len() - 1, HEADER_MAGIC.len()));
        if at < start {
            return invalid("no metadata block where the archive is to end");
        }
        let (ty, data, next) = frame(p, at, end)?;
        if !crate::locate::metadata(ty) {
            return invalid("no metadata block where the archive is to end");
        }
        if next != end {
            return invalid("bytes after the metadata block the archive is to end with");
        }
        let m = tree::read(&decoded(data, ty & 0x04 != 0, true)?)?;
        if self.last.is_none() && m.entries.is_empty() {
            return invalid("the first segment of no entries");
        }
        let first = self.segments.last().map_or(Counts::default(), SegmentIndex::after);
        let (s, mut leaves) = segment_index(at, start, &m, first)?;
        leaves.sort_unstable();
        leaves.dedup();
        let k = self.segments.len();
        let mut leaf_at = self.leaf_at.clone();
        let mut leaf_dictionary = self.leaf_dictionary.clone();
        let from = leaf_at.len();
        leaf_at.extend_from_slice(&leaves);
        leaf_dictionary.resize(leaf_at.len(), None);
        let mut leaf_of = |b: usize, dictionary: Option<u64>| -> Decoded<Option<(usize, Option<u64>)>> {
            let Ok(l) = leaf_at[from..].binary_search(&b).map(|l| from + l) else { return Ok(None) };
            if let Some(d) = dictionary {
                match leaf_dictionary[l] {
                    None => leaf_dictionary[l] = Some(d),
                    Some(e) if e != d => return invalid("files of a leaf block of other dictionaries"),
                    Some(_) => {}
                }
            }
            Ok(Some((l, None)))
        };
        let status = m.status;
        let journal =
            (m.journal.iter()).map(|(time, label)| JournalPoint { metadata: at, time: *time, label: label.clone() });
        let (journal, archive) = (journal.collect(), m.archive.clone());
        let tree = tree_of(m, at, prev, &mut leaf_of, leaf_at.len(), None, None)?;
        self.leaf_segment.resize(leaf_at.len(), k);
        (self.leaf_at, self.leaf_dictionary) = (leaf_at, leaf_dictionary);
        self.segments.push(s);
        self.last = Some((at, end));
        Ok(SegmentRead { status, journal, archive, tree })
    }

    /// Where the last metadata block read is.
    pub(super) fn last(&self) -> Option<usize> {
        self.last.map(|l| l.0)
    }

    /// The index of `p` (the bytes of the segments read, to the end of the last's metadata
    /// block), its tree not that of the segments merged ([`Index::parsed`] refused).
    pub(super) fn index<'c>(&self, p: Payload<'c>, threads: usize) -> Index<'c> {
        Index {
            p,
            threads,
            whole: true,
            of_paths: true,
            // (an overlay archive is read whole first, never as it comes in)
            overlay: false,
            segments: self.segments.clone(),
            leaf_at: self.leaf_at.clone(),
            leaf_segment: self.leaf_segment.clone(),
            leaf_dictionary: self.leaf_dictionary.clone(),
            parsed: OnceLock::new(),
            ends: super::Ends::Prefix(self.last.map_or(0, |l| l.0)),
        }
    }
}

/// The module, resource and dictionary blocks read as the leaves taken need them, by index
/// among all: each as it decodes, or its failure.
#[derive(Default)]
struct Auxiliary<'c> {
    modules: HashMap<usize, Stored<'c, ModuleSrc>>,
    resources: HashMap<usize, Stored<'c, Resource>>,
    dictionaries: HashMap<usize, Decoded<dict::Dictionary>>,
}

/// A block decoded, and its data as stored; or its failure.
type Stored<'c, T> = Decoded<(T, &'c [u8])>;

/// A walk over the blocks of a segment from where its formula blocks end: of each walk, from
/// where it started, where it ended and the non-leaf items it went over.
type Walked = BTreeMap<usize, (usize, usize)>;

/// What [`Index::blocks_for`] reads as it goes: the segments (those read as the archive was
/// opened, then those before them that data pointer blocks point to, each the one before the
/// last, as they are read), the walks over each, the non-leaf items by where they are, and the
/// module, resource and dictionary blocks; the imports of the import blocks read.
struct Reading<'c, 'r> {
    /// What knows the dictionaries of shorthand dictionary blocks.
    runner: &'r dyn Runner,
    segments: Vec<SegmentIndex>,
    walked: Vec<Walked>,
    /// (by where their blocks are, and their places in them)
    items: BTreeMap<(usize, usize), NonLeaf<'c>>,
    aux: Auxiliary<'c>,
    imports: Vec<Import>,
    /// The imports and data pointer blocks read, by where their segments start: none repeated
    /// in a segment (O25, D37).
    imported: HashSet<ImportKey>,
    pointed: HashSet<(usize, u64, u64)>,
}

impl<'c> Index<'c> {
    /// The number of leaf blocks.
    pub(super) fn leaf_position(&self, l: usize) -> Option<usize> {
        self.leaf_at.get(l).copied()
    }

    pub(super) fn leaves_len(&self) -> usize {
        self.leaf_at.len()
    }

    /// The number of module blocks.
    pub(super) fn modules_len(&self) -> usize {
        self.segments.last().map_or(0, |s| s.first.modules + s.module_at.len())
    }

    /// The archive's blocks read whole, as [`super::open`] reads them: an invalid archive where
    /// they are not those its metadata blocks tell, of contents `refs` (of the tree, by leaf).
    pub(super) fn parsed(&self, refs: Option<&Vec<ContentRef>>, runner: &dyn Runner) -> Decoded<&Blocks<'c>> {
        let r = self.parsed.get_or_init(|| {
            // (opened for some paths, of all segments or not: its tree of those alone, not of the
            // blocks read whole; what the leaves taken alone are, `blocks_for`)
            if !self.whole || self.of_paths {
                return invalid("the archive read for some of its paths alone, not whole");
            }
            let (blocks, tree, ..) = opened(self.p.whole(self.threads)?, self.p.sealed(), false, self.ends, runner)?;
            let leaves_at = blocks.leaves.iter().map(|l| l.at).eq(self.leaf_at.iter().copied());
            if !leaves_at || tree.map(|t| t.1).as_ref() != refs {
                return invalid("leaf blocks not those the metadata blocks tell");
            }
            Ok(blocks)
        });
        r.as_ref().map_err(Clone::clone)
    }

    /// Dictionary `d` (by index among all, of segment `seg`) decoded, once.
    fn dictionary(&self, seg: &SegmentIndex, d: usize, aux: &mut Auxiliary<'c>, runner: &dyn Runner) -> Decoded<()> {
        let r = aux.dictionaries.entry(d).or_insert_with(|| {
            let at = seg.dictionary_at[d - seg.first.dictionaries];
            match frame(self.p, at, seg.end)? {
                (0x50, data, _) => shorthand_dictionary_of(data, runner),
                (ty @ 0x51..=0x57, data, _) => parsed_dictionary(ty, data),
                _ => invalid("module, resource or dictionary offsets not those of the blocks"),
            }
        });
        r.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    /// Module `m` (by index among all, of segment `s`) decoded, once.
    fn module(&self, s: usize, m: usize, aux: &mut Auxiliary<'c>) -> Decoded<()> {
        let seg = &self.segments[s];
        let r = aux.modules.entry(m).or_insert_with(|| {
            let at = seg.module_at[m - seg.first.modules];
            match frame(self.p, at, seg.end)? {
                (ty @ 0x60..=0x63, data, _) => Ok((parsed_module(ty, data)?, data)),
                _ => invalid("module, resource or dictionary offsets not those of the blocks"),
            }
        });
        r.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    /// Resource `r` (by index among all, of segment `s`) decoded, once.
    fn resource(&self, s: usize, r: usize, aux: &mut Auxiliary<'c>) -> Decoded<()> {
        let seg = &self.segments[s];
        let d = aux.resources.entry(r).or_insert_with(|| {
            let at = seg.resource_at[r - seg.first.resources];
            match frame(self.p, at, seg.end)? {
                (0x64..=0x67, data, _) => Ok((parsed_resource(data)?, data)),
                _ => invalid("module, resource or dictionary offsets not those of the blocks"),
            }
        });
        d.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    /// The data of a block of segment `seg` at `at` past its dictionary index where it has one
    /// (`has`), and its dictionary (decoded), by index among all: one of those of the segment
    /// before `at`.
    fn dictionary_of(
        &self,
        seg: &SegmentIndex,
        at: usize,
        d: &'c [u8],
        has: bool,
        aux: &mut Auxiliary<'c>,
        runner: &dyn Runner,
    ) -> Decoded<(&'c [u8], Option<usize>)> {
        let first = seg.first.dictionaries;
        let before = first + seg.dictionary_at.partition_point(|&d| d < at);
        let (d, dict) = super::dictionary_of(d, has, first, before)?;
        if let Some(i) = dict {
            self.dictionary(seg, i, aux, runner)?;
        }
        Ok((d, dict))
    }

    /// The segment (by index in `r.segments`) `back` + 1 segments before segment `s`: of those
    /// before the ones read as the archive was opened, read (each one's metadata block, as far
    /// back as it is), their dictionaries numbered after all the others.
    fn segment_back(&self, s: usize, back: u64, r: &mut Reading<'c, '_>) -> Decoded<usize> {
        let n = self.segments.len();
        let missing = || Failure::Invalid("a data pointer block to an item not there".into());
        let not_before = || Failure::Invalid("a metadata block not pointing to the one before it".into());
        // (by place: the segments read in their order from 0, those before them -1, -2, ...)
        let place = if s < n { s as i128 } else { -((s - n) as i128) - 1 };
        let t = place - 1 - i128::from(back);
        if t >= 0 {
            return Ok(t as usize);
        }
        let k = usize::try_from(-t - 1).map_err(|_| missing())?;
        while r.segments.len() - n <= k {
            // (the first of those read, or the one before them read last)
            let after = if r.segments.len() == n { &r.segments[0] } else { r.segments.last().expect("read") };
            let at = after.prev;
            if at < HEADER_MAGIC.len() {
                return Err(missing());
            }
            let (ty, data, end) = frame(self.p, at, after.start)?;
            if !crate::locate::metadata(ty) || end != after.start {
                return Err(not_before());
            }
            let m = tree::read(&decoded(data, ty & 0x04 != 0, true)?)?;
            let prev = usize::try_from(m.prev)
                .ok()
                .filter(|&b| b > 0)
                .and_then(|b| at.checked_sub(b))
                .filter(|&b| b >= HEADER_MAGIC.len() - 1)
                .ok_or_else(not_before)?;
            let start = match prev {
                b if b == HEADER_MAGIC.len() - 1 => HEADER_MAGIC.len(),
                b => match frame_at(self.p, b, at)? {
                    (ty, _, end) if crate::locate::metadata(ty) => end,
                    _ => return Err(not_before()),
                },
            };
            let dictionary_at: Option<Vec<usize>> = (m.dictionaries.iter())
                .map(|&o| usize::try_from(o).ok().and_then(|o| at.checked_sub(o)).filter(|&b| b >= start))
                .collect();
            let dictionary_at = dictionary_at.filter(|d| d.is_sorted_by(|a, b| a < b)).ok_or_else(|| {
                Failure::Invalid("module, resource or dictionary offsets not those of the blocks".into())
            })?;
            let dictionaries = r.segments.iter().map(|s| s.first.dictionaries + s.dictionary_at.len()).max();
            let first = Counts { dictionaries: dictionaries.unwrap_or(0), ..Counts::default() };
            r.segments.push(SegmentIndex {
                start,
                end: at,
                prev,
                module_at: Vec::new(),
                resource_at: Vec::new(),
                dictionary_at,
                first,
            });
            r.walked.push(Walked::new());
        }
        Ok(n + k)
    }

    /// Walks the blocks of segment `s` (of `r.segments`) from `from` (where a formula block ends,
    /// or where the segment starts) over `need` non-leaf items, putting them in `r.items` by where
    /// their blocks are; along walks before (`r.walked`), which it takes into its own. A data
    /// pointer block is resolved as it is walked over: the segment it points to walked from its
    /// start as far as the item it points to.
    fn walk(&self, s: usize, from: usize, need: usize, r: &mut Reading<'c, '_>) -> Decoded<()> {
        let end = r.segments[s].end;
        let (mut at, mut n) = (from, 0);
        while n < need {
            if let Some((to, k)) = r.walked[s].remove(&at) {
                (at, n) = (to, n + k);
                continue;
            }
            if at >= end {
                return invalid("a referenced block that does not exist");
            }
            let (ty, data, next) = frame(self.p, at, end)?;
            match ty {
                0x40..=0x4b => {
                    let seg = r.segments[s].clone();
                    let (data, dict) = self.dictionary_of(&seg, at, data, ty & 0x08 != 0, &mut r.aux, r.runner)?;
                    r.items.insert((at, 0), NonLeaf::data(data, ty & 0x0c != 0, dict));
                    n += 1;
                }
                _ if let Some(external) = import_type(ty) => {
                    let prev = r.segments[s].prev;
                    let prior = (prev >= HEADER_MAGIC.len()).then_some(prev);
                    let imports = imports_of(&decoded(data, true, true)?, external, self.overlay, prior)?;
                    for (k, i) in imports.into_iter().enumerate() {
                        if !r.imported.insert((r.segments[s].start, i.external, i.path.clone(), i.offset, i.size)) {
                            return invalid("a range imported twice in a segment");
                        }
                        r.items.insert((at, k), NonLeaf::import(r.imports.len()));
                        r.imports.push(i);
                        n += 1;
                    }
                }
                DATA_POINTER => {
                    let (back, ordinal, size, sum) = pointer_fields(data)?;
                    if !r.pointed.insert((r.segments[s].start, back, ordinal)) {
                        return invalid("two data pointer blocks of a segment to the same item");
                    }
                    let missing = || Failure::Invalid("a data pointer block to an item not there".into());
                    let t = self.segment_back(s, back, r)?;
                    let want = usize::try_from(ordinal).ok().and_then(|o| o.checked_add(1)).ok_or_else(missing)?;
                    let (start, t_end) = (r.segments[t].start, r.segments[t].end);
                    self.walk(t, start, want, r).map_err(|e| match e {
                        Failure::Invalid(m) if m == "a referenced block that does not exist" => missing(),
                        e => e,
                    })?;
                    let target = *r.items.range((start, 0)..(t_end, 0)).nth(want - 1).expect("walked over").1;
                    if target.pointer.is_some() {
                        return invalid("a data pointer block to another data pointer block");
                    }
                    if target.import.is_some() {
                        return invalid("a data pointer block to an import");
                    }
                    pointed_size_holds(&target, size)?;
                    let p = Pointer { segment: s, back, ordinal, size, sum };
                    r.items.insert((at, 0), NonLeaf { pointer: Some(p), ..target });
                    n += 1;
                }
                _ if critical(ty) && !defined(ty) => {
                    return Err(Failure::Unsupported(format!("a block of an undefined critical type {ty:#x}")));
                }
                // spacer, leaf and auxiliary blocks, mirror blocks and undefined non-critical blocks
                // (and the size hint block of a payload, where a segment's walk starts)
                0x00..=0x03 | 0x20..=0x37 | 0x50..=0x57 | 0x60..=0x67 | 0x70..=0x77 => {}
                SIZE_HINT if at == HEADER_MAGIC.len() => {}
                _ if !critical(ty) => {}
                0x10..=0x17 => return invalid("a metadata block within a segment"),
                _ => return invalid(format!("bad block of type {ty:#x}")),
            }
            at = next;
        }
        r.walked[s].insert(from, (at, n));
        Ok(())
    }

    /// Leaf `l` read: its block, and where it is a formula block, the blocks it refers to (the
    /// non-leaf blocks into `items`); and where its non-leaf items start, of a formula block.
    #[allow(clippy::type_complexity)]
    fn leaf(
        &self,
        l: usize,
        r: &mut Reading<'c, '_>,
        formulas: &mut Vec<FormulaRecord<'c>>,
    ) -> Decoded<(LeafBlock<'c>, Option<usize>)> {
        let (at, s) = (self.leaf_at[l], self.leaf_segment[l]);
        let seg = &self.segments[s];
        let (ty, data, next) = frame(self.p, at, seg.end)?;
        // (its dictionary, as its files tell)
        let told = |dict: Option<usize>| {
            let own = dict.map_or(0, |d| (d - seg.first.dictionaries) as u64 + 1);
            match self.leaf_dictionary[l] {
                Some(d) if d != own => invalid("a file's dictionary not that of its leaf block"),
                _ => Ok(()),
            }
        };
        match ty {
            0x20..=0x37 => {
                let (data, dict) = self.dictionary_of(seg, at, data, ty & 0x10 != 0, &mut r.aux, r.runner)?;
                told(dict)?;
                Ok((LeafBlock::Stored(data, ty & 0x18 != 0, ty & 0x04 != 0, dict), None))
            }
            0x70..=0x77 => {
                let (data, dict) = self.dictionary_of(seg, at, data, ty & 0x04 != 0, &mut r.aux, r.runner)?;
                told(dict)?;
                let (outputs, data) = formula_head(data)?;
                // the lists of what it refers to, before its instructions
                let d = {
                    let dictionary = match dict {
                        Some(i) => Some(r.aux.dictionaries[&i].as_ref().expect("decoded")),
                        None => None,
                    };
                    decoded_with(data, true, true, dictionary)?
                };
                let mut fr = super::Reader { d: &d, at: 0 };
                let deltas = fr.nums()?;
                let (res, mods) = (fr.nums()?, fr.nums()?);
                let need = deltas.iter().try_fold(0u64, |n, &d| n.checked_add(d)?.checked_add(1));
                let need = need.and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
                let modules = seg.module_at.partition_point(|&m| m < at);
                let resources = seg.resource_at.partition_point(|&r| r < at);
                // (those out of range left to be told of as the formula block is read)
                for &m in mods.iter().filter(|&&m| m < modules as u64) {
                    self.module(s, seg.first.modules + m as usize, &mut r.aux)?;
                }
                for &k in res.iter().filter(|&&k| k < resources as u64) {
                    self.resource(s, seg.first.resources + k as usize, &mut r.aux)?;
                }
                self.walk(s, next, need, r)?;
                formulas.push(FormulaRecord { data, dictionary: dict, decoded: Some(d) });
                let leaf = LeafBlock::Formula {
                    outputs,
                    data: formulas.len() - 1,
                    modules: seg.first.modules + modules,
                    resources: seg.first.resources + resources,
                    // (where its non-leaf items start, made an index once all are found)
                    non_leaf: 0,
                    segment: s,
                };
                Ok((leaf, Some(next)))
            }
            _ => invalid("a file or a fork not at a leaf block"),
        }
    }

    /// The blocks of leaves `picked` (by index, in their order) read, as [`Blocks`] of all the
    /// leaves (the others not read) and of the module, resource, dictionary and non-leaf blocks
    /// that those refer to (the others empty); a leaf whose blocks do not read is its failure.
    pub(super) fn blocks_for(&self, picked: &[usize], runner: &dyn Runner) -> Blocks<'c> {
        let mut leaves: Vec<LeafBlock<'c>> = (0..self.leaf_at.len()).map(|_| LeafBlock::Unread).collect();
        let mut r = Reading {
            runner,
            segments: self.segments.clone(),
            walked: (0..self.segments.len()).map(|_| Walked::new()).collect(),
            items: BTreeMap::new(),
            aux: Auxiliary::default(),
            imports: Vec::new(),
            imported: HashSet::new(),
            pointed: HashSet::new(),
        };
        let mut formulas = Vec::new();
        let mut firsts = Vec::new();
        // (the last first: a formula block's walk takes those of the formula blocks after it)
        for &l in picked.iter().rev() {
            leaves[l] = match self.leaf(l, &mut r, &mut formulas) {
                Ok((leaf, first)) => {
                    firsts.extend(first.map(|f| (l, f)));
                    leaf
                }
                Err(e) => LeafBlock::Bad(e),
            };
        }
        let Reading { segments: read, items, mut aux, imports, .. } = r;
        let non_leaf_at: Vec<usize> = items.keys().map(|k| k.0).collect();
        for (l, f) in firsts {
            if let LeafBlock::Formula { non_leaf, .. } = &mut leaves[l] {
                *non_leaf = non_leaf_at.partition_point(|&b| b < f);
            }
        }
        let segments = self
            .segments
            .iter()
            .map(|s| {
                let counts = |non_leaf, modules, resources, dictionaries| Counts {
                    leaves: 0,
                    non_leaf,
                    modules,
                    resources,
                    dictionaries,
                };
                let first = counts(
                    non_leaf_at.partition_point(|&b| b < s.start),
                    s.first.modules,
                    s.first.resources,
                    s.first.dictionaries,
                );
                let end = counts(
                    non_leaf_at.partition_point(|&b| b < s.end),
                    s.first.modules + s.module_at.len(),
                    s.first.resources + s.resource_at.len(),
                    s.first.dictionaries + s.dictionary_at.len(),
                );
                Segmented { first, end, metadata: None }
            })
            .collect();
        // (the dictionaries of the segments before those read numbered after the others')
        let last = self.segments.last().map_or(Counts::default(), |s| Counts {
            modules: s.first.modules + s.module_at.len(),
            resources: s.first.resources + s.resource_at.len(),
            dictionaries: read.iter().map(|s| s.first.dictionaries + s.dictionary_at.len()).max().unwrap_or(0),
            ..Counts::default()
        });
        let at_of = |f: fn(&SegmentIndex) -> &Vec<usize>| self.segments.iter().flat_map(f).copied().collect::<Vec<_>>();
        let (module_at, resource_at, dictionary_at) =
            (at_of(|s| &s.module_at), at_of(|s| &s.resource_at), at_of(|s| &s.dictionary_at));
        let mut modules = Vec::with_capacity(last.modules);
        for (m, &at) in module_at[..last.modules].iter().enumerate() {
            let (src, data) = match aux.modules.remove(&m) {
                Some(Ok((w, d))) => (w, d),
                _ => (ModuleSrc::Wasm(Vec::new()), &[][..]),
            };
            modules.push(ModuleRecord { src, at, data });
        }
        let mut resources = Vec::new();
        for (r, &at) in resource_at[..last.resources].iter().enumerate() {
            let (resource, data) = match aux.resources.remove(&r) {
                Some(Ok((r, d))) => (r, d),
                _ => (Resource::new(Vec::new()), &[][..]),
            };
            resources.push(ResourceRecord { resource, at, data });
        }
        let dictionaries = (0..last.dictionaries)
            .map(|d| match aux.dictionaries.remove(&d) {
                Some(Ok(d)) => d,
                _ => dict::Dictionary::Raw(Vec::new()),
            })
            .collect();
        Blocks {
            leaves: (leaves.into_iter().zip(&self.leaf_at))
                .map(|(block, &at)| LeafRecord { block, at, dictionary: None })
                .collect(),
            segments,
            formulas,
            non_leaf: items.into_iter().map(|(k, item)| NonLeafRecord { item, at: k.0 }).collect(),
            imports,
            modules,
            resources,
            dictionaries,
            dictionary_at,
            sizes: BlockSizes::default(),
        }
    }
}
