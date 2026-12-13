//! An unencrypted archive framed as its bytes come in, in order (standard input): each metadata
//! block told once it is whole, so that the archive can be opened as it is after that segment
//! before the rest comes ([`Segments`], each metadata block read once; or
//! [`super::open_indexed_prefix`], all of them), and the footer, where the archive ends (spec,
//! "Locating an archive", the step 3.2: the first footer read forward). Only the head of each
//! block is held (its type and size), what it frames being the caller's to keep. Before the first
//! metadata block comes, the leaves can be evaluated as the blocks they read come
//! ([`Speculation`]), what they are of told later; and a leaf data block decoded as its data
//! comes ([`Incoming::receiving`], [`LeafStream`]).

pub use super::parse::LeafStream;
use super::parse::{FrameErr, critical, frame_head};
use super::{Decoded, FOOTER_MAGIC, HEADER_MAGIC, OVERLAY_FOOTER_MAGIC, OVERLAY_HEADER_MAGIC, SIZE_HINT, invalid};

/// What the bytes coming in start with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An unencrypted archive's header magic.
    Standalone,
    /// An overlay archive's.
    Overlay,
    /// Anything else (an encrypted archive, leading bytes, another format): not framed.
    Other,
}

/// What came in whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrived {
    /// The metadata block at `at` (from the header magic), ending at `end` (with its padding):
    /// the bytes up to `end` are the archive as it is after its segment, but for a footer.
    Metadata { at: usize, end: usize },
    /// The footer at `at`, ending at `end`: the archive whole. `content_after`: content blocks came
    /// after the last metadata block (spec S11: an archive of a tree then not valid).
    Footer { at: usize, end: usize, content_after: bool },
}

/// A block whose head came, not whole yet ([`Incoming::receiving`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receiving {
    /// Where it starts, its type, where its data starts and ends (its padding after it).
    pub at: usize,
    pub ty: u64,
    pub data: usize,
    pub data_end: usize,
    /// Of a leaf block, its index among the leaf blocks.
    pub leaf: Option<usize>,
}

/// The framing of an archive's bytes coming in ([module](self)).
#[derive(Debug, Default)]
pub struct Incoming {
    /// The bytes taken so far.
    got: usize,
    /// The first bytes, until they tell the kind.
    magic: Vec<u8>,
    kind: Option<Kind>,
    /// Where the next block starts, and its first bytes as far as they came (as many as its head
    /// can take: a type of 10 bytes and a size field of 8).
    next: usize,
    head: Vec<u8>,
    /// Where the last block framed starts (the one ending at `next`), and what it is.
    last: usize,
    receiving: Option<Receiving>,
    /// The leaf blocks framed.
    leaves: usize,
    /// What is whole once the bytes reach its end.
    pending: Option<Arrived>,
    /// Whether a metadata block came, and a content block after the last one; where the first
    /// one starts.
    metadata: bool,
    first_metadata: Option<usize>,
    content_after: bool,
    /// Whether the footer came whole: the bytes after it not the archive's.
    ended: bool,
}

/// The most bytes a block's head takes.
const HEAD: usize = 18;

impl Incoming {
    pub fn new() -> Incoming {
        Incoming::default()
    }

    /// What the bytes start with, once enough of them came to tell.
    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    /// The bytes taken so far.
    pub fn got(&self) -> usize {
        self.got
    }

    /// Where the blocks whole so far end: the bytes up to there are the header magic and whole
    /// blocks (none before the magic is whole).
    pub fn whole(&self) -> usize {
        match self.kind {
            None | Some(Kind::Other) => 0,
            _ if self.got >= self.next => self.next,
            _ => self.last,
        }
    }

    /// The block whose head came but not the rest of it, where there is one.
    pub fn receiving(&self) -> Option<Receiving> {
        self.receiving.filter(|r| self.kind == Some(Kind::Standalone) && !self.ended && self.got < r.data_end)
    }

    /// Where the first metadata block starts, once its head came.
    pub fn first_metadata(&self) -> Option<usize> {
        self.first_metadata
    }

    /// Whether the footer came whole (the bytes after it taken as not the archive's).
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Takes bytes `d`, those after the bytes taken before: what came in whole with them, in
    /// order. An invalid archive where a block's head does not read (nothing taken after it).
    pub fn take(&mut self, d: &[u8]) -> Decoded<Vec<Arrived>> {
        let base = self.got;
        self.got += d.len();
        let mut out = Vec::new();
        if self.kind.is_none() {
            let n = (HEADER_MAGIC.len() - self.magic.len()).min(d.len());
            self.magic.extend_from_slice(&d[..n]);
            if self.magic.len() < HEADER_MAGIC.len() {
                return Ok(out);
            }
            self.kind = Some(match &self.magic[..] {
                m if m == HEADER_MAGIC => Kind::Standalone,
                m if m == OVERLAY_HEADER_MAGIC => Kind::Overlay,
                _ => Kind::Other,
            });
            self.next = HEADER_MAGIC.len();
        }
        let footer_magic = match self.kind {
            Some(Kind::Standalone) => FOOTER_MAGIC,
            Some(Kind::Overlay) => OVERLAY_FOOTER_MAGIC,
            _ => return Ok(out),
        };
        while !self.ended {
            if let Some(p) = self.pending {
                let end = match p {
                    Arrived::Metadata { end, .. } | Arrived::Footer { end, .. } => end,
                };
                if self.got < end {
                    break;
                }
                out.push(p);
                self.pending = None;
                self.ended = matches!(p, Arrived::Footer { .. });
                continue;
            }
            // the head of the block at `next`, as far as it came
            let from = self.next + self.head.len();
            let to = (self.next + HEAD).min(self.got);
            if from < to {
                debug_assert!(from >= base);
                self.head.extend_from_slice(&d[from - base..to - base]);
            }
            if self.head.is_empty() {
                break;
            }
            // (a footer, not a block: no block starts with its magic, spec "Locating an archive")
            let m = self.head.len().min(footer_magic.len());
            if self.head[..m] == footer_magic[..m] {
                if self.head.len() < footer_magic.len() + 2 {
                    break;
                }
                let n = u16::from_le_bytes([self.head[6], self.head[7]]) as usize;
                let (at, content_after) = (self.next, self.metadata && self.content_after);
                self.pending = Some(Arrived::Footer { at, end: at + n + 10, content_after });
                continue;
            }
            let h = match frame_head(&self.head, 0) {
                Ok(h) => h,
                // (more of it to come)
                Err(_) if self.head.len() < HEAD => break,
                Err(e) => return Err(e.into()),
            };
            let data_end = usize::try_from(h.size)
                .ok()
                .and_then(|n| (self.next + h.data).checked_add(n))
                .ok_or(super::Failure::from(FrameErr::Truncated))?;
            let at = self.next;
            let end = data_end + (data_end - at) % 2;
            let leaf = matches!(h.ty, 0x20..=0x37 | 0x70..=0x77).then_some(self.leaves);
            self.leaves += leaf.is_some() as usize;
            self.receiving = Some(Receiving { at, ty: h.ty, data: self.next + h.data, data_end, leaf });
            if crate::locate::metadata(h.ty) {
                self.pending = Some(Arrived::Metadata { at, end });
                (self.metadata, self.content_after) = (true, false);
                self.first_metadata.get_or_insert(at);
            } else if critical(h.ty) && !matches!(h.ty, 0x00..=0x03) && h.ty != SIZE_HINT {
                self.content_after = true;
            }
            (self.last, self.next) = (at, end);
            self.head.clear();
        }
        Ok(out)
    }

    /// The bytes ended (no more to come): an invalid archive where it is cut short (its footer not
    /// whole).
    pub fn finish(&self) -> Decoded<()> {
        match self.ended || self.kind == Some(Kind::Other) {
            true => Ok(()),
            false => invalid("cut short"),
        }
    }
}

/// The leaves of an archive coming in evaluated before its first metadata block comes, each as
/// soon as the blocks it reads came ([`Speculation::evaluate`]): what they are (the files of a
/// tree, or the parts of a single file) is not known before that block (or the footer) comes.
#[derive(Default)]
pub struct Speculation {
    /// By where each leaf block starts: evaluated (or given up on).
    done: std::collections::HashSet<usize>,
    /// The blocks parsed last, to where.
    parsed: usize,
    /// By where each formula block starts, the number of non-leaf blocks it is to wait for.
    waits: std::collections::HashMap<usize, usize>,
    /// Where the leaf blocks parsed start, in order.
    leaves: Vec<usize>,
}

/// The most bytes of the outputs of a leaf evaluated ([`Speculation::evaluate`]): one of more is
/// left to the archive whole, which streams the leaf of a single file rather than holding it.
pub const SPECULATED_DATA: u64 = 64 << 20;

impl Speculation {
    pub fn new() -> Speculation {
        Speculation::default()
    }

    /// Takes the leaf block at `at` as if it were evaluated: it is not to be ([`LeafStream`]).
    pub fn skip(&mut self, at: usize) {
        self.done.insert(at);
    }

    /// Where the leaf blocks of the blocks given so far start, in order.
    pub fn leaves(&self) -> &[usize] {
        &self.leaves
    }

    /// The leaves of `c` (the bytes from the header magic to the end of a block, none a metadata
    /// block: [`Incoming::whole`]) not taken before whose blocks all came (of [`SPECULATED_DATA`]
    /// bytes of outputs at most), by where their blocks start: taken now, to be evaluated
    /// ([`Speculation::evaluate`]), as are those that will not be (a formula block that does not
    /// read: as the archive whole tells). None where no block came since the last call. A
    /// failure where the blocks do not parse (as they would not in the archive whole either).
    pub fn ready(&mut self, c: &[u8], runner: &dyn crate::Runner) -> Decoded<Vec<usize>> {
        if c.len() <= self.parsed {
            return Ok(Vec::new());
        }
        self.parsed = c.len();
        let archive = super::of_blocks(c, runner)?;
        let blocks = archive.parsed()?;
        let arrived = blocks.non_leaf.len();
        self.leaves = blocks.leaves.iter().map(|r| r.at).collect();
        let mut ready = Vec::new();
        for (l, r) in blocks.leaves.iter().enumerate() {
            if self.done.contains(&r.at) {
                continue;
            }
            let (now, never) = match r.block {
                super::parse::LeafBlock::Formula { data, non_leaf, .. } => {
                    let wait = *self.waits.entry(r.at).or_insert_with(|| {
                        blocks
                            .formula_data(data)
                            .and_then(|d| super::program::last_referred(&d, non_leaf))
                            .map_or(usize::MAX, |last| last.map_or(0, |o| o + 1))
                    });
                    // (once its blocks came: of outputs not too long to hold)
                    let came = wait != usize::MAX && wait <= arrived;
                    let now = came && archive.formula_len(l).is_ok_and(|n| n <= SPECULATED_DATA);
                    (now, !now && (wait == usize::MAX || came))
                }
                super::parse::LeafBlock::Stored(d, zstd, ..) => {
                    let small = super::parse::decoded_len(d, zstd).is_ok_and(|n| n <= SPECULATED_DATA);
                    (small, !small)
                }
                _ => (false, true),
            };
            if now || never {
                self.done.insert(r.at);
            }
            if now {
                ready.push(r.at);
            }
        }
        Ok(ready)
    }

    /// Evaluates the leaves of `c` (as [`Speculation::ready`] took it, or more of the bytes) that
    /// start at `leaves`, on up to `threads` threads, the outputs of each given to `f` (by where
    /// its block starts) as it is evaluated, in no particular order; the failure of a leaf given
    /// too. A failure where the blocks do not parse, or one of `f`.
    pub fn evaluate(
        c: &[u8],
        leaves: &[usize],
        runner: &dyn crate::Runner,
        budget: Option<&crate::Budget>,
        threads: usize,
        f: &(dyn Fn(usize, Decoded<Vec<Vec<u8>>>) -> Decoded<()> + Sync),
    ) -> Decoded<()> {
        if leaves.is_empty() {
            return Ok(());
        }
        let mut archive = super::of_blocks(c, runner)?;
        if let Some(b) = budget {
            archive.set_budget(b);
        }
        let blocks = archive.parsed()?;
        let at: Vec<usize> = blocks.leaves.iter().map(|r| r.at).collect();
        let only: Vec<bool> = at.iter().map(|a| leaves.contains(a)).collect();
        archive.each_leaf_into(threads, Some(&only), None, &|l, outputs| f(at[l], outputs))
    }
}

/// How a segment's tree merges into the segments before it (spec, "Merging segments"), beside
/// the tree itself ([`Segments::open`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merging {
    /// Whether the root and each entry (by index, after the root's) has an entry extra: a
    /// directory of none keeps the extra and forks it had.
    pub given: Vec<bool>,
    /// The tombstones: the directory each is in (an entry of the tree, or the root) and its name.
    pub tombstones: Vec<(Option<usize>, Vec<u8>)>,
}

/// The segments of an archive coming in, opened one after another as each comes whole
/// ([`Incoming`]): what is read of each kept, so that each metadata block is read once and the
/// segments before one are not merged again.
#[derive(Default)]
pub struct Segments {
    g: super::index::Growing,
    status: Option<super::Status>,
    journal: Vec<super::JournalPoint>,
    archive: super::ArchiveExtra,
}

impl Segments {
    pub fn new() -> Segments {
        Segments::default()
    }

    /// The segment after those opened, of `c`: the bytes of the archive from its header magic to
    /// the end of the segment's metadata block, at `at` (with its padding), no footer after it.
    /// Opened as the archive is after it, but of the tree of that segment alone, its contents
    /// numbered among its own ([`super::Archive::content_at`] telling their leaves, numbered
    /// among those of all segments); with how the tree merges into those before. Its status,
    /// journal points and archive-wide members are those of the segments so far. Its contents
    /// are to be taken by [`super::Archive::contents_of`], given which (the other leaves are not
    /// its tree's, and it is not read whole). A segment that does not open is not taken: the
    /// next one is not to be opened after it.
    pub fn open<'c, 'n>(
        &mut self,
        c: &'c [u8],
        runner: &'n dyn crate::Runner,
        threads: usize,
        at: usize,
    ) -> Decoded<(super::Archive<'c, 'n>, Merging)> {
        if !c.starts_with(&HEADER_MAGIC) {
            return invalid("bad header magic");
        }
        let r = self.g.read(super::Payload::Plain(c), at, c.len())?;
        self.status = Some(r.status);
        self.journal.extend(r.journal);
        self.archive.merge(r.archive);
        let t = r.tree;
        let merging = Merging { given: t.given, tombstones: t.tombstones };
        let told = (self.status, self.journal.clone(), self.archive.clone());
        Ok((super::of_segments(c, &self.g, runner, threads, (t.tree, t.refs), told), merging))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::natives;
    use crate::{ContentAt, Encoder, Entry, EntryNode, Extra, Leaf, Level, SegmentWriter, Status, Tree};
    use aqr_formula::Formula;

    /// An archive of `n` segments, a file each (`f0`, `f1`, ...), the last of a tombstone of the
    /// first's too.
    fn segmented(n: usize) -> Vec<u8> {
        let mut f = Formula::default();
        let enc = Encoder::new(Level::Zstd(3));
        let mut w = SegmentWriter::new();
        let mut c = SegmentWriter::header().to_vec();
        for k in 0..n {
            let data: Vec<u8> = (0..3000 + k * 97).map(|i| (i * k + i / 7) as u8).collect();
            let size = data.len();
            let lit = f.push(format!("f{k}"), data);
            let b = w.batch(&enc, &f, &[Leaf { outputs: vec![lit], sums: vec![None] }]).unwrap();
            w.commit(&b);
            c.extend_from_slice(b.blocks());
            let file = Entry {
                parent: None,
                name: format!("f{k}").into_bytes(),
                node: EntryNode::File(0),
                extra: Extra::default(),
            };
            let mut entries = vec![file];
            if k + 1 == n && n > 1 {
                entries.push(Entry::tombstone(None, b"f0".to_vec()));
            }
            let t = Tree { root: Extra::default(), entries };
            let contents = [ContentAt { leaf: b.leaf_at[0], output: 0, size: size as u64 }];
            match k + 1 == n {
                true => c.extend_from_slice(&w.finish_as(&enc, &t, &contents, Status::Complete).unwrap().0),
                false => c.extend_from_slice(&w.close_as(&enc, &t, &contents, Status::None).unwrap()),
            }
        }
        c
    }

    /// An archive of several segments framed as it comes, in pieces of any length: its metadata
    /// blocks and footer where they are, each told as the piece it ends in is taken; and each
    /// prefix ending with a metadata block opened as the archive is after that segment.
    #[test]
    fn framed_in_pieces() {
        let a = segmented(5);
        let nat = natives();
        let opened = crate::open(&a, &nat).unwrap();
        let metas = opened.segment_metadata().unwrap();
        assert_eq!(metas.len(), 5);
        let (footer, last) = crate::footer_of(&a).unwrap();
        assert_eq!(last, metas.last().copied());
        let want: Vec<Arrived> =
            (metas.iter().map(|&at| Arrived::Metadata { at, end: crate::block_at(&a, at).unwrap().1 }))
                .chain([Arrived::Footer { at: footer.start, end: a.len(), content_after: false }])
                .collect();
        for piece in [1, 2, 7, 17, 4096, a.len()] {
            let mut i = Incoming::new();
            let mut got = Vec::new();
            for c in a.chunks(piece) {
                for arrived in i.take(c).unwrap() {
                    let end = match arrived {
                        Arrived::Metadata { end, .. } | Arrived::Footer { end, .. } => end,
                    };
                    assert!(end <= i.got() && end > i.got() - c.len(), "pieces of {piece}");
                    got.push(arrived);
                }
            }
            i.finish().unwrap();
            assert_eq!(i.kind(), Some(Kind::Standalone));
            assert_eq!(got, want, "pieces of {piece}");
        }
        for (k, &at) in metas.iter().enumerate() {
            let end = crate::block_at(&a, at).unwrap().1;
            let p = crate::open_indexed_prefix(&a[..end], &nat, 1, at).unwrap();
            let u = crate::open_upto(&a, &nat, at).unwrap();
            assert_eq!(p.tree(), u.tree(), "segment {k}");
            // (the leaf of each content as it is in the archive whole: leaves numbered alike)
            let leaves: Vec<_> = (0..p.contents_len()).map(|c| p.content_at(c).unwrap()).collect();
            assert_eq!(leaves.len(), if k == 4 { 4 } else { k + 1 });
            assert!(leaves.iter().all(|&(l, o, _)| l <= k && o == 0));
            // (not ending with it: not opened)
            assert!(crate::open_indexed_prefix(&a[..end + 1], &nat, 1, at).is_err());
        }
    }

    /// Segments opened one after another: each of its own tree, the tombstone told apart, its
    /// contents those of the archive whole after that segment; one not ending its bytes not taken.
    #[test]
    fn segments_one_by_one() {
        let a = segmented(4);
        let nat = natives();
        let metas = crate::open(&a, &nat).unwrap().segment_metadata().unwrap();
        let mut s = Segments::new();
        for (k, &at) in metas.iter().enumerate() {
            let end = crate::block_at(&a, at).unwrap().1;
            assert!(s.open(&a[..end + 1], &nat, 1, at).is_err());
            let (p, m) = s.open(&a[..end], &nat, 1, at).unwrap();
            let t = p.tree().unwrap();
            assert_eq!(t.entries.len(), 1);
            assert_eq!(t.entries[0].name, format!("f{k}").into_bytes());
            let tombstones: Vec<(Option<usize>, Vec<u8>)> = match k {
                3 => vec![(None, b"f0".to_vec())],
                _ => vec![],
            };
            assert_eq!(m.tombstones, tombstones);
            assert_eq!(p.status(), Some(if k == 3 { Status::Complete } else { Status::None }));
            let (leaf, output, _) = p.content_at(0).unwrap();
            assert_eq!((leaf, output), (k, 0));
            // (decoded as the archive whole decodes it)
            let u = crate::open_upto(&a, &nat, at).unwrap();
            let c = (0..u.contents_len()).find(|&c| u.content_at(c).unwrap().0 == k).unwrap();
            let all = |x: &crate::Archive| {
                let got = std::sync::Mutex::new(std::collections::BTreeMap::new());
                let only = vec![true; x.contents_len()];
                x.contents_of(1, Some(&only), |c, d| Ok(_ = got.lock().unwrap().insert(c, d))).unwrap();
                got.into_inner().unwrap()
            };
            assert_eq!(all(&p)[&0], all(&u)[&c], "segment {k}");
        }
    }

    /// An archive of a single segment of `n` leaves, a file each: a part all share (a stream of
    /// its own) and its own (another stream), of no metadata block where `single` (the files the
    /// parts of a single file then).
    fn leaves(n: usize, single: bool) -> Vec<u8> {
        let mut f = Formula::default();
        let enc = Encoder::new(Level::Zstd(3));
        let w = SegmentWriter::new();
        let mut c = SegmentWriter::header().to_vec();
        let shared: Vec<u8> = (0..20000).map(|i| (i % 251) as u8 ^ (i / 300) as u8).collect();
        let s = f.push("shared", shared.clone());
        let mut leaves = Vec::new();
        let mut sizes = Vec::new();
        for k in 0..n {
            let own: Vec<u8> = (0..5000 + k * 31).map(|i| (i * (k + 3) + i / 11) as u8).collect();
            sizes.push((shared.len() + own.len()) as u64);
            let o = f.push(format!("own{k}"), own);
            let both = aqr_formula::Node::Concat(vec![s.clone(), o]);
            leaves.push(Leaf { outputs: vec![both], sums: vec![None] });
        }
        let b = w.batch(&enc, &f, &leaves).unwrap();
        if single {
            return b.standalone().to_vec();
        }
        let mut w = w;
        w.commit(&b);
        c.extend_from_slice(b.blocks());
        let entries = (0..n)
            .map(|k| Entry {
                parent: None,
                name: format!("f{k}").into_bytes(),
                node: EntryNode::File(k),
                extra: Extra::default(),
            })
            .collect();
        let t = Tree { root: Extra::default(), entries };
        let contents: Vec<ContentAt> =
            (0..n).map(|k| ContentAt { leaf: b.leaf_at[k], output: 0, size: sizes[k] }).collect();
        c.extend_from_slice(&w.finish_as(&enc, &t, &contents, Status::Complete).unwrap().0);
        c
    }

    /// The leaves of the first segment evaluated as their blocks come, in pieces: each once, as
    /// the archive whole evaluates it, some before the segment is whole.
    #[test]
    fn speculated_in_pieces() {
        let nat = natives();
        for single in [false, true] {
            let a = leaves(6, single);
            let whole = crate::open(&a, &nat).unwrap();
            let want = std::sync::Mutex::new(std::collections::BTreeMap::new());
            whole.leaves(1, |l, o| Ok(_ = want.lock().unwrap().insert(whole.leaf_position(l).unwrap(), o))).unwrap();
            let want = want.into_inner().unwrap();
            assert_eq!(want.len(), 6);
            for piece in [1, 333, 4096, a.len()] {
                let mut i = Incoming::new();
                let mut s = Speculation::new();
                let got = std::sync::Mutex::new(std::collections::BTreeMap::new());
                // (how many bytes came as each leaf was evaluated)
                let mut when = Vec::new();
                for c in a.chunks(piece) {
                    let arrived = i.take(c).unwrap();
                    if arrived.iter().any(|x| matches!(x, Arrived::Metadata { .. })) {
                        break;
                    }
                    let c = &a[..i.whole()];
                    let ready = s.ready(c, &nat).unwrap();
                    Speculation::evaluate(c, &ready, &nat, None, 2, &|at, o| {
                        assert!(got.lock().unwrap().insert(at, o.unwrap()).is_none(), "{at} twice");
                        Ok(())
                    })
                    .unwrap();
                    when.extend(std::iter::repeat_n(i.got(), ready.len()));
                }
                let got = got.into_inner().unwrap();
                assert!(got.iter().all(|(at, o)| want.get(at) == Some(o)), "pieces of {piece}, single {single}");
                // (a single file written of those evaluated and the others, from any leaf on)
                if single {
                    let file: Vec<u8> = want.values().flatten().flatten().copied().collect();
                    for from in [0, 2] {
                        let skip: usize = want.values().take(from).flatten().map(Vec::len).sum();
                        let mut out = Vec::new();
                        let n = whole
                            .write_file_after(
                                2,
                                from,
                                &|at| got.contains_key(&at),
                                &|at| Ok(got[&at].clone()),
                                &mut |d| {
                                    out.extend_from_slice(d);
                                    Ok(())
                                },
                            )
                            .unwrap();
                        assert_eq!((n as usize, &out[..]), (file.len() - skip, &file[skip..]), "pieces of {piece}");
                    }
                }
                // (all of them where the blocks come apart from the metadata block)
                if piece <= 333 {
                    assert_eq!(got.len(), want.len(), "pieces of {piece}, single {single}");
                    let apart = when.windows(2).filter(|w| w[0] != w[1]).count();
                    assert!(
                        apart >= 4 && when[0] < a.len() * 3 / 4,
                        "pieces of {piece}, single {single}: {when:?} of {}",
                        a.len()
                    );
                }
            }
        }
    }

    /// A leaf data block decoded as its data comes, told as it is received: in pieces of any
    /// length, as the archive whole has it, stored or Zstandard data; damaged or cut short, not.
    #[test]
    fn leaf_streamed() {
        let data: Vec<u8> = (0..1_500_000u32).map(|i| ((i % 251) ^ (i / 1000)) as u8).collect();
        for level in [Level::Zstd(3), Level::STORED] {
            let a = crate::encode(&Formula::raw("x", data.clone()), None, level).unwrap();
            // (told while its data comes)
            let mut i = Incoming::new();
            let mut told = None;
            for c in a.chunks(1000) {
                i.take(c).unwrap();
                if let Some(r) = i.receiving() {
                    assert!(told.is_none_or(|t| t == r));
                    told = Some(r);
                }
            }
            let r = told.expect("a block received in pieces");
            assert_eq!(r.leaf, Some(0));
            assert_eq!(r.ty & 0x08 != 0, level != Level::STORED, "{:#x}", r.ty);
            assert!(r.data_end - r.data < data.len() || level == Level::STORED);
            let d = &a[r.data..r.data_end];
            for piece in [1, 7, 4096, d.len()] {
                let mut s = LeafStream::new(r.ty, d.len()).unwrap();
                let mut out = Vec::new();
                for c in d.chunks(piece) {
                    s.take(c, &mut |o| {
                        out.extend_from_slice(o);
                        Ok(())
                    })
                    .unwrap();
                }
                assert_eq!(s.finish().unwrap(), data.len() as u64, "{level:?}, pieces of {piece}");
                assert!(out == data, "{level:?}, pieces of {piece}");
            }
            // (damaged in its middle, or cut short: failing, as it is taken or once it is whole)
            let mut bad = d.to_vec();
            bad[d.len() / 2] ^= 0x40;
            let mut s = LeafStream::new(r.ty, d.len()).unwrap();
            let r1 = bad.chunks(4096).try_for_each(|c| s.take(c, &mut |_| Ok(())));
            assert!(r1.is_err() || s.finish().is_err(), "{level:?}");
            let mut s = LeafStream::new(r.ty, d.len()).unwrap();
            s.take(&d[..d.len() - 1], &mut |_| Ok(())).unwrap();
            assert!(s.finish().is_err(), "{level:?}");
        }
    }

    /// Cut short: not finished; of another kind: not framed.
    #[test]
    fn cut_and_other() {
        let a = segmented(1);
        let mut i = Incoming::new();
        i.take(&a[..a.len() - 1]).unwrap();
        assert!(i.finish().is_err());
        let mut i = Incoming::new();
        i.take(b"PK\x03\x04 and more").unwrap();
        assert_eq!(i.kind(), Some(Kind::Other));
        i.finish().unwrap();
    }
}
