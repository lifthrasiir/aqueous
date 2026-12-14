//! Archives opened and decoded ([`decode`], [`open`], [`Archive`]): the footer and the segments
//! read, the files' trees and contents.

use super::*;

/// What an archive holds: a single file (where it has no metadata block), or files in a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    File(Vec<u8>),
    /// The entries, and the contents of their files (by [`EntryNode::File`]).
    Tree(Box<Tree>, Vec<Vec<u8>>),
}

/// The file in archive `c`, an archive without a metadata block, its modules run by `runner`.
pub fn decode(c: &[u8], runner: &dyn Runner) -> Decoded<Vec<u8>> {
    match decode_value(c, runner)? {
        Value::File(d) => Ok(d),
        Value::Tree(..) => resource("an archive of several files"),
    }
}

/// What archive `c` holds, its modules run by `runner`.
pub fn decode_value(c: &[u8], runner: &dyn Runner) -> Decoded<Value> {
    decode_value_with(c, runner, 1)
}

/// [`decode_value`], its leaf blocks evaluated at once on up to `threads` threads (the calling
/// one and workers of [`aqr_common::pool`]). The first failure of a leaf, in their order, is
/// the archive's.
pub fn decode_value_with(c: &[u8], runner: &dyn Runner, threads: usize) -> Decoded<Value> {
    open(c, runner)?.value(threads)
}

/// How far [`Archive::each_leaf`] is, as it tells [`Archive::on_progress`]: the bytes of the
/// data blocks decompressed (as they are in the archive, whether Zstandard data or not), and of
/// the leaves' outputs evaluated, each of all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reached {
    pub decompressed: (u64, u64),
    pub evaluated: (u64, u64),
}

/// What [`Archive::each_leaf`] tells as it goes ([`Archive::on_progress`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// How far it is, as each data block is decoded and each leaf evaluated.
    Reached(Reached),
    /// Leaf `i` (by its index among the leaf blocks) being evaluated, then done with (its outputs
    /// taken by the caller too).
    Started(usize),
    Ended(usize),
}

/// What is told of the [`Step`]s, from any of the threads evaluating the leaves (not always in
/// order: a later [`Step::Reached`] may tell less).
pub type Telling = Arc<dyn Fn(Step) + Send + Sync>;

/// A range of a non-leaf data block that a content is made of ([`Archive::content_sources`]):
/// the block's item (by index among all of the archive's non-leaf items), its segment (by index
/// from the first) and ordinal in it, the size and XXH64 of its content (what a data pointer
/// block to it tells), and the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sourced {
    pub item: usize,
    pub segment: usize,
    pub ordinal: u64,
    pub size: u64,
    pub sum: u64,
    pub start: u64,
    pub len: u64,
}

/// Where the block of a non-leaf data item is in an archive ([`Archive::item_at`]), to be read
/// and decoded apart from it ([`ItemAt::decode`]): the data of the block as stored (its checksum
/// at its end), and the dictionary block it takes, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemAt {
    pub data: std::ops::Range<usize>,
    pub dictionary: Option<std::ops::Range<usize>>,
    zstd: bool,
}

impl ItemAt {
    /// The content of the block, of `data` (the bytes at [`ItemAt::data`]) and `dictionary` (the
    /// block at [`ItemAt::dictionary`], where it takes one), its checksum checked.
    pub fn decode(&self, data: &[u8], dictionary: Option<&[u8]>) -> Decoded<Vec<u8>> {
        let dict = match (&self.dictionary, dictionary) {
            (None, _) => None,
            (Some(_), None) => return invalid("the dictionary of a block not given"),
            (Some(_), Some(b)) => {
                let Some((ty, r, _)) = locate::frame_at(b, 0) else { return invalid("not a dictionary block") };
                Some(parsed_dictionary(ty, &b[r])?)
            }
        };
        decoded_with(data, self.zstd, true, dict.as_ref())
    }
}

/// A content of a tree: its leaf, its output of it and its size.
pub(crate) type ContentRef = (usize, usize, u64);

/// How far an archive conforms to the archival profile ([`Archive::archival`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Archival {
    /// Leaf data blocks without a checksum.
    pub unchecked_leaves: usize,
    /// Formula blocks with an output no Checksum instruction covers.
    pub unchecked_formulas: usize,
}

impl Archival {
    pub fn conforms(&self) -> bool {
        self.unchecked_leaves == 0 && self.unchecked_formulas == 0
    }
}

/// An archive opened ([`open`]): its blocks framed, and its tree read where it has one. The
/// data of its blocks is decoded as the leaves are evaluated, a non-leaf block when first sliced
/// (and dropped once no slice of it is left), so that evaluating them takes about the memory of
/// those evaluated at once.
pub struct Archive<'c, 'n> {
    pub(crate) kept: Archived<'c>,
    pub(crate) runner: &'n dyn Runner,
    /// The modules loaded, by module block, as they are first applied.
    loaded: Vec<OnceLock<Decoded<Box<dyn Loaded + 'n>>>>,
    /// The tree, and its contents (each a leaf, an output of it and its size).
    pub(crate) tree: Option<(Tree, Vec<ContentRef>)>,
    /// What the last segment tells of the writing it ends ([`Archive::status`]).
    status: Option<Status>,
    /// The journal points of its segments, in the order of the segments ([`Archive::journal`]).
    journal: Vec<JournalPoint>,
    /// Its archive-wide members ([`Archive::archive_extra`]).
    archive: tree::ArchiveExtra,
    /// The budget the leaves evaluated take of by their weights ([`Archive::set_budget`]).
    budget: Option<&'n Budget>,
    /// Told how far the evaluation is ([`Archive::on_progress`]).
    tell: Option<Telling>,
    /// By leaf, the item its evaluation is told of as ([`Archive::set_items`]).
    items: Vec<Option<usize>>,
    /// Whether the pages of the blocks are let go of as they are read ([`Archive::let_go_read`]).
    let_go: bool,
    /// The payload decrypted as its data blocks are read, where it is ([`open_decrypting`]).
    sealed: Option<&'c envelope::Decrypting<'c>>,
    /// The archive as it is read, opened again as it was before a segment to resolve its imports
    /// ([`Imports`]); and where its bytes end with a metadata block of no footer after it, that
    /// block ([`Ends::prefix`]).
    payload: Payload<'c>,
    prefix: Option<usize>,
    /// Of an overlay archive (opened whole), the paths its segments clear of the base
    /// ([`Archive::overlay_cleared`]).
    cleared: Option<Vec<tree::Cleared>>,
}

/// A journal point of an archive (spec, "`journal`"): the state after a segment, named by a time
/// and a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalPoint {
    /// Where the segment's metadata block is, from the archive's header magic: what
    /// [`open_upto`] and [`open_indexed_upto`] take to open the archive as it is at the point.
    pub metadata: usize,
    /// Milliseconds since the epoch (UTC).
    pub time: u64,
    pub label: String,
}

/// An archive's blocks: all of them read ([`open`]), or as its metadata blocks tell where they
/// are, read as they are needed ([`open_indexed`]).
pub(crate) enum Archived<'c> {
    Parsed(Box<Blocks<'c>>),
    Indexed(Box<index::Index<'c>>),
}

/// Archive `c` opened, its modules run by `runner`. An encrypted archive is a decryption
/// failure: its payload decrypted ([`envelope`]) is opened by [`open_payload`].
pub fn open<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner) -> Decoded<Archive<'c, 'n>> {
    if envelope::is_encrypted(c) {
        return Err(Failure::Decryption("an encrypted archive, and no passphrase".into()));
    }
    open_as(c, runner, false)
}

/// [`open`] of the archive as it is after the segment whose metadata block is at `metadata`
/// ([`JournalPoint::metadata`]): the segments after it left out, as if the archive ended there
/// (spec, "`journal`").
pub fn open_upto<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner, metadata: usize) -> Decoded<Archive<'c, 'n>> {
    if envelope::is_encrypted(c) {
        return Err(Failure::Decryption("an encrypted archive, and no passphrase".into()));
    }
    open_with(c, runner, false, false, Some(metadata))
}

/// The decrypted payload `c` of an encrypted archive opened, as [`open`] does, but for the
/// constraint of a payload: a size hint block first.
pub fn open_payload<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner) -> Decoded<Archive<'c, 'n>> {
    open_as(c, runner, true)
}

/// [`open_payload`] of the archive as it is after the segment whose metadata block is at
/// `metadata`, as [`open_upto`] has it.
pub fn open_payload_upto<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner, metadata: usize) -> Decoded<Archive<'c, 'n>> {
    open_with(c, runner, true, false, Some(metadata))
}

/// Archive `c` (the payload of an encrypted archive where `sealed`) opened as [`open`] does, but
/// salvaged (spec, "Salvage"): a file whose block is not there (an archive repaired from a
/// truncation, [`mirror::repair`]) is lost rather than the archive invalid, and so is a file of a
/// formula block that does not read, or that refers to blocks not there; its evaluation fails,
/// the others' as they do. Files are checked by their checksums where they have them.
pub fn open_salvaging<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner, sealed: bool) -> Decoded<Archive<'c, 'n>> {
    if envelope::is_encrypted(c) {
        return Err(Failure::Decryption("an encrypted archive, and no passphrase".into()));
    }
    open_with(c, runner, sealed, true, None)
}

/// The bytes of an archive (from its header magic to the end of its footer) as they are read: a
/// file's (mapped), or the payload of an encrypted archive, decrypted a chunk at a time as it is
/// read ([`envelope::Decrypting`]).
#[derive(Clone, Copy)]
pub enum Payload<'c> {
    Plain(&'c [u8]),
    Sealed(&'c envelope::Decrypting<'c>),
}

impl<'c> Payload<'c> {
    pub fn len(&self) -> usize {
        match self {
            Payload::Plain(c) => c.len(),
            Payload::Sealed(d) => d.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn sealed(&self) -> bool {
        matches!(self, Payload::Sealed(_))
    }

    /// Whether it is an archive of a tree (of a metadata block), as its footer tells: one that
    /// [`open_indexed`] reads only in part.
    pub fn of_tree(&self) -> bool {
        let overlay = self.get(0..OVERLAY_HEADER_MAGIC.len()).is_ok_and(|h| h == OVERLAY_HEADER_MAGIC);
        footer_fields_as(*self, overlay).is_ok_and(|f| f.3 != 0)
    }

    /// Bytes `r`: an invalid archive where they are not there (or of chunks that do not
    /// authenticate).
    pub(crate) fn get(&self, r: std::ops::Range<usize>) -> Decoded<&'c [u8]> {
        match *self {
            Payload::Plain(c) => c.get(r).ok_or_else(|| Failure::Invalid("truncated block".into())),
            Payload::Sealed(d) => d.get(r),
        }
    }

    /// All of its bytes (decrypted on up to `threads` threads).
    pub(crate) fn whole(&self, threads: usize) -> Decoded<&'c [u8]> {
        match *self {
            Payload::Plain(c) => Ok(c),
            Payload::Sealed(d) => d.all(threads),
        }
    }
}

/// Archive `p` opened as [`open`] does (an encrypted archive's payload as [`open_payload`]
/// does), but reading only what tells where its blocks are: the footer and the metadata blocks.
/// The blocks of a leaf are read as it is evaluated, those of the leaves taken alone
/// ([`Archive::contents_of`]) only (spec, "Partial access"): a file read alone reads its own
/// blocks, those it refers to, and the blocks between a formula block and the non-leaf blocks
/// it refers to (by their ordinals). The whole archive is read where all of it is evaluated or
/// told of (decrypted on up to `threads` threads), and an archive without a metadata block at
/// once.
pub fn open_indexed<'c, 'n>(p: Payload<'c>, runner: &'n dyn Runner, threads: usize) -> Decoded<Archive<'c, 'n>> {
    open_indexed_with(p, runner, threads, None, Ends::Footer)
}

/// [`open_indexed`] of the bytes of an unencrypted archive coming in as far as they came, `c`:
/// from its header magic to the end of the metadata block at `metadata` (with its padding), no
/// footer after it. The archive is opened as it is after that segment, as [`open_indexed_upto`]
/// opens it, its segments read as a footer there would have them read.
pub fn open_indexed_prefix<'c, 'n>(
    c: &'c [u8],
    runner: &'n dyn Runner,
    threads: usize,
    metadata: usize,
) -> Decoded<Archive<'c, 'n>> {
    open_indexed_with(Payload::Plain(c), runner, threads, None, Ends::Prefix(metadata))
}

/// [`open_indexed`] of the archive as it is after the segment whose metadata block is at
/// `metadata` ([`JournalPoint::metadata`]), as [`open_upto`] opens it.
pub fn open_indexed_upto<'c, 'n>(
    p: Payload<'c>,
    runner: &'n dyn Runner,
    threads: usize,
    metadata: usize,
) -> Decoded<Archive<'c, 'n>> {
    open_indexed_with(p, runner, threads, None, Ends::Upto(metadata))
}

/// [`open_indexed`], of the entries at `paths` (each its names in turn, as the tree's) alone:
/// the metadata blocks read back from the last as far as each path is settled, it or an entry
/// above it found as other than a directory (spec, "Partial access"). Its tree has those paths
/// (and what is under them) as the archive's has them, but maybe not its other entries; its
/// leaves are evaluated only as they are taken alone ([`Archive::contents_of`]).
pub fn open_indexed_at<'c, 'n>(
    p: Payload<'c>,
    runner: &'n dyn Runner,
    threads: usize,
    paths: &[Vec<Vec<u8>>],
) -> Decoded<Archive<'c, 'n>> {
    open_indexed_with(p, runner, threads, Some((paths, None)), Ends::Footer)
}

/// How names are matched by [`open_indexed_matching`]: of a name (as the tree's), the key it is
/// matched by, where other names may have it too; `None` where the name alone has it, its key
/// itself (as of ASCII names, where names of others are not ASCII), which is what lets a path
/// be settled.
pub type NameKey = dyn Fn(&[u8]) -> Option<Vec<u8>> + Sync;

/// [`open_indexed_at`], the names of `paths` matching those of entries of their keys (`key`):
/// a path whose names are not their keys alone ([`NameKey`]) looked up in every segment, as
/// one segment cannot settle the entries of other names of its keys that those before it have.
pub fn open_indexed_matching<'c, 'n>(
    p: Payload<'c>,
    runner: &'n dyn Runner,
    threads: usize,
    paths: &[Vec<Vec<u8>>],
    key: &NameKey,
) -> Decoded<Archive<'c, 'n>> {
    open_indexed_with(p, runner, threads, Some((paths, Some(key))), Ends::Footer)
}

/// Paths looked up, and how their names are matched ([`open_indexed_matching`]).
pub(crate) type Lookup<'a> = (&'a [Vec<Vec<u8>>], Option<&'a NameKey>);

fn open_indexed_with<'c, 'n>(
    p: Payload<'c>,
    runner: &'n dyn Runner,
    threads: usize,
    paths: Option<Lookup<'_>>,
    ends: Ends,
) -> Decoded<Archive<'c, 'n>> {
    let overlay = p.get(0..HEADER_MAGIC.len())? == OVERLAY_HEADER_MAGIC;
    if overlay && runner.base().is_none() {
        return Err(Failure::Base("an overlay archive, and no base given".into()));
    }
    let footer = fields_to(p, overlay, ends)?;
    if footer.3 == 0 {
        return open_as(p.whole(threads)?, runner, p.sealed());
    }
    let (index, tree, status, journal, archive) = index::open(p, threads, footer, paths, ends)?;
    let loaded = (0..index.modules_len()).map(|_| OnceLock::new()).collect();
    let kept = Archived::Indexed(Box::new(index));
    Ok(Archive {
        kept,
        runner,
        loaded,
        tree,
        status,
        journal,
        archive,
        budget: None,
        tell: None,
        items: Vec::new(),
        let_go: false,
        sealed: None,
        payload: p,
        prefix: ends.prefix(),
        cleared: None,
    })
}

/// The blocks `c` of an archive coming in (from its header magic, to the end of a block), none of
/// them a metadata block, parsed as an archive of no metadata block is, but for its footer: of
/// those leaves whose blocks are all there, as their segment ([`crate::incoming::Speculation`]).
pub(crate) fn of_blocks<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner) -> Decoded<Archive<'c, 'n>> {
    if !c.starts_with(&HEADER_MAGIC) {
        return invalid("bad header magic");
    }
    let blocks = parse(&c[HEADER_MAGIC.len()..], 0, None, false, false, false, runner)?;
    let loaded = blocks.modules.iter().map(|_| OnceLock::new()).collect();
    Ok(Archive {
        kept: Archived::Parsed(Box::new(blocks)),
        runner,
        loaded,
        tree: None,
        status: None,
        journal: Vec::new(),
        archive: tree::ArchiveExtra::default(),
        budget: None,
        tell: None,
        items: Vec::new(),
        let_go: false,
        sealed: None,
        payload: Payload::Plain(c),
        prefix: None,
        cleared: None,
    })
}

/// The leaf to write next ([`Archive::write_file_after`]), and the outputs of those after it
/// evaluated before it is.
type Pending = (usize, std::collections::BTreeMap<usize, Vec<Vec<u8>>>);

/// The archive of the segments of `g` read ([`index::Growing`]) of bytes `c`, ending with the last
/// one's metadata block, of tree `tree` (that segment's alone) and what else is told of it.
pub(crate) fn of_segments<'c, 'n>(
    c: &'c [u8],
    g: &index::Growing,
    runner: &'n dyn Runner,
    threads: usize,
    tree: (Tree, Vec<ContentRef>),
    told: (Option<Status>, Vec<JournalPoint>, tree::ArchiveExtra),
) -> Archive<'c, 'n> {
    let p = Payload::Plain(c);
    let index = g.index(p, threads);
    let loaded = (0..index.modules_len()).map(|_| OnceLock::new()).collect();
    let (status, journal, archive) = told;
    Archive {
        kept: Archived::Indexed(Box::new(index)),
        runner,
        loaded,
        tree: Some(tree),
        status,
        journal,
        archive,
        budget: None,
        tell: None,
        items: Vec::new(),
        let_go: false,
        sealed: None,
        payload: p,
        prefix: g.last(),
        cleared: None,
    }
}

/// The payload `d` of an encrypted archive (decrypted as it is read) opened as [`open_payload`]
/// opens it whole, but decrypting at first only what tells where the blocks are and what they
/// are: every block but the data blocks, and of those their heads, the start and the end of
/// their data. A data block is decrypted as it is read in evaluating (the leaves, as
/// [`Archive::write_file`] and [`Archive::hashed`] evaluate them), and let go of once read,
/// decrypted again where it is read again: not all of the payload in memory at once.
pub fn open_decrypting<'c, 'n>(d: &'c envelope::Decrypting<'c>, runner: &'n dyn Runner) -> Decoded<Archive<'c, 'n>> {
    decrypt_framing(d)?;
    // SAFETY: what is read of the payload but data blocks is got above; a data block is got as it
    // is read (`Contents::ensure`), and let go of after (`Contents::read`)
    let mut a = open_as(unsafe { d.unread() }, runner, true)?;
    a.sealed = Some(d);
    a.payload = Payload::Sealed(d);
    Ok(a)
}

/// Of the payload `d` of an encrypted archive, what tells where the blocks are and what they are
/// decrypted ([`open_decrypting`]): every block but the data blocks, and of those their heads,
/// the start and the end of their data; the footer too. What reads the payload ([`open`],
/// [`super::rewrite_payload`], [`super::mirror::check_sealed`]) reads no more of it, but the data
/// blocks it gets as it reads them.
pub fn decrypt_framing(d: &envelope::Decrypting) -> Decoded<()> {
    let p = Payload::Sealed(d);
    let (_, archive_end, _, _) = footer_fields(p)?;
    let mut at = HEADER_MAGIC.len();
    while at < archive_end {
        let (ty, data, next) = index::frame_at(p, at, archive_end)?;
        if matches!(ty, 0x20..=0x37 | 0x40..=0x4b) {
            // (a dictionary's index, a frame's header, a checksum)
            const ENDS: usize = 64;
            p.get(data.start..data.end.min(data.start + ENDS))?;
            p.get(data.end.saturating_sub(ENDS).max(data.start)..data.end)?;
        } else {
            p.get(data)?;
        }
        at = next;
    }
    Ok(())
}

/// [`open`] of an archive, the payload of an encrypted one where `sealed`.
fn open_as<'c, 'n>(c: &'c [u8], runner: &'n dyn Runner, sealed: bool) -> Decoded<Archive<'c, 'n>> {
    open_with(c, runner, sealed, false, None)
}

/// [`open_as`], salvaging where `salvaging` ([`open_salvaging`]), the archive ended after the
/// segment whose metadata block is at `upto` where it is given ([`open_upto`]).
fn open_with<'c, 'n>(
    c: &'c [u8],
    runner: &'n dyn Runner,
    sealed: bool,
    salvaging: bool,
    ends: impl Into<Ends>,
) -> Decoded<Archive<'c, 'n>> {
    let (blocks, tree, status, journal, archive, cleared) = opened(c, sealed, salvaging, ends, runner)?;
    let loaded = blocks.modules.iter().map(|_| OnceLock::new()).collect();
    let kept = Archived::Parsed(Box::new(blocks));
    Ok(Archive {
        kept,
        runner,
        loaded,
        tree,
        status,
        journal,
        archive,
        budget: None,
        tell: None,
        items: Vec::new(),
        let_go: false,
        sealed: None,
        payload: Payload::Plain(c),
        prefix: None,
        cleared,
    })
}

/// Where an archive is read to: its footer; the segment whose metadata block is at the offset
/// given, as if the archive ended there ([`open_upto`]); or that metadata block, the bytes ending
/// with it and no footer after it (an archive coming in, as far as it came: [`open_indexed_prefix`]),
/// and of those, as if it ended after an earlier segment (`PrefixUpto(last, upto)`: an import's).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Ends {
    #[default]
    Footer,
    Upto(usize),
    Prefix(usize),
    PrefixUpto(usize, usize),
}

impl Ends {
    /// The metadata block of the last segment read, where it is not the footer's.
    pub(crate) fn upto(self) -> Option<usize> {
        match self {
            Ends::Footer => None,
            Ends::Upto(m) | Ends::Prefix(m) | Ends::PrefixUpto(_, m) => Some(m),
        }
    }

    /// Where the bytes end with a metadata block, of no footer after it: that block.
    pub(crate) fn prefix(self) -> Option<usize> {
        match self {
            Ends::Prefix(m) | Ends::PrefixUpto(m, _) => Some(m),
            _ => None,
        }
    }
}

impl From<Option<usize>> for Ends {
    fn from(upto: Option<usize>) -> Ends {
        upto.map_or(Ends::Footer, Ends::Upto)
    }
}

/// [`footer_fields_as`] of archive `p` read to `ends`; of a prefix ([`Ends::Prefix`]), made up as
/// a footer after it would have them, of no size hint (that of the archive whole, not known).
pub(crate) fn fields_to(p: Payload, overlay: bool, ends: Ends) -> Decoded<(usize, usize, Option<u64>, u64)> {
    let Some(at) = ends.prefix() else {
        let (fields, end, size_hint, metadata) = footer_fields_as(p, overlay)?;
        return Ok((fields, end, Some(size_hint), metadata));
    };
    let header = if overlay { OVERLAY_HEADER_MAGIC } else { HEADER_MAGIC };
    if p.get(0..header.len().min(p.len()))? != header {
        return invalid("bad header magic");
    }
    let end = p.len();
    if at < HEADER_MAGIC.len() || at >= end {
        return invalid("no metadata block where the archive is to end");
    }
    // (the footer's fields after its magic and size; the metadata block back from them)
    Ok((end + 8, end, None, (end + 8 - at) as u64))
}

/// Of archive `p`, as its footer tells: where the footer's fields start, where the archive's
/// blocks end (its footer starts), its size hint and the backward offset of its last metadata
/// block.
pub(crate) fn footer_fields(p: Payload) -> Decoded<(usize, usize, u64, u64)> {
    footer_fields_as(p, false)
}

/// [`footer_fields`] of a standalone archive, or of an overlay archive where `overlay`.
pub(crate) fn footer_fields_as(p: Payload, overlay: bool) -> Decoded<(usize, usize, u64, u64)> {
    let (header, footer) = match overlay {
        true => (OVERLAY_HEADER_MAGIC, OVERLAY_FOOTER_MAGIC),
        false => (HEADER_MAGIC, FOOTER_MAGIC),
    };
    if p.get(0..header.len().min(p.len()))? != header {
        return invalid("bad header magic");
    }
    let truncated = || Failure::Invalid("truncated footer".into());
    let copy = p.len().checked_sub(2).ok_or_else(truncated)?;
    let u16_of = |d: &[u8]| u16::from_le_bytes([d[0], d[1]]) as usize;
    let n = u16_of(p.get(copy..p.len())?);
    let (fields_start, archive_end) = copy
        .checked_sub(n)
        .and_then(|fields| Some((fields, fields.checked_sub(8).filter(|&end| end >= HEADER_MAGIC.len())?)))
        .ok_or_else(truncated)?;
    let c = p.get(archive_end..p.len())?;
    if c[..6] != footer || u16_of(&c[6..8]) != n {
        return invalid("bad footer");
    }
    let fields = &c[8..c.len() - 2];
    let mut at = 0;
    let (size_hint, metadata) = (leb(fields, &mut at)?, leb(fields, &mut at)?);
    if at != fields.len() || size_hint != (archive_end - HEADER_MAGIC.len()) as u64 {
        return invalid("bad footer");
    }
    Ok((fields_start, archive_end, size_hint, metadata))
}

/// What [`opened`] gives: an archive's blocks, its tree, its status, its journal points, its
/// archive-wide members (the segments' merged) and, of an overlay archive, the paths it clears
/// ([`Archive::overlay_cleared`]).
pub(crate) type Opened<'c> = (
    Blocks<'c>,
    Option<(Tree, Vec<ContentRef>)>,
    Option<Status>,
    Vec<JournalPoint>,
    tree::ArchiveExtra,
    Option<Vec<tree::Cleared>>,
);

/// The blocks of archive `c` (the payload of an encrypted one where `sealed`, salvaged where
/// `salvaging`), its tree, its status, its journal points and its archive-wide members: what
/// [`open_with`] opens, ended after the segment whose metadata block is at `upto` where it is
/// given.
pub(crate) fn opened<'c>(
    c: &'c [u8],
    sealed: bool,
    salvaging: bool,
    ends: impl Into<Ends>,
    runner: &dyn Runner,
) -> Decoded<Opened<'c>> {
    opened_with(c, sealed, salvaging, ends, None, runner)
}

/// [`opened`], each segment read told too, in `segments` where it is given.
pub(crate) fn opened_with<'c>(
    c: &'c [u8],
    sealed: bool,
    salvaging: bool,
    ends: impl Into<Ends>,
    mut segments: Option<&mut Vec<tree::SegmentInfo>>,
    runner: &dyn Runner,
) -> Decoded<Opened<'c>> {
    let ends = ends.into();
    let upto = ends.upto();
    // (an overlay archive read as far as it is without its base: a base failure then, spec S50)
    let overlay = c.starts_with(&OVERLAY_HEADER_MAGIC);
    let (fields_start, archive_end, size_hint, metadata) = fields_to(Payload::Plain(c), overlay, ends)?;
    // (salvaging an encrypted archive's payload, its blocks lost are spacer blocks, its size
    // hint block among them maybe: not required then)
    let d = &c[HEADER_MAGIC.len()..archive_end];
    let mut blocks = parse(d, 0, size_hint, metadata != 0, sealed && !salvaging, overlay, runner)?;
    if metadata != 0 {
        // (a place before the archive's start is none: not the last segment's none either)
        let at = usize::try_from(metadata).ok().and_then(|b| fields_start.checked_sub(b));
        if at.is_none() || blocks.segments.last().and_then(|s| s.metadata.as_ref()).map(|m| m.0) != at {
            return invalid("no metadata block where the footer points");
        }
    }
    let outputs: Vec<u64> = blocks
        .leaves
        .iter()
        .map(|l| if let LeafBlock::Formula { outputs, .. } = l.block { outputs } else { 1 })
        .collect();
    let mut lost = 0;
    // each segment's tree, then merged (spec, "Interpreting an archive")
    // (the metadata blocks' data, no longer held once read)
    let metas: Vec<(usize, Vec<u8>)> = blocks
        .segments
        .iter_mut()
        .filter_map(|s| s.metadata.as_mut().map(|(at, d)| (*at, std::mem::take(d))))
        .collect();
    let mut trees = Vec::with_capacity(metas.len());
    // (where the metadata block before each is: the end of the header magic, less 1, before the first)
    let mut prev = HEADER_MAGIC.len() - 1;
    let mut status = None;
    let mut journal = Vec::new();
    let mut archive = tree::ArchiveExtra::default();
    let mut ended = upto.is_none();
    if overlay && runner.base().is_none() {
        for (_, d) in &metas {
            tree::read(d)?;
        }
        return Err(Failure::Base("an overlay archive, and no base given".into()));
    }
    // (of an overlay archive, by segment: where its metadata block is, and what it gives)
    let mut given: Vec<(usize, tree::Given)> = Vec::new();
    for (k, (at, d)) in metas.into_iter().enumerate() {
        let m = tree::read(&d)?;
        drop(d);
        if k == 0 && m.entries.is_empty() {
            return invalid("the first segment of no entries");
        }
        status = Some(m.status);
        journal.extend(m.journal.iter().map(|(time, label)| JournalPoint {
            metadata: at,
            time: *time,
            label: label.clone(),
        }));
        let seg = &blocks.segments[k];
        let (first, end) = (seg.first, seg.end);
        // (salvaging, those there those the first offsets tell: the others lost with what follows)
        let to = |offsets: &[u64], at_: &[usize]| {
            (offsets.len() == at_.len() || salvaging && offsets.len() > at_.len())
                && offsets.iter().zip(at_).all(|(&o, &b)| at.checked_sub(o as usize) == Some(b))
        };
        let module_at: Vec<usize> = blocks.modules[first.modules..end.modules].iter().map(|m| m.at).collect();
        let resource_at: Vec<usize> = blocks.resources[first.resources..end.resources].iter().map(|r| r.at).collect();
        if !to(&m.modules, &module_at)
            || !to(&m.resources, &resource_at)
            || !to(&m.dictionaries, &blocks.dictionary_at[first.dictionaries..end.dictionaries])
        {
            return invalid("module, resource or dictionary offsets not those of the blocks");
        }
        // (a leaf of the segment's, by where it is: its outputs, and the dictionary of a file at it
        // checked)
        let mut leaf_at = |b: usize, dictionary: Option<u64>| -> Decoded<Option<(usize, Option<u64>)>> {
            let leaves = &blocks.leaves[first.leaves..end.leaves];
            let Some(leaf) = leaves.binary_search_by_key(&b, |l| l.at).ok().map(|l| first.leaves + l) else {
                return Ok(None);
            };
            let own = blocks.leaves[leaf].dictionary.map_or(0, |d| (d - first.dictionaries) as u64 + 1);
            if dictionary.is_some_and(|d| d != own) {
                return invalid("a file's dictionary not that of its leaf block");
            }
            Ok(Some((leaf, Some(outputs[leaf]))))
        };
        let (told, points) = (m.status, segments.is_some().then(|| m.journal.clone()));
        let own = m.archive.clone();
        archive.merge(m.archive.clone());
        trees.push(tree_of(m, at, prev, &mut leaf_at, outputs.len(), salvaging.then_some(&mut lost), None)?);
        if overlay {
            given.push((at, tree::Given::of(trees.last().expect("just pushed"))));
        }
        if let (Some(all), Some(journal)) = (segments.as_deref_mut(), points) {
            let tree = trees.last().expect("just pushed").clone();
            all.push(tree::SegmentInfo { tree, status: told, journal, archive: own });
        }
        prev = at;
        if upto == Some(at) {
            ended = true;
            break;
        }
    }
    if !ended {
        return invalid("no metadata block where the archive is to end");
    }
    // (an external import of a path a segment before it gave: invalid, O27, O28)
    for i in blocks.imports.iter().filter(|i| i.external) {
        let before = i.prior.map_or(0, |p| given.iter().position(|g| g.0 == p).map_or(given.len(), |k| k + 1));
        if given[..before].iter().any(|g| g.1.gives(&i.path)) {
            return invalid("an external import of a path a segment before it gave");
        }
    }
    let cleared = overlay.then(|| given.into_iter().flat_map(|g| g.1.cleared()).collect());
    let tree = match trees.len() {
        0 => None,
        1 => trees.pop().map(|t| (t.tree, t.refs)),
        _ => Some(tree::merge(trees)),
    };
    // (the leaves lost, after those there: never where they are, never with a dictionary)
    for _ in 0..lost {
        blocks.leaves.push(LeafRecord { block: LeafBlock::Lost, at: usize::MAX, dictionary: None });
        blocks.sizes.leaves.push(0);
    }
    Ok((blocks, tree, status, journal, archive, cleared))
}

impl<'c, 'n> Archive<'c, 'n> {
    /// The journal points of the archive's segments (spec, "`journal`"), in the order of the
    /// segments and, in a segment, of the times. Of an archive opened for some paths alone, only
    /// those of the segments read.
    pub fn journal(&self) -> &[JournalPoint] {
        &self.journal
    }

    /// Of an overlay archive opened whole, the paths its segments clear of the base (spec,
    /// "Merging segments"), in the order of the segments: where any gives a node other than a
    /// directory, which replaces what is there (and all under it) in its place, or a tombstone
    /// (told so), which takes it away. Applied to a base, these are done, then the archive's
    /// tree merged into what is left ([`crate::interpret::overlaid`]).
    pub fn overlay_cleared(&self) -> Option<&[tree::Cleared]> {
        self.cleared.as_deref()
    }

    /// Its archive-wide members (`archive-comment`, `archive-label`, extension keys), its
    /// segments' merged: of the metadata blocks read (opened for some paths alone, those read
    /// back from the last as far as they were needed).
    pub fn archive_extra(&self) -> &tree::ArchiveExtra {
        &self.archive
    }

    /// Where the metadata block of each segment is, from the archive's header magic, in the
    /// order of the segments (as [`JournalPoint::metadata`]: what [`open_upto`] takes); none
    /// where the archive has no metadata block.
    pub fn segment_metadata(&self) -> Decoded<Vec<usize>> {
        Ok(self.parsed()?.segments.iter().filter_map(|s| s.metadata.as_ref().map(|m| m.0)).collect())
    }

    /// The archive's blocks, all of them read (where they are not yet, now, as [`open`] reads
    /// them).
    pub(crate) fn parsed(&self) -> Decoded<&Blocks<'c>> {
        match &self.kept {
            Archived::Parsed(b) => Ok(b.as_ref()),
            Archived::Indexed(i) => i.parsed(self.tree.as_ref().map(|t| &t.1), self.runner),
        }
    }

    /// The tree, where the archive has a metadata block.
    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_ref().map(|t| &t.0)
    }

    /// What its last segment's metadata block tells of the writing it ends (`segment-status`;
    /// none where it has no metadata block): whether that writing completed, or what it left out.
    /// An archive whose footer was made again after a metadata block telling nothing may have been
    /// cut short after it, segments after it lost whole.
    pub fn status(&self) -> Option<Status> {
        self.status
    }

    /// Has leaves evaluated at once only while their weights fit in `budget` beside what the
    /// rest of the process holds of it (or one alone, of those of this evaluation), taken in
    /// their order but for those of long work on a thread, first, and those going before one
    /// waiting for room (`Gate`): the weight of a leaf is the most bytes its evaluation holds
    /// at once, as its formula tells (its literals and slices, the inputs and outputs of an
    /// application as it is made, and its memory limit). None by default.
    pub fn set_budget(&mut self, budget: &'n Budget) {
        self.budget = Some(budget);
    }

    /// Lets go of the pages of the archive's blocks once they are read (decoded) in evaluating
    /// ([`aqr_common::pages::let_go`]): an archive mapped from its file, read back to be verified,
    /// so that it is not all resident by the end.
    ///
    /// # Safety
    ///
    /// The archive's bytes are a mapping, read only, of a file (not memory of its own: pages
    /// let go of read as zeros there).
    pub unsafe fn let_go_read(&mut self) {
        self.let_go = true;
    }

    /// Tells `tell` how far the evaluation of the leaves is as it goes (none: tells nothing).
    pub fn on_progress(&mut self, tell: Option<Telling>) {
        self.tell = tell;
    }

    /// Has the evaluation of each leaf (by its index) told of as of item `items[i]` to
    /// [`aqr_common::trace`] (a content, say; none past them).
    pub fn set_items(&mut self, items: Vec<Option<usize>>) {
        self.items = items;
    }

    /// The number of contents of the tree's files.
    pub fn contents_len(&self) -> usize {
        self.tree.as_ref().map_or(0, |t| t.1.len())
    }

    /// The number of leaf blocks.
    pub fn leaves_len(&self) -> usize {
        match &self.kept {
            Archived::Parsed(b) => b.leaves.len(),
            Archived::Indexed(i) => i.leaves_len(),
        }
    }

    /// The bytes of the outputs of formula block `l` (by index among the leaf blocks), as its
    /// program tells them.
    pub(crate) fn formula_len(&self, l: usize) -> Decoded<u64> {
        let blocks = self.parsed()?;
        let leaf = &blocks.leaves[l].block;
        let &LeafBlock::Formula { data, .. } = leaf else { return invalid("not a formula block") };
        let d = blocks.formula_data(data)?;
        let mut used = vec![false; blocks.non_leaf.len()];
        let p = blocks.program(leaf, &d, &self.loaded, self.runner, &mut used)?;
        Ok(p.weight(&vec![0; blocks.modules.len()]).1)
    }

    /// Where leaf block `l` starts in the archive (from its header magic).
    pub fn leaf_position(&self, l: usize) -> Option<usize> {
        match &self.kept {
            Archived::Parsed(b) => b.leaves.get(l).map(|r| r.at),
            Archived::Indexed(i) => i.leaf_position(l),
        }
    }

    /// The bytes of content `c` of the tree, as its metadata block tells.
    pub fn content_size(&self, c: usize) -> Option<u64> {
        self.tree.as_ref()?.1.get(c).map(|r| r.2)
    }

    /// The leaf (by its index among the leaf blocks) of content `c` of the tree.
    pub fn leaf_of(&self, c: usize) -> Option<usize> {
        self.tree.as_ref()?.1.get(c).map(|r| r.0)
    }

    /// Where content `c` of the tree is: its leaf (as [`Archive::leaf_of`]), the output of that
    /// leaf it is, and its bytes (as [`Archive::content_size`]). Of the outputs that
    /// [`Archive::each_leaf_only`] gives, a content is the one so numbered, of the size so told
    /// where the leaf is as its metadata block has it.
    pub fn content_at(&self, c: usize) -> Option<(usize, usize, u64)> {
        self.tree.as_ref()?.1.get(c).copied()
    }

    /// Evaluates every leaf, at once on up to `threads` threads, giving `f` each one's outputs
    /// (by its index among the leaf blocks) as it is evaluated. The first failure, in the order
    /// of the leaves, is returned (as is one of `f`); the others may have been given theirs.
    pub fn leaves(&self, threads: usize, f: impl Fn(usize, Vec<Vec<u8>>) -> Decoded<()> + Sync) -> Decoded<()> {
        self.each_leaf(threads, |i, r| f(i, r?))
    }

    /// [`Archive::leaves`], giving `f` each leaf's failure too (that of reading the formula
    /// blocks, before any is evaluated, is returned).
    pub fn each_leaf(
        &self,
        threads: usize,
        f: impl Fn(usize, Decoded<Vec<Vec<u8>>>) -> Decoded<()> + Sync,
    ) -> Decoded<()> {
        self.each_leaf_into(threads, None, None, &f)
    }

    /// [`Archive::each_leaf`] of the leaves (by index) marked in `only`: the others not evaluated,
    /// nor their formula blocks read, nor the non-leaf blocks only they slice decoded.
    pub fn each_leaf_only(
        &self,
        threads: usize,
        only: &[bool],
        f: impl Fn(usize, Decoded<Vec<Vec<u8>>>) -> Decoded<()> + Sync,
    ) -> Decoded<()> {
        self.each_leaf_into(threads, Some(only), None, &f)
    }

    /// The file of an archive of a single file, written to `sink` as it is evaluated: of a
    /// single leaf, a formula's output is not held whole, but written as its pieces are pulled
    /// (`eval::run`). Returns its length.
    pub fn write_file(&self, threads: usize, sink: &mut Sink) -> Decoded<u64> {
        if self.tree.is_some() {
            return invalid("an archive of a tree");
        }
        let mut n = 0u64;
        if self.parsed()?.leaves.len() != 1 {
            let Value::File(d) = self.value(threads)? else { unreachable!("an archive of a single file") };
            sink(&d)?;
            return Ok(d.len() as u64);
        }
        let mut counted = |d: &[u8]| {
            n += d.len() as u64;
            sink(d)
        };
        let streaming: Mutex<&mut Sink> = Mutex::new(&mut counted);
        self.each_leaf_into(threads, None, Some(&streaming), &|_, outputs| {
            let mut sink = streaming.lock().unwrap();
            outputs?.iter().try_for_each(|d| sink(d))
        })?;
        Ok(n)
    }

    /// [`Archive::write_file`] of the leaves from `from` on (by index among the leaf blocks, those
    /// before written already), in order: the outputs of a leaf that `has` (by where its block
    /// starts, [`Archive::leaf_position`]) taken of `get` rather than evaluated (as they were
    /// before: [`crate::incoming::Speculation`]), the others evaluated, held until those before
    /// them are written; one alone left to evaluate, its formula's output not held whole but
    /// written as it is pulled. Returns the bytes written.
    pub fn write_file_after(
        &self,
        threads: usize,
        from: usize,
        has: &(dyn Fn(usize) -> bool + Sync),
        get: &(dyn Fn(usize) -> Decoded<Vec<Vec<u8>>> + Sync),
        sink: &mut Sink,
    ) -> Decoded<u64> {
        if self.tree.is_some() {
            return invalid("an archive of a tree");
        }
        let blocks = self.parsed()?;
        let at: Vec<usize> = blocks.leaves.iter().map(|r| r.at).collect();
        let n = at.len();
        let missing: Vec<bool> = (0..n).map(|l| l >= from && !has(at[l])).collect();
        let mut written = 0u64;
        let mut counted = |d: &[u8]| {
            written += d.len() as u64;
            sink(d)
        };
        // (the next leaf to write, and those evaluated before it is)
        let state: Mutex<Pending> = Mutex::new((from, Default::default()));
        let emit = |sink: &mut Sink, state: &mut Pending| -> Decoded<()> {
            while state.0 < n {
                let l = state.0;
                let outputs = match missing[l] {
                    false => get(at[l])?,
                    true => match state.1.remove(&l) {
                        Some(o) => o,
                        None => break,
                    },
                };
                outputs.iter().try_for_each(|d| sink(d))?;
                state.0 += 1;
            }
            Ok(())
        };
        let streaming: Mutex<&mut Sink> = Mutex::new(&mut counted);
        emit(&mut **streaming.lock().unwrap(), &mut state.lock().unwrap())?;
        let left = missing.iter().filter(|&&m| m).count();
        if left == 1 {
            // (written as it is evaluated, those before it written already)
            let only = missing.clone();
            self.each_leaf_into(threads, Some(&only), Some(&streaming), &|l, outputs| {
                outputs?.iter().try_for_each(|d| (**streaming.lock().unwrap())(d))?;
                state.lock().unwrap().0 = l + 1;
                Ok(())
            })?;
        } else if left > 1 {
            self.each_leaf_into(threads, Some(&missing), None, &|l, outputs| {
                let mut st = state.lock().unwrap();
                st.1.insert(l, outputs?);
                emit(&mut **streaming.lock().unwrap(), &mut st)
            })?;
        }
        emit(&mut **streaming.lock().unwrap(), &mut state.lock().unwrap())?;
        Ok(written)
    }

    /// The content hashes of the outputs of an archive without a metadata block, in order (of
    /// the leaves, and of each leaf's outputs), each with the checksums its formula block takes
    /// of it: [`Archive::hashed_leaves`], None where any leaf's is not told.
    pub fn hashed(
        &self,
        records: &dyn crate::chash::Records,
        identify: &dyn Fn(&[u8]) -> Option<String>,
        threads: usize,
    ) -> Decoded<Option<Vec<crate::chash::Hashed>>> {
        if self.tree.is_some() {
            return invalid("an archive of a tree");
        }
        let leaves = self.hashed_leaves(records, identify, threads)?;
        Ok(leaves.into_iter().collect::<Option<Vec<_>>>().map(|l| l.concat()))
    }

    /// The content hashes of each leaf's outputs, each with the checksums its formula block takes
    /// of it, worked out without running a module where `records` tell the applications' outputs
    /// by the hashes of their inputs (of their modules as `identify` tells them by their Wasm
    /// modules), the blocks decoded on up to `threads` threads: see `eval`'s `hashed`. None
    /// for a leaf whose are not told so.
    pub fn hashed_leaves(
        &self,
        records: &dyn crate::chash::Records,
        identify: &dyn Fn(&[u8]) -> Option<String>,
        threads: usize,
    ) -> Decoded<Vec<Option<Vec<crate::chash::Hashed>>>> {
        use crate::chash::Ch;
        let blocks = self.parsed()?;
        let mut used = vec![false; blocks.non_leaf.len()];
        let env = |leaf: &LeafBlock| blocks.env(leaf, &self.loaded, self.runner);
        let formulas: Vec<Option<Vec<u8>>> = (blocks.leaves.iter())
            .map(|leaf| match leaf.block {
                LeafBlock::Formula { data, .. } => blocks.formula_data(data).map(Some),
                _ => Ok(None),
            })
            .collect::<Decoded<_>>()?;
        let programs: Vec<Option<Program>> = (blocks.leaves.iter().zip(&formulas))
            .map(|(leaf, d)| match (&leaf.block, d) {
                (&LeafBlock::Formula { outputs, .. }, Some(d)) => {
                    let (env, end) = env(&leaf.block);
                    read(d, outputs, &env, end, &mut used).map(Some)
                }
                _ => Ok(None),
            })
            .collect::<Decoded<_>>()?;
        let mut refs = vec![0; blocks.non_leaf.len()];
        for p in programs.iter().flatten() {
            for insn in &p.insns {
                if let &Insn::Slice { block, .. } = insn {
                    refs[p.blocks[block]] += 1;
                }
            }
        }
        let tally = Tally { tell: None, decompressed: AtomicU64::new(0), evaluated: AtomicU64::new(0), totals: (0, 0) };
        let contents = Contents {
            need: vec![u64::MAX; refs.len()],
            refs: refs.into_iter().map(AtomicUsize::new).collect(),
            data: blocks.non_leaf.iter().map(|n| Waited::new(slot(&n.item))).collect(),
            pointed: blocks.non_leaf.iter().map(|n| n.item.pointed()).collect(),
            imported: None,
            dictionaries: &blocks.dictionaries,
            tally: &tally,
            let_go: self.let_go,
            sealed: self.sealed,
        };
        let non_leaf: Vec<_> = blocks.non_leaf.iter().map(|n| (n.item.data, n.item.zstd, n.item.dict)).collect();
        let mut out = Vec::new();
        for (leaf, p) in blocks.leaves.iter().zip(&programs) {
            let leaf = &leaf.block;
            out.push(match (leaf, p) {
                (&LeafBlock::Stored(raw, zstd, checked, dict), _) => {
                    contents.ensure(raw)?;
                    let d = decoded_with(raw, zstd, checked, dict.map(|d| &blocks.dictionaries[d]))?;
                    contents.read(raw);
                    Some(vec![(Ch::of(&d), Vec::new())])
                }
                (LeafBlock::Formula { .. }, Some(p))
                    if p.blocks.iter().any(|&o| blocks.non_leaf[o].item.import.is_some()) =>
                {
                    None
                }
                (LeafBlock::Formula { .. }, Some(p)) => eval::hashed(
                    p,
                    &env(leaf).0,
                    &contents,
                    &non_leaf,
                    &blocks.dictionaries,
                    records,
                    identify,
                    threads,
                )?,
                _ => return invalid("a file whose block is lost"),
            });
        }
        Ok(out)
    }

    /// The XXH64 ([`checksum`]) each content of the tree is to have as its leaf block tells it,
    /// nothing evaluated: the checksum of a leaf data block's content, the output checksum of a
    /// formula block's output; none where there is neither (or the formula block does not read).
    pub fn content_sums(&self) -> Decoded<Vec<Option<u64>>> {
        let Some((_, refs)) = &self.tree else { return invalid("an archive of a single file") };
        let blocks = self.parsed()?;
        let mut used = vec![false; blocks.non_leaf.len()];
        let mut of_leaf: HashMap<usize, Vec<Option<u64>>> = HashMap::new();
        let mut out = Vec::with_capacity(refs.len());
        for &(l, o, _) in refs {
            let sums = of_leaf.entry(l).or_insert_with(|| match blocks.leaves[l].block {
                LeafBlock::Stored(d, _, true, _) => {
                    vec![d.len().checked_sub(8).map(|e| u64::from_le_bytes(d[e..].try_into().unwrap()))]
                }
                ref leaf @ LeafBlock::Formula { data, .. } => {
                    // (errors swallowed: a leaf whose formula does not read has no sums)
                    let Ok(d) = blocks.formula_data(data) else { return Vec::new() };
                    (blocks.program(leaf, &d, &self.loaded, self.runner, &mut used))
                        .map(|p| p.output_sums())
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            });
            out.push(sums.get(o).copied().flatten());
        }
        Ok(out)
    }

    /// Of each content of the tree where `only` (by content) tells, the ranges of non-leaf data
    /// blocks its leaf's formula makes it of ([`Sourced`]), as far as its instructions tell,
    /// nothing evaluated (none of a leaf data block's content, nor of a formula block that does
    /// not read): those a data pointer block of a later segment may point to (spec, "Data pointer
    /// block"), as the source of a patch of what took its place. A range of an item of a data
    /// pointer block is told as of the block it points to; one of an import is left out.
    pub fn content_sources(&self, only: &[bool]) -> Decoded<Vec<Option<Vec<Sourced>>>> {
        let Some((_, refs)) = &self.tree else { return invalid("an archive of a single file") };
        let blocks = self.parsed()?;
        let mut used = vec![false; blocks.non_leaf.len()];
        let mut of_leaf: HashMap<usize, Option<Vec<super::program::Ranges>>> = HashMap::new();
        // (of each item, the block it is: its segment, ordinal, size and checksum)
        let block_of = |o: usize| -> Option<(usize, usize, u64, u64, u64)> {
            let item = &blocks.non_leaf.get(o)?.item;
            if item.import.is_some() {
                return None;
            }
            let (segment, ordinal) = match item.pointer {
                Some(p) => {
                    let s = p.segment.checked_sub(usize::try_from(p.back).ok()?.checked_add(1)?)?;
                    (s, usize::try_from(p.ordinal).ok()?)
                }
                None => {
                    let s = blocks.segments.partition_point(|s| s.end.non_leaf <= o);
                    (s, o - blocks.segments.get(s)?.first.non_leaf)
                }
            };
            let target = blocks.segments.get(segment)?.first.non_leaf + ordinal;
            let size = decoded_len(item.data, item.zstd).ok()?;
            let sum = item.data.len().checked_sub(8).map(|e| u64::from_le_bytes(item.data[e..].try_into().unwrap()))?;
            Some((target, segment, size, sum, ordinal as u64))
        };
        let mut out = Vec::with_capacity(refs.len());
        for (c, &(l, o, _)) in refs.iter().enumerate() {
            if !only.get(c).copied().unwrap_or(false) {
                out.push(None);
                continue;
            }
            let sources = of_leaf.entry(l).or_insert_with(|| match blocks.leaves[l].block {
                ref leaf @ LeafBlock::Formula { data, .. } => {
                    let d = blocks.formula_data(data).ok()?;
                    let p = blocks.program(leaf, &d, &self.loaded, self.runner, &mut used).ok()?;
                    let sources = p.output_sources();
                    Some(
                        sources
                            .into_iter()
                            .map(|v| v.into_iter().map(|(b, s, n)| (p.blocks[b], s, n)).collect())
                            .collect(),
                    )
                }
                _ => None,
            });
            out.push(sources.as_ref().and_then(|s| s.get(o)).map(|ranges| {
                (ranges.iter())
                    .filter_map(|&(item, start, len)| {
                        let (item, segment, size, sum, ordinal) = block_of(item)?;
                        Some(Sourced { item, segment, ordinal, size, sum, start, len })
                    })
                    .collect()
            }));
        }
        Ok(out)
    }

    /// The content of non-leaf item `item` (by its index among all, as [`Sourced::item`] tells),
    /// a non-leaf data block's.
    pub fn item_content(&self, item: usize) -> Decoded<Vec<u8>> {
        let blocks = self.parsed()?;
        let Some(r) = blocks.non_leaf.get(item) else { return invalid("no such item") };
        let t = &r.item;
        if t.import.is_some() || t.pointer.is_some() {
            return invalid("an item not of a non-leaf data block");
        }
        decoded_with(t.data, t.zstd, true, t.dict.map(|d| &blocks.dictionaries[d]))
    }

    /// Where the block of non-leaf item `item` (as [`Archive::item_content`] takes it) is in `c`,
    /// the archive opened ([`ItemAt`]).
    pub fn item_at(&self, c: &[u8], item: usize) -> Decoded<ItemAt> {
        let blocks = self.parsed()?;
        let Some(r) = blocks.non_leaf.get(item) else { return invalid("no such item") };
        let t = &r.item;
        if t.import.is_some() || t.pointer.is_some() {
            return invalid("an item not of a non-leaf data block");
        }
        let start = (t.data.as_ptr() as usize).wrapping_sub(c.as_ptr() as usize);
        if start > c.len() || c.len() - start < t.data.len() {
            return invalid("an item not of the archive given");
        }
        let dictionary = match t.dict {
            None => None,
            Some(d) => {
                let at = blocks.dictionary_at[d];
                let Some((_, end)) = locate::block_at(c, at) else { return invalid("a dictionary block not there") };
                Some(at..end)
            }
        };
        Ok(ItemAt { data: start..start + t.data.len(), dictionary, zstd: t.zstd })
    }

    /// The archive's segments, one for each metadata block (one where there is none).
    pub fn segments_len(&self) -> Decoded<usize> {
        Ok(self.parsed()?.segments.len())
    }

    /// How far the archive conforms to the archival profile (spec, "Archival profile"), as its
    /// blocks tell: its leaf data blocks without a checksum, and its formula blocks with an output
    /// no Checksum instruction covers (every formula block read).
    pub fn archival(&self) -> Decoded<Archival> {
        let blocks = self.parsed()?;
        let mut a = Archival::default();
        let mut used = vec![false; blocks.non_leaf.len()];
        for leaf in blocks.leaves.iter().map(|l| &l.block) {
            match *leaf {
                LeafBlock::Stored(_, _, checked, _) => a.unchecked_leaves += !checked as usize,
                LeafBlock::Lost | LeafBlock::Unread | LeafBlock::Bad(_) => {}
                LeafBlock::Formula { data, .. } => {
                    let d = blocks.formula_data(data)?;
                    let p = blocks.program(leaf, &d, &self.loaded, self.runner, &mut used)?;
                    a.unchecked_formulas += !p.output_sums().iter().all(Option::is_some) as usize;
                }
            }
        }
        Ok(a)
    }

    /// What each formula block of the archive costs to evaluate ([`FormulaCost`]), in order.
    pub fn formula_costs(&self) -> Decoded<Vec<FormulaCost>> {
        let blocks = self.parsed()?;
        let mut out = Vec::new();
        let mut used = vec![false; blocks.non_leaf.len()];
        let item_len = |o: usize| {
            let n = &blocks.non_leaf[o].item;
            match n.import {
                Some(i) => blocks.imports[i].size,
                None => decoded_len(n.data, n.zstd).unwrap_or(0),
            }
        };
        for (l, leaf) in blocks.leaves.iter().map(|l| &l.block).enumerate() {
            if let LeafBlock::Formula { data, .. } = *leaf {
                let d = blocks.formula_data(data)?;
                let p = blocks.program(leaf, &d, &self.loaded, self.runner, &mut used)?;
                let mut c = p.cost(&item_len);
                (c.leaf, c.stored, c.data) = (l, blocks.formulas[data].data.len() as u64, d.len() as u64);
                out.push(c);
            }
        }
        Ok(out)
    }

    /// [`Archive::each_leaf`], a leaf of a formula written to `sink` as it is evaluated where
    /// it is given ([`eval::run`]): `f` given no output of it then. Where `only` is given, the
    /// leaves (by index) not marked there are not evaluated, nor their formula blocks read, nor
    /// the non-leaf blocks only they slice decoded.
    pub(crate) fn each_leaf_into(
        &self,
        threads: usize,
        only: Option<&[bool]>,
        sink: Option<&Mutex<&mut Sink>>,
        f: &(dyn Fn(usize, Decoded<Vec<Vec<u8>>>) -> Decoded<()> + Sync),
    ) -> Decoded<()> {
        // (of an archive indexed, those of the leaves taken alone read)
        let partial;
        let blocks = match (&self.kept, only) {
            (Archived::Indexed(i), Some(o)) => {
                let picked: Vec<usize> = (0..i.leaves_len()).filter(|&l| o.get(l) == Some(&true)).collect();
                partial = i.blocks_for(&picked, self.runner);
                &partial
            }
            _ => self.parsed()?,
        };
        // the leaves evaluated, in order
        let taken = |i: usize| only.is_none_or(|o| o.get(i) == Some(&true));
        let picked: Vec<usize> = (0..blocks.leaves.len()).filter(|&i| taken(i)).collect();
        // the formula blocks of those read first (every one where all are, the archive checked
        // then for non-leaf blocks no formula refers to): a non-leaf block is dropped once nothing
        // is to slice it
        let mut used = vec![false; blocks.non_leaf.len()];
        let env = |leaf: &LeafBlock| blocks.env(leaf, &self.loaded, self.runner);
        let formulas = blocks
            .leaves
            .iter()
            .enumerate()
            .map(|(i, leaf)| match leaf.block {
                LeafBlock::Formula { data, .. } if taken(i) => {
                    match blocks.formulas.get(data).and_then(|f| f.decoded.as_deref()) {
                        Some(d) => Ok(Some(std::borrow::Cow::Borrowed(d))),
                        None => blocks.formula_data(data).map(|d| Some(std::borrow::Cow::Owned(d))),
                    }
                }
                _ => Ok(None),
            })
            .collect::<Vec<Decoded<_>>>();
        let programs = blocks
            .leaves
            .iter()
            .map(|l| &l.block)
            .zip(&formulas)
            .map(|(leaf, d)| match (leaf, d) {
                (&LeafBlock::Formula { outputs, .. }, Ok(Some(d))) => {
                    let (env, end) = env(leaf);
                    read(d, outputs, &env, end, &mut used).map(Some)
                }
                (_, Err(e)) => Err(e.clone()),
                _ => Ok(None),
            })
            .collect::<Vec<Decoded<_>>>();
        // (a formula block that does not read is its leaf's failure, the others evaluated as they
        // are: a file damaged loses itself alone)
        let mut failed: Vec<Option<Failure>> = Vec::with_capacity(programs.len());
        let programs: Vec<Option<Program>> = programs
            .into_iter()
            .map(|p| {
                failed.push(p.as_ref().err().cloned());
                p.ok().flatten()
            })
            .collect();
        // (a non-leaf block of a formula block failing or lost not referenced)
        if failed.iter().any(Option::is_some) || blocks.leaves.iter().any(|l| matches!(l.block, LeafBlock::Lost)) {
            used.fill(true);
        }
        if only.is_none() && used.contains(&false) {
            return invalid("a non-leaf block no formula block references");
        }
        let mut refs = vec![0; blocks.non_leaf.len()];
        // (of some contents alone, each block decoded only as far as their slices reach: all of
        // it where every content is taken, for its checksum to be checked)
        let mut need = vec![if only.is_some() { 0 } else { u64::MAX }; blocks.non_leaf.len()];
        for p in picked.iter().filter_map(|&i| programs[i].as_ref()) {
            for insn in &p.insns {
                if let &Insn::Slice { block, start, len } = insn {
                    refs[p.blocks[block]] += 1;
                    let n = &mut need[p.blocks[block]];
                    *n = (*n).max(start.saturating_add(len));
                }
            }
        }
        // by leaf, its weight, the bytes of its outputs and of its work on a thread
        let slots: Vec<u64> = blocks.modules.iter().map(|m| m.src.wasm(self.runner).map_or(0, task_slots)).collect();
        let (mut weights, mut lens, mut serial) = (Vec::new(), Vec::new(), Vec::new());
        for (leaf, p) in blocks.leaves.iter().map(|l| &l.block).zip(&programs) {
            let (w, l, t) = match (leaf, p) {
                (&LeafBlock::Stored(d, zstd, checked, _), _) => {
                    let n = stored_len(d, zstd, checked);
                    (n, n, 0)
                }
                (&LeafBlock::Formula { modules, segment, .. }, Some(p)) => {
                    p.weight(&slots[blocks.segments[segment].first.modules..modules])
                }
                _ => (0, 0, 0),
            };
            weights.push(w);
            lens.push(l);
            serial.push(t);
        }
        // the leaves of long work on a thread first, the longest first, for it to be done beside
        // the others; the others in their order
        // (by their places among those picked)
        let long_serial = LONG_SERIAL.get();
        let long = |k: &usize| serial[picked[*k]] >= long_serial;
        let mut order: Vec<usize> = (0..picked.len()).filter(long).collect();
        order.sort_by_key(|&k| std::cmp::Reverse(serial[picked[k]]));
        order.extend((0..picked.len()).filter(|k| !long(k)));
        let stored = picked.iter().map(|&i| match blocks.leaves[i].block {
            LeafBlock::Stored(d, ..) => d.len() as u64,
            _ => 0,
        });
        let sliced = blocks.non_leaf.iter().zip(&refs).filter(|(_, n)| **n > 0).map(|(b, _)| b.item.data.len() as u64);
        let data_len = stored.sum::<u64>() + sliced.sum::<u64>();
        let tally = Tally {
            tell: self.tell.as_deref(),
            decompressed: AtomicU64::new(0),
            evaluated: AtomicU64::new(0),
            totals: (data_len, picked.iter().fold(0u64, |a, &i| a.saturating_add(lens[i]))),
        };
        tally.add(0, 0);
        // (the imports sliced, resolved as they are first sliced)
        let imports = Imports::new(self, blocks, &refs, threads);
        let imported = |o: usize| imports.get(o);
        let contents = Contents {
            need,
            refs: refs.into_iter().map(AtomicUsize::new).collect(),
            data: blocks.non_leaf.iter().map(|n| Waited::new(slot(&n.item))).collect(),
            pointed: blocks.non_leaf.iter().map(|n| n.item.pointed()).collect(),
            imported: Some(&imported),
            dictionaries: &blocks.dictionaries,
            tally: &tally,
            let_go: self.let_go,
            sealed: self.sealed,
        };
        let weights: Vec<u64> = picked.iter().map(|&i| weights[i]).collect();
        let gate = Gate::new(self.budget, &weights, order);
        let programs: Vec<Mutex<Option<Program>>> = programs.into_iter().map(Mutex::new).collect();
        // each leaf on a worker of its own, which is given back as it is done, for those still
        // running to take for their own work (a stream that takes long alone)
        let done = aqr_common::pool::dispatch_any(
            picked.len(),
            threads,
            || {
                let _w = aqr_common::trace::wait("budget");
                gate.next()
            },
            |k, _admitted| {
                let i = picked[k];
                let (_s, _i) =
                    (aqr_common::trace::span("leaf"), aqr_common::trace::item(self.items.get(i).copied().flatten()));
                tally.step(Step::Started(i));
                let outputs = match blocks.leaves[i].block {
                    _ if failed[i].is_some() => Err(failed[i].clone().expect("a failure")),
                    LeafBlock::Lost => invalid("a file whose block is lost"),
                    LeafBlock::Bad(ref e) => Err(e.clone()),
                    LeafBlock::Unread => unreachable!("a leaf taken"),
                    LeafBlock::Stored(raw, zstd, checked, dict) => {
                        let d = contents
                            .ensure(raw)
                            .and_then(|()| decoded_with(raw, zstd, checked, dict.map(|d| &blocks.dictionaries[d])));
                        contents.read(raw);
                        tally.add(raw.len() as u64, 0);
                        d.map(|d| vec![d])
                    }
                    ref leaf @ LeafBlock::Formula { .. } => {
                        let p = programs[i].lock().unwrap().take().expect("each leaf once");
                        let env = env(leaf).0;
                        match sink {
                            Some(sink) => eval::run(p, &env, &contents, Some(&mut **sink.lock().unwrap()), threads),
                            None => eval::run(p, &env, &contents, None, threads),
                        }
                    }
                };
                tally.add(0, lens[i]);
                let r = f(i, outputs);
                tally.step(Step::Ended(i));
                r
            },
        );
        done.into_iter().collect()
    }

    /// What the archive holds, its leaves evaluated as [`Archive::leaves`] does.
    pub fn value(&self, threads: usize) -> Decoded<Value> {
        match self.tree() {
            None => {
                let leaves: Mutex<Vec<Option<Vec<Vec<u8>>>>> =
                    Mutex::new((0..self.leaves_len()).map(|_| None).collect());
                self.leaves(threads, |i, outputs| {
                    leaves.lock().unwrap()[i] = Some(outputs);
                    Ok(())
                })?;
                // the first leaf as it is
                let mut out = Vec::new();
                for d in leaves.into_inner().unwrap().into_iter().flatten().flatten() {
                    if out.is_empty() {
                        out = d;
                    } else {
                        out.extend_from_slice(&d);
                    }
                }
                Ok(Value::File(out))
            }
            Some(t) => {
                let files: Mutex<Vec<Vec<u8>>> = Mutex::new(vec![Vec::new(); self.contents_len()]);
                self.contents(threads, |c, d| {
                    files.lock().unwrap()[c] = d;
                    Ok(())
                })?;
                Ok(Value::Tree(Box::new(t.clone()), files.into_inner().unwrap()))
            }
        }
    }

    /// Evaluates every leaf as [`Archive::leaves`] does, giving `f` each content of the tree
    /// (by [`EntryNode::File`]) once, as it is evaluated; checked against the size of its files.
    pub fn contents(&self, threads: usize, f: impl Fn(usize, Vec<u8>) -> Decoded<()> + Sync) -> Decoded<()> {
        self.contents_of(threads, None, f)
    }

    /// [`Archive::contents`] of the contents marked in `only` alone (by content; all where
    /// `None`): only the leaves of those evaluated, and only the non-leaf blocks they slice
    /// decoded. The other contents of those leaves are not given.
    pub fn contents_of(
        &self,
        threads: usize,
        only: Option<&[bool]>,
        f: impl Fn(usize, Vec<u8>) -> Decoded<()> + Sync,
    ) -> Decoded<()> {
        let Some((_, refs)) = &self.tree else { return invalid("an archive of a single file") };
        let wanted = |c: usize| only.is_none_or(|o| o.get(c) == Some(&true));
        // by leaf, its outputs taken: output, content, size
        let mut of: Vec<Vec<(usize, usize, u64)>> = vec![Vec::new(); self.leaves_len()];
        refs.iter().enumerate().filter(|&(c, _)| wanted(c)).for_each(|(c, &(l, o, n))| of[l].push((o, c, n)));
        let leaves: Option<Vec<bool>> = only.map(|_| of.iter().map(|o| !o.is_empty()).collect());
        self.each_leaf_into(threads, leaves.as_deref(), None, &|i, outputs| {
            let mut outputs = outputs?;
            for &(o, c, n) in &of[i] {
                let Some(d) = outputs.get_mut(o).map(std::mem::take) else {
                    return invalid("a file or a fork of an output its leaf block does not have");
                };
                if d.len() as u64 != n {
                    return invalid("a file of another size than its entry's");
                }
                f(c, d)?;
            }
            Ok(())
        })
    }

    /// Evaluates every leaf, giving `f` each content of the tree (by [`EntryNode::File`]) once,
    /// or the failure of its leaf (or of its size): as [`Archive::contents`], but every leaf
    /// evaluated whatever the others give, as salvaging wants (a failure of reading the formula
    /// blocks, before any is evaluated, and one of `f`, is returned).
    pub fn each_content(
        &self,
        threads: usize,
        f: impl Fn(usize, Decoded<Vec<u8>>) -> Decoded<()> + Sync,
    ) -> Decoded<()> {
        let Some((_, refs)) = &self.tree else { return invalid("an archive of a single file") };
        // by leaf, its outputs taken: output, content, size
        let mut of: Vec<Vec<(usize, usize, u64)>> = vec![Vec::new(); self.leaves_len()];
        refs.iter().enumerate().for_each(|(c, &(l, o, n))| of[l].push((o, c, n)));
        self.each_leaf_into(threads, None, None, &|i, outputs| {
            let mut outputs = match outputs {
                Ok(o) => o,
                Err(e) => return of[i].iter().try_for_each(|&(_, c, _)| f(c, Err(e.clone()))),
            };
            for &(o, c, n) in &of[i] {
                let d = match outputs.get_mut(o).map(std::mem::take) {
                    None => invalid("a file or a fork of an output its leaf block does not have"),
                    Some(d) if d.len() as u64 != n => invalid("a file of another size than its entry's"),
                    Some(d) => Ok(d),
                };
                f(c, d)?;
            }
            Ok(())
        })
    }
}

/// The slot of non-leaf item `n` before it is sliced.
fn slot<'c>(n: &NonLeaf<'c>) -> Slot<'c> {
    match n.import {
        Some(_) => Slot::Import,
        None => Slot::Raw(n.data, n.zstd, n.dict),
    }
}

/// The imports of an archive's leaves evaluated (spec, "Resolving an import"), resolved as their
/// items are first sliced: the archive opened again as it is after the segment before each one's
/// ([`open_indexed_upto`]), for the paths of those of that segment sliced alone, and the file at
/// the path evaluated there. The content of a file is kept while imports of it are left to be
/// resolved (several ranges of a file, each an import).
pub(crate) struct Imports<'a, 'c, 'n> {
    archive: &'a Archive<'c, 'n>,
    blocks: &'a Blocks<'c>,
    threads: usize,
    /// By the metadata block of the segment before (that of the imports of the segment after it),
    /// the archive as it is there, opened for the paths of those imports, with the content at
    /// each path.
    priors: Mutex<HashMap<usize, Arc<OnceLock<Decoded<Prior<'c, 'n>>>>>>,
    /// The files' contents evaluated (by the metadata block before and path), and the imports of
    /// each left to be resolved.
    kept: Mutex<Kept>,
}

/// Where the content of import `i` is kept by ([`Kept`]): the metadata block before it, or of an
/// external import [`usize::MAX`] (the base, whatever the segment); none for an internal import
/// of the first segment, of a file not there.
fn kept_prior(i: &Import) -> Option<usize> {
    if i.external { Some(usize::MAX) } else { i.prior }
}

/// A file's content, once evaluated for its imports ([`Imports`]).
type Evaluated = Arc<OnceLock<Decoded<Arc<Vec<u8>>>>>;

/// The files' contents evaluated for imports, by the metadata block before and path, each with
/// the imports of it left ([`Imports`]).
type Kept = HashMap<(usize, Vec<Vec<u8>>), (Evaluated, usize)>;

/// An archive as it is after a segment, opened for the paths of the imports of the segment
/// after it ([`Imports`]): the content of the file at each path (none where it is not a file).
pub(crate) struct Prior<'c, 'n> {
    archive: Archive<'c, 'n>,
    at: HashMap<Vec<Vec<u8>>, Option<usize>>,
}

impl<'a, 'c, 'n> Imports<'a, 'c, 'n> {
    /// The imports of the items of `blocks` (of `archive`) sliced, by their slices (`refs`).
    pub(crate) fn new(archive: &'a Archive<'c, 'n>, blocks: &'a Blocks<'c>, refs: &[usize], threads: usize) -> Self {
        let mut kept = HashMap::new();
        for (_, n) in blocks.non_leaf.iter().map(|n| &n.item).enumerate().filter(|&(o, _)| refs[o] > 0) {
            if let Some(i) = n.import
                && let Some(prior) = kept_prior(&blocks.imports[i])
            {
                kept.entry((prior, blocks.imports[i].path.clone())).or_insert_with(|| (Arc::default(), 0)).1 += 1;
            }
        }
        Imports { archive, blocks, threads, priors: Mutex::default(), kept: Mutex::new(kept) }
    }

    /// The archive as it is after the segment whose metadata block is at `prior`, opened for the
    /// paths of the imports sliced of the segment after it.
    fn prior(&self, prior: usize) -> Decoded<Arc<OnceLock<Decoded<Prior<'c, 'n>>>>> {
        let cell = self.priors.lock().unwrap().entry(prior).or_default().clone();
        cell.get_or_init(|| {
            let mut paths: Vec<Vec<Vec<u8>>> =
                self.kept.lock().unwrap().keys().filter(|k| k.0 == prior).map(|k| k.1.clone()).collect();
            paths.sort();
            let a = self.archive;
            let ends = a.prefix.map_or(Ends::Upto(prior), |m| Ends::PrefixUpto(m, prior));
            let archive = open_indexed_with(a.payload, a.runner, self.threads, Some((&paths, None)), ends)?;
            let t = archive.tree().expect("an archive of a tree");
            // (each entry by its directory and name)
            let by: HashMap<(Option<usize>, &[u8]), usize> =
                t.entries.iter().enumerate().map(|(i, e)| ((e.parent, &e.name[..]), i)).collect();
            let at = paths
                .into_iter()
                .map(|p| {
                    let mut dir = None;
                    let mut found = None;
                    for name in &p {
                        found = by.get(&(dir, &name[..])).copied();
                        dir = found;
                        if found.is_none() {
                            break;
                        }
                    }
                    let content = match found.map(|i| &t.entries[i].node) {
                        Some(&EntryNode::File(c)) => Some(c),
                        _ => None,
                    };
                    (p, content)
                })
                .collect();
            Ok(Prior { archive, at })
        });
        Ok(cell)
    }

    /// The imported content of item `o`, an import's.
    pub(crate) fn get(&self, o: usize) -> Decoded<Vec<u8>> {
        let i = &self.blocks.imports[self.blocks.non_leaf[o].item.import.expect("an import's item")];
        // (an external import's failures but of a path given are base failures, O29: its path
        // checked as the archive was opened, O27)
        let fail = |m: &str| match i.external {
            true => Failure::Base(m.into()),
            false => Failure::Invalid(m.into()),
        };
        let Some(prior) = kept_prior(i) else { return invalid("an import of a file not there") };
        let key = (prior, i.path.clone());
        let file = self.kept.lock().unwrap().get(&key).map(|k| k.0.clone()).unwrap_or_default();
        let content = match i.external {
            true => {
                let base = self.archive.runner.base().ok_or_else(|| fail("an overlay archive, and no base given"))?;
                file.get_or_init(|| base.read(&i.path).map(Arc::new))
            }
            false => {
                let cell = self.prior(prior)?;
                let p = cell.get().expect("initialised").as_ref().map_err(Failure::clone)?;
                let Some(c) = p.at.get(&i.path).copied().flatten() else {
                    return invalid("an import of a file not there");
                };
                file.get_or_init(|| {
                    let only: Vec<bool> = (0..p.archive.contents_len()).map(|k| k == c).collect();
                    let got = Mutex::new(None);
                    p.archive.contents_of(self.threads, Some(&only), |_, d| {
                        *got.lock().unwrap() = Some(Arc::new(d));
                        Ok(())
                    })?;
                    got.into_inner()
                        .unwrap()
                        .ok_or_else(|| Failure::Invalid("an import of a file not evaluated".into()))
                })
            }
        };
        // (let go of once no import of it is left)
        let last = {
            let mut kept = self.kept.lock().unwrap();
            match kept.get_mut(&key) {
                Some(k) => {
                    k.1 = k.1.saturating_sub(1);
                    k.1 == 0 && kept.remove(&key).is_some()
                }
                None => false,
            }
        };
        let range = {
            let content = content.as_ref().map_err(Failure::clone)?;
            let range = usize::try_from(i.offset)
                .ok()
                .zip(usize::try_from(i.size).ok())
                .and_then(|(s, n)| Some(s..s.checked_add(n)?))
                .filter(|r| r.end <= content.len())
                .ok_or_else(|| fail("an import past the end of its file"))?;
            imported_holds(i, &content[range.clone()]).map_err(|e| match e {
                Failure::Invalid(m) => fail(&m),
                e => e,
            })?;
            range
        };
        // (the last import of a file takes its content, cut to its range, where nothing else holds
        // it: not copied, as a file imported whole was twice its size in memory)
        let file = match last {
            true => match Arc::try_unwrap(file).map(OnceLock::into_inner) {
                Ok(Some(Ok(c))) => {
                    return Ok(match Arc::try_unwrap(c) {
                        Ok(mut d) => {
                            d.truncate(range.end);
                            d.drain(..range.start);
                            d
                        }
                        Err(c) => c[range].to_vec(),
                    });
                }
                Ok(_) => return invalid("an import of a file not evaluated"),
                Err(file) => file,
            },
            false => file,
        };
        let content = file.get().expect("evaluated").as_ref().map_err(Failure::clone)?;
        Ok(content[range].to_vec())
    }
}

/// What tells the leaf block at a place of an archive ([`tree_of`]): its index and its outputs
/// (where they are known), a file's dictionary (1-based in its segment) given to be checked; none
/// where none is there.
type LeafAt<'a> = dyn FnMut(usize, Option<u64>) -> Decoded<Option<(usize, Option<u64>)>> + 'a;

/// The tree of metadata block `m` at `at`, the metadata block before it at `prev` (the end of the
/// header magic, less 1, where it is the first), `leaf_at` telling the leaf block at a place (by
/// its index, and its outputs where they are known; a file's dictionary given to be checked),
/// none where none is there; and its contents, each a leaf and an output of it, and the size of
/// the files of it. Salvaging (`lost`), the leaves not there are numbered from `lost_from`. Of
/// the entries `kept` alone (by number from the root, each with its parent) where it is given: the
/// others left out, and not checked (spec, "Partial access").
pub(crate) fn tree_of(
    m: tree::Metadata,
    at: usize,
    prev: usize,
    leaf_at: &mut LeafAt,
    lost_from: usize,
    mut lost: Option<&mut usize>,
    kept: Option<&[bool]>,
) -> Decoded<tree::SegmentTree> {
    let kept = |k: usize| kept.is_none_or(|w| w.get(k) == Some(&true));
    if m.prev != (at - prev) as u64 {
        return invalid(match prev {
            p if p < HEADER_MAGIC.len() => "a first metadata block not pointing to the header",
            _ => "a metadata block not pointing to the one before it",
        });
    }
    let mut refs: Vec<(usize, usize, u64)> = Vec::new();
    let mut ref_of: HashMap<(usize, usize), usize> = HashMap::new();
    // the content of output `output` of the leaf block at relative offset `offset`, of `size`
    // bytes; and the leaf
    // (salvaging, the leaves lost by where they were, numbered after those there)
    let mut lost_at: HashMap<usize, usize> = HashMap::new();
    let mut content = |offset: u64, output: u64, size: u64, dictionary: Option<u64>| -> Decoded<(usize, usize)> {
        let found = match at.checked_sub(offset as usize) {
            Some(b) => leaf_at(b, dictionary)?,
            None => None,
        };
        let (leaf, outputs) = match (found, lost.as_deref_mut()) {
            (Some(found), _) => found,
            (None, Some(lost)) => {
                let k = *lost_at.entry(at.wrapping_sub(offset as usize)).or_insert_with(|| {
                    *lost += 1;
                    *lost - 1
                });
                (lost_from + k, None)
            }
            (None, None) => return invalid("a file or a fork not at a leaf block"),
        };
        if leaf >= lost_from {
            let c = match ref_of.entry((leaf, output as usize)) {
                MapEntry::Occupied(c) => *c.get(),
                MapEntry::Vacant(e) => {
                    refs.push((leaf, output as usize, size));
                    *e.insert(refs.len() - 1)
                }
            };
            return Ok((c, leaf));
        }
        if outputs.is_some_and(|n| output >= n) {
            return invalid("a file or a fork of an output its leaf block does not have");
        }
        let output = output as usize;
        let c = match ref_of.entry((leaf, output)) {
            MapEntry::Occupied(c) if refs[*c.get()].2 == size => *c.get(),
            MapEntry::Occupied(_) => return invalid("files or forks of an output of other sizes"),
            MapEntry::Vacant(e) => {
                refs.push((leaf, output, size));
                *e.insert(refs.len() - 1)
            }
        };
        Ok((c, leaf))
    };
    let mut extras = m.extras;
    let mut t = Tree { root: std::mem::take(&mut extras[0]), entries: Vec::new() };
    // (whether the root and each entry of the tree has an entry extra, not null)
    let mut given = vec![m.given[0]];
    let mut tombstones = Vec::new();
    // the tree's index of each entry by number, tombstones left out
    let mut index = vec![None; m.entries.len() + 1];
    let mut names = HashSet::with_capacity(m.entries.len());
    if !m
        .entries
        .iter()
        .enumerate()
        .filter(|(k, _)| kept(k + 1))
        .all(|(_, (parent, name, _))| names.insert((*parent, &name[..])))
    {
        return invalid("two entries of a name in a directory");
    }
    drop(names);
    for (k, (parent, name, read)) in m.entries.into_iter().enumerate() {
        let k = k + 1;
        if !kept(k) {
            continue;
        }
        let parent_index = match parent {
            0 => None,
            p => Some(index[p].expect("a directory")),
        };
        let node = match read {
            tree::Read::Dir => EntryNode::Dir,
            tree::Read::File { offset, output, size, dictionary } => {
                let (c, _) = content(offset, output, size, Some(dictionary))?;
                EntryNode::File(c)
            }
            tree::Read::Link(target) => EntryNode::Link(target),
            tree::Read::Fifo => EntryNode::Fifo,
            tree::Read::Device { block, major, minor } => EntryNode::Device { block, major, minor },
            tree::Read::Special(0, _) => {
                if m.given[k] {
                    return invalid("a tombstone of an extra");
                }
                tombstones.push((parent_index, name));
                continue;
            }
            tree::Read::Special(kind, _) => EntryNode::Special(kind),
        };
        index[k] = Some(t.entries.len());
        given.push(m.given[k]);
        t.entries.push(Entry { parent: parent_index, name, node, extra: std::mem::take(&mut extras[k]) });
    }
    // (after the files, so that their contents are numbered as they are)
    for (k, forks) in m.forks.into_iter().enumerate().filter(|(k, _)| kept(*k)) {
        for (name, (offset, output, size)) in forks {
            let c = content(offset, output, size, None)?.0;
            match k {
                0 => &mut t.root,
                k => &mut t.entries[index[k].expect("not a tombstone")].extra,
            }
            .forks
            .push((name, c));
        }
    }
    Ok(tree::SegmentTree { tree: t, refs, given, tombstones })
}
