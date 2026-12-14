//! Archives of several files ([`compress_tree`]; spec, "Archive model"): the files of a
//! [`Tree`] are recompressed as the entries of a ZIP archive are, each by its kind by its name
//! ([`kind_by_name`]) and up to [`Options::depth`] formats deep from the file, the PNG files
//! alike among them coded as sets; each file's formula is then a leaf of a segment of the
//! archive, closed after the batch that makes it [`Options::segment`] bytes long
//! ([`Writer::close`]). The files are made at once, on up to [`Options::threads`] threads (the formulas of
//! those of pure formats beforehand, as contents are; then each file in a context of its own).
//!
//! The files are taken in batches of about [`Options::batch`] bytes, in their order (by
//! extension, then by name; PE and ELF files by likeness, from where the first is, [`lay_alike`]):
//! each batch read ([`Source`]), made, laid out, checked and written in their order, a batch
//! made while the ones before it still are ([`AHEAD`], [`AHEAD_MID`]), so that what is held at
//! once is a few batches', whatever the files' (but for a batch larger than that, made alone). Files of
//! the same content as one before are stored once. Files that may hold each other (a file and
//! a ZIP archive or gzip file of it, a file and the start of it) are put in one batch
//! ([`together`]), where what their streams share is stored once ([`Formula::share_slices`]):
//! the recompressors take what the batch holds as costing nothing ([`Held`]).
//!
//! A file is to be read without the others, so what files share is bounded: a set of PNG files
//! takes at most [`Options::set_bytes`] bytes of them (as it is decoded whole for any of them),
//! and the streams of a class and kind of the files of a batch are put one after another,
//! solid, in non-leaf blocks of at most [`Options::block`] bytes, but those that do not compress
//! ([`aqr_archive::Encoder::compresses`]).
//!
//! With [`Options::verify`], each batch is decoded alone ([`aqr_archive::Batch::standalone`],
//! the applications' outputs taken from those evaluated beforehand, as [`crate::compress`]
//! does) and its files compared with the input: those not given back (all of the batch's where
//! it does not decode) are made again kept raw.
//!
//! Below level 2, where nothing is recompressed ([`Options::recompresses`]), a batch is made by
//! [`analyze_plain`]: its files as they are, its streams compressed as it is made rather than
//! as it is written, nothing verified, several batches made at once ([`plain_helpers`],
//! [`PLAIN_AHEAD`]). The rest, the writing of segments, commits, stops and mirror blocks, is
//! the same.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::ops::Range;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex};

use aqr_archive::{Batch, ContentAt, Entry, EntryNode, Extra, Leaf, Level, Placed, SegmentWriter, Tree};
use aqr_decompress::Native;
use aqr_formula::probe::{self, Held};
use aqr_formula::{Bytes, Formula, Kind, Module, Node};

use crate::progress::{Event, Files, Note, Notes, Tracker};
use crate::{Cx, Once, Options, bundle, detect, kind_by_name, nested, place_all, sets, verify};

mod analyze;
mod pipe;
mod together;
mod writer;

use analyze::*;
use pipe::*;
use together::*;
pub(crate) use together::{SLICE_MIN, member_spans, stream_sums};
use writer::*;

aqr_common::zopt_namespace!("together", "contents that hold each other, kept in one batch (aqr-compress)");

aqr_common::zopt! {
    /// Whether the files recompressed that archive in as many bytes as they are, or more, are
    /// made again kept as they are ([`Writer::put`]).
    static KEPT_LARGER: Opt<bool> = Opt::flag("kept-larger", true, "make again kept as they are the files recompressed no smaller");
}

aqr_common::zopt! {
    /// Streams shorter than this are put together with those of their class and kind without
    /// telling whether they compress.
    static MERGE_PROBE: Opt<usize> =
        Opt::size("merge-probe", 4 << 10, "streams shorter are merged into their class without a compression test");
    /// Whether a stream that does not compress alone is tried after its kin ([`kin`]).
    static KIN_TRIAL: Opt<bool> = Opt::flag("kin:trial", true, "try streams that do not compress alone after others of their class");
}

/// A file's content to archive: its data, and a name telling its kind ([`kind_by_name`]).
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
}

/// Where the contents of the files to archive come from, read as their batch is made.
pub trait Source: Sync {
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A name telling the kind of content `c` ([`kind_by_name`]), and its order.
    fn name(&self, c: usize) -> &[u8];

    /// The kind of content `c`: by its name ([`kind_by_name`]), or of the hints its attributes
    /// give ([`crate::Hints::kind`]).
    fn kind(&self, c: usize) -> Kind {
        kind_by_name(self.name(c))
    }

    /// Bytes of content `c`, as it is to be read (for the batches: it may be read otherwise).
    fn size(&self, c: usize) -> u64;

    /// The bytes of content `c`, best shared rather than copied (a file mapped into memory,
    /// [`Bytes::shared`]): they are held as long as its batch is made.
    fn read(&self, c: usize) -> io::Result<Bytes>;

    /// Bytes `range` of content `c` (those within it), for a look at its start or its end.
    fn read_range(&self, c: usize, range: Range<u64>) -> io::Result<Vec<u8>> {
        let d = self.read(c)?;
        let end = (range.end as usize).min(d.len());
        Ok(d[(range.start as usize).min(end)..end].to_vec())
    }

    /// Fails where content `c` may not have been read as it is: where it changed while read
    /// (a file cut short while mapped, [`crate::mapped::Mapper::cut`]). Asked of the contents
    /// of each batch before it is written, those of the same content as others among them.
    fn intact(&self, c: usize) -> io::Result<()> {
        let _ = c;
        Ok(())
    }

    /// Content `c` written (its batch's): what is held of it may be let go of. Its bytes may still
    /// be read again (a content of the same in a later segment).
    fn done(&self, c: usize) {
        let _ = c;
    }

    /// The file of the archive appended to that content `c` is, imported whole rather than read
    /// and archived again ([`aqr_archive::SegmentWriter::imports`]): its path there as the archive
    /// is before the segments written, and what tells its bytes. None for a content to read. The
    /// imports are written first, in the first segment written; whoever tells them vouches for
    /// them (an import of a path not there, or of other bytes, fails as the archive is read). A
    /// content imported is of an entry of no other content (no forks).
    fn imported(&self, c: usize) -> Option<aqr_archive::Imported> {
        let _ = c;
        None
    }

    /// The file that content `c` continues (spec, "Continuing a file";
    /// [`aqr_archive::SegmentWriter::continued`]): its bytes (as they are read) follow those of the
    /// file at the path of the import, in the archive as it is before the segments written. None
    /// for a content of its own. Written first, after the imports, in the first segment written,
    /// as they are, in data blocks of their own (not recompressed); whoever tells them vouches
    /// for them, as for the imports. A content continuing a file is of an entry of no other
    /// content.
    fn continued(&self, c: usize) -> Option<aqr_archive::Continued> {
        let _ = c;
        None
    }

    /// What the earlier version of content `c` in the archive appended to is made of, where it
    /// is to be patched against ([`crate::delta`]): the ranges of the blocks of that archive
    /// ([`aqr_archive::Archive::content_sources`]), which [`Source::earlier_block`] reads, and
    /// which the segments written point to, counted back from the archive's segments
    /// ([`Appending::segments`]); empty where none of it is of such blocks (a leaf data block's
    /// content, which no data pointer block points to). None for a content of no earlier version.
    fn earlier(&self, c: usize) -> Option<Vec<aqr_archive::Sourced>> {
        let _ = c;
        None
    }

    /// The content of the block of item `item` of the archive appended to
    /// ([`aqr_archive::Sourced::item`], of [`Source::earlier`]).
    fn earlier_block(&self, item: usize) -> Option<Bytes> {
        let _ = item;
        None
    }
}

/// The earlier versions of a [`Source`]'s contents ([`crate::delta::Earlier`]).
pub(crate) struct EarlierOf<'a, S: ?Sized>(pub(crate) &'a S);

impl<S: Source + ?Sized> crate::delta::Earlier for EarlierOf<'_, S> {
    fn sources(&self, c: usize) -> Option<Vec<aqr_archive::Sourced>> {
        self.0.earlier(c)
    }

    fn block(&self, item: usize) -> Option<Bytes> {
        self.0.earlier_block(item)
    }
}

impl Source for [Input<'_>] {
    fn len(&self) -> usize {
        <[Input]>::len(self)
    }

    fn name(&self, c: usize) -> &[u8] {
        self[c].name
    }

    fn size(&self, c: usize) -> u64 {
        self[c].data.len() as u64
    }

    fn read(&self, c: usize) -> io::Result<Bytes> {
        Ok(self[c].data.to_vec().into())
    }

    fn read_range(&self, c: usize, range: Range<u64>) -> io::Result<Vec<u8>> {
        let d = self[c].data;
        let end = (range.end as usize).min(d.len());
        Ok(d[(range.start as usize).min(end)..end].to_vec())
    }
}

/// Where an archive of several files is written ([`compress_tree_into`]).
pub trait Output: Write {
    /// Where the archive starts in the file written (its header magic): where its footers are
    /// placed by ([`aqr_archive::crossing`]).
    fn base(&self) -> u64 {
        0
    }

    /// Whether what is written can be made durable ([`Output::sync`]) and written over
    /// ([`Output::patch`]): the archive is then committed as it is written, at each segment
    /// closed (spec, "Appending to an archive"), but with mirror blocks or a size hint block.
    fn commits(&self) -> bool {
        false
    }

    /// Whether the archive is committed once, as it ends, where it [commits](Output::commits):
    /// whole or not at all, the segments before closed without a footer (the archive appended to
    /// left as it was until then).
    fn commits_once(&self) -> bool {
        false
    }

    /// Makes what was written durable.
    fn sync(&mut self) -> io::Result<()> {
        self.flush()
    }

    /// Writes `bytes` over those written at `at` (from where the archive starts).
    fn patch(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        let _ = (at, bytes);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// Ends what is written, once the archive is: what is held back written (the last chunk of
    /// an encryption).
    fn end(&mut self) -> io::Result<()> {
        self.flush()
    }
}

/// An output that only writes: an archive not committed as it is written.
pub struct Plain<'a>(pub &'a mut dyn Write);

impl Write for Plain<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Output for Plain<'_> {}

/// An archive in memory, committed as it is written.
impl Output for Vec<u8> {
    fn commits(&self) -> bool {
        true
    }

    fn patch(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        let at = usize::try_from(at).ok().filter(|&a| a + bytes.len() <= self.len());
        let at = at.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        self[at..at + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

/// An archive of several files, and what became of them.
pub struct Archived {
    pub archive: Vec<u8>,
    pub report: Report,
}

/// What became of the files of an archive.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// By content.
    pub files: Vec<FileReport>,
    /// The non-leaf blocks that several files slice.
    pub solid: Vec<Solid>,
    /// The contents coded against each other, a set each.
    pub sets: Vec<Vec<usize>>,
    /// Bytes of the archive but for the files': its header and footer, the module, resource,
    /// dictionary, metadata and mirror blocks.
    pub overhead: usize,
    /// Bytes of the mirror blocks ([`Options::mirrors`]; and of the spacer blocks beside them,
    /// and of the footer as its offsets grew).
    pub mirrors: usize,
    /// Bytes of the recovery blocks ([`Options::recovery`]).
    pub recovery: usize,
    /// The contents kept raw because the archive did not give them back.
    pub unverified: Vec<usize>,
    /// Bytes of the archive, and of the contents read.
    pub len: usize,
    pub read: u64,
    /// Where the archive was stopped before it was whole ([`Stop`]): what it left out.
    pub stopped: Option<Stopped>,
    /// How many formulas that lost to their data by little were kept beside it to be chosen
    /// with the batch (`Node::Either`), how many of them were chosen, and the bytes they
    /// archived in alone.
    pub alternatives: (usize, usize, usize),
    /// What was patched against the earlier versions of the files ([`crate::delta`]).
    pub delta: crate::delta::Patched,
}

/// An archive to append to ([`compress_tree_into`]; spec, "Appending to an archive"), as written
/// to the output already: where its footer is and its last metadata block (from its header
/// magic: [`aqr_archive::footer_of`]), and the least archive-wide link group it takes (negative; 0 where
/// none), the groups of the segments appended taken below it. Its footer is made a spacer block
/// by the first commit where `kill`; else the segments are written over it (from where it
/// starts: the output cut there already), as where it crosses a sector of the file
/// ([`aqr_archive::crossing`]). `segments`: how many segments it has, which the data pointer
/// blocks of those appended count back to ([`Source::earlier`]).
#[derive(Debug, Clone)]
pub struct Appending {
    pub footer: Range<usize>,
    pub metadata: usize,
    pub link_groups: i128,
    pub kill: bool,
    pub segments: usize,
}

/// What an archive stopped left out ([`Report::stopped`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    /// Files (each hard link) and bytes of the contents not archived.
    pub files: u64,
    pub bytes: u64,
    /// Whether the archive holds anything: none where nothing was written before the stop.
    pub kept: bool,
}

/// A request to stop an archive being written ([`compress_tree_into`]), looked at as it is
/// written: the archive is then ended as it is, of the files written, and `ended` told of it
/// (spec, "`segment-status`": what it left out). `ended` may end the process rather than wait
/// for the work under way to be let go.
pub struct Stop<'a> {
    pub requested: &'a AtomicBool,
    pub ended: &'a (dyn Fn(&Report) + Sync),
}

impl Stop<'_> {
    pub(crate) fn is_requested(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The archive stopped and ended ([`Writer::stopped`]), as an error passed up to where it is
/// made the outcome.
#[derive(Debug)]
struct Ended(Report);

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("stopped")
    }
}

impl std::error::Error for Ended {}

/// Whether `e` is the archive stopped and ended ([`Ended`]).
fn is_ended(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Ended>())
}

#[derive(Debug, Clone, Default)]
pub struct FileReport {
    /// The format the data starts like ([`detect`]).
    pub format: Option<&'static str>,
    /// The modules its formula applies, in order (none: kept as it is).
    pub modules: Vec<Module>,
    /// Bytes of the archive that are the file's: its leaf block, and the part of the non-leaf
    /// blocks it slices by the bytes it slices of them (and of a set, by the sizes of its
    /// outputs). None for a file of the same content as another.
    pub archived: f64,
    /// `archived` by what holds the bytes, largest first ([`ClassBytes`]).
    pub classes: Vec<ClassBytes>,
    /// The content it is the same as, stored once.
    pub same_as: Option<usize>,
    /// Whether it was imported from the archive appended to ([`Source::imported`]).
    pub imported: bool,
    /// Bytes of the content (as archived: R where it is [`crate::lossy::Rewrite::Made`]).
    pub len: u64,
    /// What became of it, where a rewriter of [`Options::lossy`] took it.
    pub lossy: Option<crate::lossy::Rewrite>,
}

/// Bytes of the archive that are a file's ([`FileReport::archived`]) held by the streams of a
/// class: the blocks of the streams it slices, and of its leaf data block, by the bytes it slices
/// of them as [`FileReport::archived`] is; its formula block (the literals of the small streams
/// in it with it) as the class [`ClassBytes::FORMULA`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClassBytes {
    /// The streams' [`aqr_formula::Stream::class`].
    pub class: String,
    pub archived: f64,
}

impl ClassBytes {
    /// The class of a leaf's formula block.
    pub const FORMULA: &str = "(formula)";
}

/// A non-leaf block that several files slice.
#[derive(Debug, Clone)]
pub struct Solid {
    pub class: String,
    pub kind: Kind,
    pub len: usize,
    pub archived: usize,
    /// The contents that slice it, in order.
    pub contents: Vec<usize>,
}

/// The archive of `tree`, whose files are of `contents` (by [`EntryNode::File`]), with what
/// became of them. Panics on a tree that is not one the spec allows.
///
/// [`EntryNode::File`]: aqr_archive::EntryNode::File
pub fn compress_tree(tree: &Tree, contents: &[Input], opt: &Options) -> Archived {
    let mut archive = Vec::new();
    let report = compress_tree_to(tree, contents, opt, &mut archive, &|_| {}).expect("no failure but of the tree");
    Archived { archive, report }
}

/// The archive of `tree`, whose files are of the contents of `src`, written to `out` as it is
/// made, with what became of the files; telling `tell` how far it is ([`Event`]). Fails where a
/// content cannot be read or the archive written, and on a tree the spec does not allow.
pub fn compress_tree_to<S: Source + ?Sized>(
    tree: &Tree,
    src: &S,
    opt: &Options,
    out: &mut dyn Write,
    tell: &(dyn Fn(Event) + Sync),
) -> io::Result<Report> {
    compress_tree_into(tree, src, opt, &mut Plain(out), None, None, tell)
}

/// [`compress_tree_to`], written to `out`: committed as it is written where it
/// [commits](Output::commits), and ended ([`Output::end`]) once written; or, where `stop`
/// requests it, ended as it is ([`Stop`], [`Report::stopped`]). Where `from` is given, the
/// segments are appended to the archive it tells of, which `out` holds (and then has to
/// commit): `tree` is what they add to it and replace of it.
#[allow(clippy::too_many_arguments)]
pub fn compress_tree_into<S: Source + ?Sized>(
    tree: &Tree,
    src: &S,
    opt: &Options,
    out: &mut dyn Output,
    from: Option<&Appending>,
    stop: Option<&Stop>,
    tell: &(dyn Fn(Event) + Sync),
) -> io::Result<Report> {
    let opt = &crate::verifying(opt);
    // (the contents imported none of the work told of)
    let work = |c: usize| if src.imported(c).is_some() { 0 } else { src.size(c) };
    let (tracker, notes) = Tracker::new((0..src.len()).map(work).collect());
    crate::compressing(opt);
    // (none below level 2: each batch is read, compressed and written, and nothing of it held
    // longer than the batches made at once, [`analyze_plain`])
    let _spill = opt.recompresses().then(|| crate::spilling(opt)).flatten();
    std::thread::scope(|s| {
        s.spawn(|| tracker.run(tell));
        // (the notes gone with it, the tracker done)
        compress_tree_noting(tree, src, opt, out, from, stop, notes, tell)
    })
    .or_else(|e| match e.get_ref().and_then(|e| e.downcast_ref::<Ended>()) {
        Some(Ended(r)) => Ok(r.clone()),
        None => Err(e),
    })
}

#[allow(clippy::too_many_arguments)]
fn compress_tree_noting<S: Source + ?Sized>(
    tree: &Tree,
    src: &S,
    opt: &Options,
    out: &mut dyn Output,
    from: Option<&Appending>,
    stop: Option<&Stop>,
    notes: Notes,
    tell: &(dyn Fn(Event) + Sync),
) -> io::Result<Report> {
    // (commits only of an archive as it is written: mirror blocks make the footer theirs)
    let commit = (out.commits() && !opt.mirrors && opt.recovery.is_none() && !opt.size_hint).then(|| out.base());
    let once = out.commits_once();
    if from.is_some() && commit.is_none() {
        let e = "an archive appended to by commits alone: not with mirror blocks, a size hint block, nor to an output that does not commit";
        return Err(io::Error::new(io::ErrorKind::InvalidInput, e));
    }
    // (ranges of a segment's bytes, or of 1 GiB in an archive of one segment)
    let range = if opt.segment > 0 { opt.segment as u64 } else { 1 << 30 };
    let mut out = match crate::output::mirroring(out, opt, range) {
        Err(out) => Out::Plain(out),
        Ok(m) => Out::Mirrored(Box::new(m)),
    };
    let n = src.len();
    // (but of the base, by an overlay archive)
    let imported = |c: usize| src.imported(c).or_else(|| src.continued(c).map(|k| k.import));
    // (the contents written apart, of no batch: those imported, those continuing a file)
    let apart = |c: usize| imported(c).is_some();
    if from.is_none() && (0..n).any(|c| imported(c).is_some_and(|i| !(opt.overlay && i.external))) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "contents imported but no archive appended to"));
    }
    // (the contents imported in no batch)
    let mut order: Vec<usize> = (0..n).filter(|&c| !apart(c)).collect();
    order.sort_by(|&a, &b| sort_key(src.name(a)).cmp(&sort_key(src.name(b))).then(a.cmp(&b)));
    // the contents that may hold each other together, in the place of the first, a batch never
    // cutting them apart
    let (mut group, entries, exes) = together(src, opt, &notes)?;
    // (and the contents of an entry, its file's and its forks', for it to be of one segment)
    entry_units(tree, &mut group);
    lay_alike(&mut order, &exes, &group, src, opt, &notes)?;
    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    order.iter().for_each(|&c| members.entry(group[c]).or_default().push(c));
    let mut batches: Vec<Vec<usize>> = vec![Vec::new()];
    let mut bytes = 0u64;
    // (and of at most half the entries of a segment, the directories they are in counted:
    // [`costs`])
    let owners = Owners::new(tree, n);
    let costs = costs(tree, opt.entries);
    let weight_of = |new: &HashSet<usize>| new.iter().map(|&k| costs[k]).sum::<u64>();
    let (mut in_batch, mut unit_new, mut batch_weight) = (HashSet::new(), HashSet::new(), 0);
    // the units of the contents led with first, a batch of their own
    let mut led = 0;
    if !opt.lead.is_empty() {
        for &c in &opt.lead {
            let Some(unit) = members.remove(&group[c]).filter(|_| !apart(c)) else { continue };
            batches[0].extend(unit);
        }
        if !batches[0].is_empty() {
            batches.push(Vec::new());
            led = 1;
        }
    }
    for &c in &order {
        let Some(unit) = members.remove(&group[c]) else { continue };
        let size = unit.iter().fold(0u64, |n, &c| n.saturating_add(src.size(c)));
        let entries_of = |in_batch: &HashSet<usize>, new: &mut HashSet<usize>| {
            new.clear();
            for &c in &unit {
                for &k in owners.of(c) {
                    take(tree, k, |k| in_batch.contains(&k), new);
                }
            }
        };
        entries_of(&in_batch, &mut unit_new);
        if !batches.last().unwrap().is_empty()
            && (bytes.saturating_add(size) > opt.batch as u64
                || batch_weight + weight_of(&unit_new) > METADATA_BUDGET / 2)
        {
            batches.push(Vec::new());
            bytes = 0;
            in_batch.clear();
            batch_weight = 0;
            entries_of(&in_batch, &mut unit_new);
        }
        batch_weight += weight_of(&unit_new);
        in_batch.extend(unit_new.drain());
        batches.last_mut().unwrap().extend(unit);
        bytes = bytes.saturating_add(size);
    }

    // the heavy first ([`FIRST`]): between others, one would wait for those before it to be
    // written, and those after it for it, the threads idle as the longest file of either is made
    let weight = |b: &Vec<usize>| b.iter().map(|&c| src.size(c)).sum::<u64>();
    let first = FIRST.get();
    batches[led..].sort_by_key(|b| weight(b) <= (opt.batch as u64).saturating_mul(first));
    if batches.last().is_some_and(|b| b.is_empty()) && batches.len() > 1 {
        batches.pop();
    }

    let mut w = match from {
        Some(a) if a.kill => SegmentWriter::appending(a.footer.clone(), a.metadata),
        Some(a) => SegmentWriter::replacing(a.footer.start, a.metadata),
        None => {
            let w = SegmentWriter::with_size_hint(opt.size_hint).overlay(opt.overlay);
            out.write_all(w.head())?;
            w
        }
    };
    if let Some(a) = from {
        w.set_segment(a.segments);
    }
    let w_at = w.len();
    let weights: Vec<u64> = batches.iter().map(weight).collect();
    // (the files of no header taken apart by others: VPKs' archives, Unity's resource files)
    let siblings = (opt.recompresses() && SIBLINGS.get())
        .then(|| crate::siblings::plan(src))
        .filter(|p| !p.is_empty())
        .map(std::sync::Arc::new);
    // (the batches' contents as `--lossy` rewrites them: what is looked at before, of `src`)
    let rw = crate::lossy::Rewriting::new(src, opt);
    // (those of digests in the others, or signed beside them, kept as they are)
    rw.keep(crate::lossy::digests::referenced(src, opt));
    let revoke = |c: usize| rw.revoke(c);
    // (joined as this ends, however it does: what is dropped there, the inputs mapped among it,
    // let go of before it returns)
    let later = Later::default();
    let cx = Ctx {
        later: &later,
        src: &rw,
        opt,
        notes: &notes,
        batches: &batches,
        weights: &weights,
        entries: &entries,
        tree,
        stop,
        siblings,
        lossy: &rw.made,
        revoke: &revoke,
    };
    let pipe = Pipe {
        reader: Mutex::new(Reader { first: HashMap::new() }),
        state: Mutex::new(State {
            claimed: 0,
            held: 0,
            made: (0..batches.len()).map(|_| None).collect(),
            failed: None,
            written: false,
        }),
        changed: Condvar::new(),
    };
    let mut wr = Writer {
        w,
        at: vec![None; n],
        r: Report { files: vec![FileReport::default(); n], ..Report::default() },
        next: 0,
        hold: opt.mirrors,
        held: std::collections::VecDeque::new(),
        held_len: 0,
        segment: Vec::new(),
        again: HashMap::new(),
        segment_at: w_at,
        segments: 0,
        metadata_end: None,
        inserted: 0,
        commit,
        once,
        files_of: files_of(tree, n),
        link_groups: from.map_or(0, |a| a.link_groups.min(0)),
        loose: (0..tree.entries.len())
            .filter(|&k| !matches!(tree.entries[k].node, EntryNode::File(_)) && tree.entries[k].extra.forks.is_empty())
            .collect(),
        loose_at: 0,
        taken: vec![false; tree.entries.len()],
        taken_list: Vec::new(),
        taken_weight: 0,
        owners,
        costs,
    };
    wr.imports(&cx, tell, &mut out)?;
    std::thread::scope(|s| {
        // (a thread of no worker of the pool, which takes one only as one is free: as the
        // batches being made leave threads idle; below level 2, where a batch is little more than
        // read and compressed, several, as the pool has workers for them: [`plain_helpers`])
        let helpers = if opt.recompresses() { 1 } else { plain_helpers() };
        for _ in 0..helpers {
            s.spawn(|| pipe.help(&cx));
        }
        // (the helper stopped however this ends, a panic too)
        struct Done<'a>(&'a Pipe);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.state.lock().unwrap_or_else(|e| e.into_inner()).written = true;
                self.0.changed.notify_all();
            }
        }
        let _done = Done(&pipe);
        wr.run(&pipe, &cx, tell, &mut out)
    })?;
    // the entries of no content past what the last segment takes, in segments of their own
    while wr.segment_tree(tree).2 < wr.loose.len() {
        wr.close(&cx, &mut out)?;
    }
    // the last segment's entries, or all of them where it is the only one
    let (last, contents) = match wr.segments {
        0 => {
            let at = |c: usize| wr.at[c].or_else(|| wr.at[wr.r.files[c].same_as?]);
            (None, (0..n).map(|c| at(c).expect("every content made")).collect())
        }
        _ => {
            let (t, contents, _) = wr.segment_tree(tree);
            (Some(t), contents)
        }
    };
    // (of one segment: the tree as it is, the marks of the files rewritten put in)
    let marked = match last.is_none() && wr.r.files.iter().any(|f| f.lossy.is_some()) {
        true => {
            let mut t = tree.clone();
            t.entries.iter_mut().for_each(|e| wr.mark(&e.node, &mut e.extra));
            Some(t)
        }
        false => None,
    };
    let tree = last.as_ref().or(marked.as_ref()).unwrap_or(tree);
    if let Some(point) = &opt.journal {
        wr.w.set_journal(vec![point.clone()]).map_err(bad_tree)?;
    }
    wr.w.set_archive_extra(opt.archive.clone()).map_err(bad_tree)?;
    if wr.commit.is_some() {
        let enc = aqr_archive::Encoder::with_threads(opt.level, opt.threads).with_modules(opt.modules);
        let meta = wr.w.close_as(&enc, tree, &contents, aqr_archive::Status::Complete).map_err(bad_tree)?;
        wr.commit(&mut out, &meta)?;
        let len = wr.w.len() - wr.w.pad().len();
        out.output().end()?;
        let mut r = wr.r;
        r.len = len;
        r.overhead = r.len - r.files.iter().map(|f| f.archived).sum::<f64>().round() as usize;
        r.unverified.sort_unstable();
        return Ok(r);
    }
    // (an encoder of the metadata block only)
    let enc = aqr_archive::Encoder::with_threads(opt.level, opt.threads).with_modules(opt.modules);
    let (recovery, mirrors, len) = wr.end_whole(&enc, tree, &contents, aqr_archive::Status::Complete, opt, &mut out)?;
    let mut r = wr.r;
    (r.recovery, r.mirrors, r.len) = (recovery, mirrors, len);
    r.overhead = r.len - r.files.iter().map(|f| f.archived).sum::<f64>().round() as usize;
    r.unverified.sort_unstable();
    Ok(r)
}

aqr_common::zopt! {
    /// Bytes of the batches let in and not yet written, as so many batches' ([`Options::batch`]),
    /// below [`Level::MID`]: a batch is read and analyzed while the one before it is still
    /// analyzed (as its longest files leave threads idle), encoded or verified. One longer than
    /// these is made alone; one longer than a batch (contents that hold each other, kept
    /// together) beside others as these allow. (10gb: of about 1,550 core-seconds of compression,
    /// 815 were idle with a batch at a time. At level 2, 4 rather than 2: workers busy 62.2 ->
    /// 64.8%, heap peak 1.80 -> 2.92 GB, footprint 2.16 -> 3.32 GB.)
    static AHEAD: Opt<u64> = Opt::value("batch-ahead", 2, "batches let in at once, times the batch size, below level mid");
    /// [`AHEAD`] from [`Level::MID`] on, where a batch takes longer for its bytes and the one
    /// longest file of a batch held back the next ones longer. (10gb at mid, M4: workers busy
    /// 62.6 -> 73.3% at 4, heap peak 2.18 -> 2.43 GB, footprint 2.78 -> 2.68 GB; at 9, 72.6 ->
    /// 75.9%, heap peak 2.51 GB either way, footprint 3.19 -> 2.97 GB; the archives the same.)
    static AHEAD_MID: Opt<u64> =
        Opt::value("batch-ahead-mid", 4, "batches let in at once, times the batch size, from level mid on");
    /// Batches heavier than this many batches' bytes are made first, in their order. Apart from
    /// [`AHEAD`], so that how many are let in at once leaves the order of the archive as it is
    /// (and the contents of each segment, which share what is the same in them).
    static FIRST: Opt<u64> = Opt::value("batch-first", 2, "batches heavier, times the batch size, are made first");
}

aqr_common::zopt! {
    /// [`AHEAD`] below level 2 ([`Options::recompresses`]), where a batch let in holds little but its
    /// files (mapped), the small ones' copies in the streams of their class and their blocks, and
    /// several are made at once ([`plain_helpers`]). (10gb at level 1, 16 threads, 3 helpers: 21.0 s
    /// and a heap peak of 2.04 GB at 2, 18.3 s and 2.52 GB at 3, 17.8 s and 3.08 GB at 4.)
    static PLAIN_AHEAD: Opt<u64> =
        Opt::value("plain-ahead", 3, "batches let in at once below level 2, times the batch size");
}

/// Bytes of the batches let in and not yet written, as so many batches', at the level of `opt`:
/// [`PLAIN_AHEAD`], [`AHEAD`] or [`AHEAD_MID`].
fn ahead(opt: &Options) -> u64 {
    match opt.level.scale() {
        _ if !opt.recompresses() => PLAIN_AHEAD.get(),
        n if n >= Level::MID.scale() => AHEAD_MID.get(),
        _ => AHEAD.get(),
    }
}

/// The helpers making batches below level 2 ([`Pipe::help`]): one for each 4 workers of the
/// pool, 1 to 3. (10gb at level 1, 16 threads, 4 batches ahead: about 20 s with 1, 17.6 s
/// with 3.)
fn plain_helpers() -> usize {
    PLAIN_HELPERS.get()
}

aqr_common::zopt! {
    /// The helpers making batches below level 2.
    static PLAIN_HELPERS: Opt<usize> = Opt::value("plain-helpers", 0, "helper threads making batches below level 2")
        .derived(|| (aqr_common::pool::size() / 4).clamp(1, 3), "a quarter of the pool's workers, 1 to 3");
}

aqr_common::zopt! {
    /// Whether the files of no header are taken apart by others archived along.
    static SIBLINGS: Opt<bool> = Opt::flag("siblings", true, "take apart files of no header by others archived along (VPKs, .resS)");
}
