//! An Aqueous archive from standard input, extracted as it comes in: its bytes kept in a file of
//! no name ([`aqr_common::fsio::temp_file`]) as they are read, framed as they are
//! ([`aqr_archive::incoming`]), and each segment extracted once its metadata block is whole, the
//! segment opened alone ([`aqr_archive::incoming::Segments`]) while the rest comes.
//! The bytes are kept to the end: a later segment's data pointer blocks read those of earlier
//! ones.
//!
//! A later segment changes what earlier ones made (spec, "Merging segments"): an entry it gives
//! again is made again, one it takes away (or puts something of another kind in the place of)
//! removed ([`extract::Extractor::remove`]). The entries are numbered as they are first told
//! ([`Told`]), and the contents by their leaf blocks and outputs, which a later segment does not
//! number otherwise; the archive's own numbers are its tree's, that of the segment alone.
//!
//! What the leaves are of is not known before the first metadata block (or the footer) comes:
//! the leaves of the first segment are evaluated ahead of it, each as the blocks it reads came
//! ([`Speculation`]), on threads of their own, once the archive came in for [`AHEAD_AFTER`] (one
//! that comes whole sooner gains nothing). Extracting into a directory, their outputs are kept
//! ([`Kept`], in memory and then a file of no name, so many bytes at most), and the files of
//! the first segment written of them as they are evaluated, those failing evaluated again with
//! the others; or, of no metadata block, the single file ([`decompress::Given`]). To standard
//! output, they are written in their order as they are ([`Streamed`]), the archive then taken
//! as one of a single file: one of several, an error once its metadata block comes. A leaf data
//! block (of no dictionary) that is the next leaf to write is decoded as its data comes
//! ([`LeafStream`]: the single leaf aqr makes of a file), not held. Another leaf of more outputs
//! than [`aqr_archive::incoming::SPECULATED_DATA`] is left to the archive whole, which streams
//! the one leaf of a single file rather than holding it.
//!
//! Standard input is read whole first, as a file would be: an encrypted or overlay archive, one
//! tested, a path of it to standard output (`-o -`), `--at`, and one that does not open before
//! its first segment is whole (read whole, it is repaired where it can be). Damaged after a
//! segment was extracted, what came before is kept, told; after a part of a single file was
//! written to standard output, an error.

use super::*;
use aqr_archive::incoming::{Arrived, Incoming, Kind, LeafStream, Merging, Receiving, Segments, Speculation};
use std::collections::HashMap;
use std::io::Read;
use std::sync::mpsc;

/// What the reader of standard input tells ([`read_in`]).
enum Heard {
    Arrived(Arrived),
    /// Not framed (any more): not an unencrypted archive, or its framing failed (why).
    Unframed(Option<Failure>),
    /// The blocks whole so far end here, before any metadata block ([`Incoming::whole`]).
    Whole(usize),
    /// So many bytes came, and of the block whose head came but not the rest of it, what it is.
    Got(usize, Option<Receiving>),
    /// All of it read: its bytes.
    Ended(usize),
    Failed(String),
}

aqr_common::zopt! {
    /// For tests: how many files (or leaves of a single file) were of the leaves evaluated ahead.
    static TEST_AHEAD: Opt<bool> = Opt::flag("test:ahead", false, "tell how many files were of leaves evaluated ahead");
}

/// Tells `n` files (or leaves) of the leaves evaluated ahead, for tests ([`TEST_AHEAD`]).
fn tell_ahead(n: usize) {
    if TEST_AHEAD.get() {
        eprintln!("aqr: ahead: {n}");
    }
}

/// Reads standard input to its end into `spool`, framing it where `framing`, telling `tx`.
fn read_in(spool: &fs::File, tx: mpsc::Sender<Heard>, framing: bool) {
    let mut stdin = std::io::stdin().lock();
    let mut buf = vec![0u8; 1 << 20];
    let mut incoming = framing.then(Incoming::new);
    let mut len = 0;
    let mut whole = 0;
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                _ = tx.send(Heard::Failed(format!("standard input: {e}")));
                return;
            }
        };
        if let Err(e) = (&mut &*spool).write_all(&buf[..n]) {
            _ = tx.send(Heard::Failed(format!("standard input, kept in a temporary file: {e}")));
            return;
        }
        len += n;
        let Some(i) = &mut incoming else { continue };
        let arrived = match i.take(&buf[..n]) {
            Ok(arrived) => arrived,
            Err(f) => {
                _ = tx.send(Heard::Unframed(Some(f)));
                incoming = None;
                continue;
            }
        };
        if matches!(i.kind(), Some(Kind::Other | Kind::Overlay)) {
            _ = tx.send(Heard::Unframed(None));
            incoming = None;
            continue;
        }
        // (the blocks before a metadata block told first, so that they are evaluated ahead)
        let w = i.whole().min(i.first_metadata().unwrap_or(usize::MAX));
        if w > whole {
            whole = w;
            _ = tx.send(Heard::Whole(w));
        }
        arrived.into_iter().for_each(|x| _ = tx.send(Heard::Arrived(x)));
        _ = tx.send(Heard::Got(len, i.receiving()));
    }
    if let Some(Err(f)) = incoming.as_ref().map(Incoming::finish) {
        _ = tx.send(Heard::Unframed(Some(f)));
    }
    _ = tx.send(Heard::Ended(len));
}

/// The leaves evaluated before the first metadata block came ([`Speculation`]), extracting into
/// a directory: their outputs held, [`HELD_MAX`] bytes of them at most, the others kept in a file
/// of no name (for the files of the first segment, or the single file), at most [`KEPT_MAX`]
/// bytes of them all.
struct Kept {
    file: fs::File,
    /// By where each leaf block starts, its outputs.
    at: HashMap<usize, Vec<Out>>,
    /// The bytes held, and those in the file.
    held: u64,
    len: u64,
}

/// An output of a leaf evaluated ahead ([`Kept`]): held, or where it is in the file and its bytes.
enum Out {
    Held(Vec<u8>),
    At(u64, u64),
}

/// How long the archive comes in before its leaves are evaluated ahead of its metadata block:
/// one that comes whole sooner (from a file, a fast pipe) is evaluated once it did, as that is
/// sooner (writing the files as their leaves are evaluated, the pool's work in one batch).
const AHEAD_AFTER: std::time::Duration = std::time::Duration::from_millis(250);

/// The contents of a leaf evaluated ahead: each by its number, the output of the leaf it is, and
/// its bytes.
type Ahead = Vec<(usize, usize, u64)>;

/// The most bytes of outputs held ahead ([`Kept`]), the rest written to a file.
const HELD_MAX: u64 = 256 << 20;

/// The most bytes of outputs kept ahead ([`Kept`]): past them, the leaves are evaluated once
/// what they are of is known.
const KEPT_MAX: u64 = 1 << 30;

impl Kept {
    fn put(&mut self, at: usize, outputs: Vec<Vec<u8>>) -> std::io::Result<()> {
        let mut outs = Vec::with_capacity(outputs.len());
        for o in outputs {
            let n = o.len() as u64;
            if self.held + n <= HELD_MAX {
                self.held += n;
                outs.push(Out::Held(o));
                continue;
            }
            (&self.file).write_all(&o)?;
            outs.push(Out::At(self.len, n));
            self.len += n;
        }
        self.at.insert(at, outs);
        Ok(())
    }

    /// The bytes kept.
    fn bytes(&self) -> u64 {
        self.held + self.len
    }

    /// Output `o` of the leaf at `at` (none where the leaf has no such output).
    fn get(&self, at: usize, o: usize) -> std::io::Result<Option<Vec<u8>>> {
        match self.at[&at].get(o) {
            None => Ok(None),
            Some(Out::Held(d)) => Ok(Some(d.clone())),
            Some(&Out::At(from, n)) => {
                let mut d = vec![0; n as usize];
                read_at(&self.file, &mut d, from)?;
                Ok(Some(d))
            }
        }
    }

    /// All the outputs of the leaf at `at`.
    fn get_all(&self, at: usize) -> std::io::Result<Vec<Vec<u8>>> {
        (0..self.at[&at].len()).map(|o| self.get(at, o).map(Option::unwrap)).collect()
    }
}

/// Writes `wave` (contents of the leaves evaluated ahead: each, its output and its bytes) with
/// `give`, on up to `threads` threads: each output read back from `file` where it is there, none
/// given where there is none or it is of other bytes.
fn write_ahead(
    wave: &[(usize, Option<Out>, u64)],
    file: &fs::File,
    threads: usize,
    give: impl Fn(usize, Option<Vec<u8>>) -> Result<(), String> + Sync,
) -> Result<(), String> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::Mutex::new(None);
    std::thread::scope(|sc| {
        for _ in 0..threads.clamp(1, wave.len().max(1)) {
            sc.spawn(|| {
                while let Some((c, out, size)) = wave.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let d = match out {
                        None => Ok(None),
                        Some(Out::Held(d)) => Ok(Some(d.clone())),
                        &Some(Out::At(from, n)) => {
                            let mut d = vec![0; n as usize];
                            read_at(file, &mut d, from).map(|()| Some(d))
                        }
                    };
                    let r = match d {
                        Ok(d) => give(*c, d.filter(|d| d.len() as u64 == *size)),
                        Err(e) => Err(format!("a temporary file: {e}")),
                    };
                    if let Err(m) = r {
                        failed.lock().unwrap().get_or_insert(m);
                        return;
                    }
                }
            });
        }
    });
    failed.into_inner().unwrap().map_or(Ok(()), Err)
}

/// Reads `d` whole from `f` at `offset`.
fn read_at(f: &fs::File, d: &mut [u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_exact_at(f, d, offset);
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < d.len() {
            match std::os::windows::fs::FileExt::seek_read(f, &mut d[done..], offset + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(())
    }
}

/// The single file of an archive written to standard output as its leaves are evaluated, in
/// their order, before its footer comes ([`Speculation`]): what is held of those evaluated before
/// the ones before them.
struct Streamed {
    w: std::io::BufWriter<std::io::Stdout>,
    /// Where the leaf blocks start, as far as they came ([`Speculation::leaves`]), and the next
    /// to write (by its index among them).
    leaves: Vec<usize>,
    next: usize,
    held: HashMap<usize, Vec<Vec<u8>>>,
    total: u64,
}

impl Streamed {
    /// Writes the leaves held in order, as far as they are.
    fn write(&mut self) -> std::io::Result<()> {
        while let Some(o) = self.leaves.get(self.next).and_then(|at| self.held.remove(at)) {
            for d in &o {
                self.w.write_all(d)?;
                self.total += d.len() as u64;
            }
            self.next += 1;
        }
        Ok(())
    }
}

/// The entries of the segments so far, as they were told to the extractor: numbered as they are
/// first told, each after its parent, those taken away kept (gone) so that the numbers hold.
#[derive(Default)]
struct Told {
    t: Tree,
    gone: Vec<bool>,
    /// By the parent and the name of each entry not gone, the entry.
    by_path: HashMap<(Option<usize>, Vec<u8>), usize>,
    /// By content of the archive (its leaf block, and the output of it), its number here.
    contents: HashMap<(usize, usize), usize>,
}

/// What a segment changed ([`Told::take`]).
struct Changed {
    /// The entries new or changed, in order (each after its parent), and those gone.
    told: Vec<usize>,
    gone: Vec<usize>,
    /// By content of the archive after the segment, its number here; and the first number of
    /// those new with the segment.
    mine: Vec<usize>,
    first_new: usize,
}

impl Told {
    /// Takes the tree of a segment more, `archive`'s (of that segment alone), merging it into
    /// those before as `merging` tells (spec, "Merging segments").
    fn take(&mut self, archive: &aqr_archive::Archive, merging: &Merging) -> Changed {
        let m = archive.tree().expect("an archive of a tree");
        let first_new = self.contents.len();
        let mine: Vec<usize> = (0..archive.contents_len())
            .map(|c| {
                let (leaf, output, _) = archive.content_at(c).expect("a content of the tree");
                let n = self.contents.len();
                *self.contents.entry((leaf, output)).or_insert(n)
            })
            .collect();
        let extra = |x: &aqr_archive::Extra| {
            let mut x = x.clone();
            x.forks.iter_mut().for_each(|f| f.1 = mine[f.1]);
            x
        };
        // (a directory of no entry extra keeps the one it had, and its forks)
        let given = |k: usize| merging.given.get(k).copied().unwrap_or(true);
        if given(0) {
            self.t.root = extra(&m.root);
        }
        let mut at = vec![0; m.entries.len()];
        let (mut told, mut gone) = (Vec::new(), Vec::new());
        for (k, e) in m.entries.iter().enumerate() {
            let parent = e.parent.map(|p| at[p]);
            let node = match e.node {
                EntryNode::File(c) => EntryNode::File(mine[c]),
                ref n => n.clone(),
            };
            let key = (parent, e.name.clone());
            let dir = node == EntryNode::Dir;
            let was = self.by_path.get(&key).copied();
            let mut entry = Entry { parent, name: e.name.clone(), node, extra: extra(&e.extra) };
            match was {
                Some(j) if (self.t.entries[j].node == EntryNode::Dir) == dir => {
                    at[k] = j;
                    if dir && !given(k + 1) {
                        entry.extra = self.t.entries[j].extra.clone();
                    }
                    if self.t.entries[j] != entry {
                        self.t.entries[j] = entry;
                        told.push(j);
                    }
                }
                _ => {
                    // (of another kind than it was: that taken away, and what was under it)
                    if let Some(j) = was {
                        self.gone[j] = true;
                        gone.push(j);
                    }
                    let j = self.t.entries.len();
                    self.t.entries.push(entry);
                    self.gone.push(false);
                    self.by_path.insert(key, j);
                    at[k] = j;
                    told.push(j);
                }
            }
        }
        for (dir, name) in &merging.tombstones {
            if let Some(j) = self.by_path.remove(&(dir.map(|d| at[d]), name.clone())) {
                self.gone[j] = true;
                gone.push(j);
            }
        }
        // (under those taken away; each entry after its parent)
        for j in 0..self.t.entries.len() {
            if let Some(p) = self.t.entries[j].parent
                && self.gone[p]
                && !self.gone[j]
            {
                self.gone[j] = true;
                gone.push(j);
                self.by_path.remove(&(Some(p), self.t.entries[j].name.clone()));
            }
        }
        told.sort_unstable();
        gone.sort_unstable();
        Changed { told, gone, mine, first_new }
    }

    /// The tree as it is, without the entries gone.
    fn alive(&self) -> Tree {
        let mut at = vec![None; self.t.entries.len()];
        let mut t = Tree { root: self.t.root.clone(), entries: Vec::new() };
        for (j, e) in self.t.entries.iter().enumerate() {
            if self.gone[j] || e.parent.is_some_and(|p| at[p].is_none()) {
                continue;
            }
            at[j] = Some(t.entries.len());
            t.entries.push(Entry { parent: e.parent.map(|p| at[p].unwrap()), ..e.clone() });
        }
        t
    }
}

/// Decodes the Aqueous archive of standard input to `to` ([module](self)): whether it was (not
/// skipped, as a frontend answers).
pub(crate) fn decompress_stdin(a: &Args, to: &To) -> Result<bool, String> {
    let input = Path::new("-");
    let err = |e: &dyn std::fmt::Display| format!("-: {e}");
    let spool = std::sync::Arc::new(
        aqr_common::fsio::temp_file("aqr-stdin")
            .map_err(|e| format!("standard input, kept in a temporary file: {e}"))?,
    );
    // (where it is extracted into a directory as it comes, or a single file to standard output;
    // else read whole)
    let framing = !a.testing() && a.at().is_none() && !(a.stdout && a.select.is_some());
    let (tx, rx) = mpsc::channel();
    // (not waited for where this ends first: an error ends the process)
    std::thread::spawn({
        let spool = spool.clone();
        move || read_in(&spool, tx, framing)
    });
    let start = Instant::now();
    let runner = Decoder::new(a.opt.threads);
    let ask = |p: &Path| output(a, p);
    let rec = std::cell::OnceCell::new();
    let seen = stats::Seen::new(0, a.stats.is_some());
    let view = std::sync::Arc::new(view::Decoding::new(bars(), Vec::new()));
    let ap = meta::Applier::new(a.preserve, a.quiet);
    let (_stopping, requested) = stop::extracting();
    let stopped = || requested.load(std::sync::atomic::Ordering::SeqCst);
    let mut x: Option<extract::Extractor> = None;
    let mut told = Told::default();
    // (the last segment's metadata block, and its status)
    let mut last: Option<(usize, Option<aqr_archive::Status>)> = None;
    let mut segments = Segments::new();
    // (the leaves evaluated before the first metadata block came: their outputs kept, or written
    // to standard output; and what the reader told after the last told)
    let mut spec = framing.then(Speculation::new);
    // (evaluated on threads of their own, as they are taken: one slow leaf not holding back the
    // others; what they made kept, or written, by them)
    let kept = std::sync::Arc::new(std::sync::Mutex::new(match framing && !a.stdout {
        true => Some(Kept {
            file: aqr_common::fsio::temp_file("aqr-ahead").map_err(|e| format!("a temporary file: {e}"))?,
            at: HashMap::new(),
            held: 0,
            len: 0,
        }),
        false => None,
    }));
    let streamed: std::sync::Arc<std::sync::Mutex<Option<Streamed>>> = Default::default();
    // (writing to standard output failed)
    let unwritten: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let mut queue = std::collections::VecDeque::new();
    let mut footer: Option<(usize, usize, bool)> = None;
    let mut broken: Option<String> = None;
    let mut whole = !framing;
    // (the contents lost, by their numbers here, each with why)
    let mut lost: Vec<(usize, Failure)> = Vec::new();
    // (how far decoding is, of the segments before the one decoded)
    let mut before = (0u64, 0u64);
    let len = ticking(a, &*view, || -> Result<Option<usize>, String> {
        std::thread::scope(|sc| {
            let mut jobs = Vec::new();
            // (the leaf data block written to standard output as it comes: what it is, its
            // decoding, and to where its data was taken)
            let mut stream: Option<(Receiving, LeafStream, usize)> = None;
            // (standard output opened for the single file: whether it is, not skipped)
            let open_out = |streamed: &std::sync::Mutex<Option<Streamed>>| -> Result<bool, String> {
                let mut st = streamed.lock().unwrap();
                if st.is_none() {
                    let Some((place, _)) = to.destination(a, false, false, &ask)? else { return Ok(false) };
                    begin("decompress", &[input.to_owned()], to.told(a, &place));
                    *st = Some(Streamed {
                        w: std::io::BufWriter::with_capacity(1 << 20, std::io::stdout()),
                        leaves: Vec::new(),
                        next: 0,
                        held: HashMap::new(),
                        total: 0,
                    });
                }
                Ok(true)
            };
            // (the leaves taken to be evaluated ahead, by where they start)
            let mut taken = std::collections::HashSet::new();
            let lost_ahead = std::sync::Mutex::new(Vec::new());
            loop {
                let heard = match queue.pop_front() {
                    Some(h) => Ok(h),
                    None => rx.recv(),
                };
                let at = match heard {
                    Ok(Heard::Whole(mut n)) => {
                        // (as far as the reader is: the latest of those told one after another)
                        while let Ok(h) = rx.try_recv() {
                            match h {
                                Heard::Whole(m) => n = m,
                                h => {
                                    queue.push_back(h);
                                    break;
                                }
                            }
                        }
                        if let Some(m) = unwritten.lock().unwrap().take() {
                            return Err(m);
                        }
                        // (not of an archive that comes whole in a moment: it gains nothing then)
                        if start.elapsed() < AHEAD_AFTER {
                            continue;
                        }
                        let Some(sp) = spec.as_mut().filter(|_| x.is_none() && !whole) else { continue };
                        if kept.lock().unwrap().as_ref().is_some_and(|k| k.bytes() >= KEPT_MAX) {
                            spec = None;
                            continue;
                        }
                        // SAFETY: as below
                        let map = unsafe { memmap2::MmapOptions::new().len(n).map(&*spool) }.map_err(|e| err(&e))?;
                        let ready = match sp.ready(&map, &runner) {
                            Ok(r) => r,
                            // (left to the archive whole, to tell)
                            Err(_) => {
                                spec = None;
                                continue;
                            }
                        };
                        if ready.is_empty() {
                            continue;
                        }
                        if a.stdout {
                            if !open_out(&streamed)? {
                                return Ok(None);
                            }
                            streamed.lock().unwrap().as_mut().unwrap().leaves = sp.leaves().to_vec();
                        }
                        taken.extend(ready.iter().copied());
                        let (kept, streamed, unwritten, runner) = (&kept, &streamed, &unwritten, &runner);
                        jobs.push(sc.spawn(move || {
                            let budget = Some(aqr_common::budget::global());
                            _ = Speculation::evaluate(&map, &ready, runner, budget, a.opt.threads, &|at, o| {
                                // (a leaf failing: evaluated again once what it is of is known, to tell)
                                let Ok(o) = o else { return Ok(()) };
                                if let Some(k) = kept.lock().unwrap().as_mut() {
                                    // (the rest evaluated once what they are of is known)
                                    return k.put(at, o).map_err(|e| Failure::Resource(e.to_string()));
                                }
                                let mut st = streamed.lock().unwrap();
                                let st = st.as_mut().expect("written to standard output");
                                st.held.insert(at, o);
                                st.write().map_err(|e| {
                                    let m = format!("standard output: {e}");
                                    unwritten.lock().unwrap().get_or_insert(m.clone());
                                    Failure::Resource(m)
                                })
                            });
                        }));
                        continue;
                    }
                    // (a leaf data block to standard output as its data comes, where it is the next
                    // leaf to write: not evaluated ahead then)
                    Ok(Heard::Got(mut n, mut receiving)) => {
                        // (as far as the reader is, where it is ahead: those told after it, of blocks whole,
                        // taken after this, the latest of them)
                        let mut whole_to = None;
                        while let Ok(h) = rx.try_recv() {
                            match h {
                                Heard::Got(m, r) => (n, receiving) = (m, r),
                                Heard::Whole(m) => whole_to = Some(m),
                                h => {
                                    queue.push_back(h);
                                    break;
                                }
                            }
                        }
                        if let Some(m) = whole_to {
                            queue.push_front(Heard::Whole(m));
                        }
                        if !a.stdout || whole {
                            continue;
                        }
                        if stream.is_none()
                            && let Some(sp) = spec.as_mut()
                            && let Some(r) = receiving
                            && let Some(leaf) = r.leaf
                            && streamed.lock().unwrap().as_ref().map_or(0, |st| st.next) == leaf
                            && let Some(ls) = LeafStream::new(r.ty, r.data_end - r.data)
                        {
                            if !open_out(&streamed)? {
                                return Ok(None);
                            }
                            sp.skip(r.at);
                            stream = Some((r, ls, r.data));
                        }
                        let Some((r, ls, fed)) = &mut stream else { continue };
                        let to_ = n.min(r.data_end);
                        if to_ > *fed {
                            // SAFETY: as below
                            let map =
                                unsafe { memmap2::MmapOptions::new().len(to_).map(&*spool) }.map_err(|e| err(&e))?;
                            let mut st = streamed.lock().unwrap();
                            let st = st.as_mut().unwrap();
                            let mut failed = None;
                            let r = ls.take(&map[*fed..to_], &mut |d: &[u8]| {
                                st.total += d.len() as u64;
                                st.w.write_all(d).map_err(|e| {
                                    let m = format!("standard output: {e}");
                                    failed = Some(m.clone());
                                    Failure::Resource(m)
                                })
                            });
                            if let Some(m) = failed {
                                return Err(m);
                            }
                            r.map_err(|e| {
                                format!("-: {} (what came before written to standard output)", exit::seen(e))
                            })?;
                            *fed = to_;
                        }
                        if *fed == r.data_end {
                            let (_, ls, _) = stream.take().unwrap();
                            ls.finish().map_err(|e| {
                                format!("-: {} (what came before written to standard output)", exit::seen(e))
                            })?;
                            let mut st = streamed.lock().unwrap();
                            let st = st.as_mut().unwrap();
                            st.next += 1;
                            st.write().map_err(|e| format!("standard output: {e}"))?;
                        }
                        continue;
                    }
                    Ok(Heard::Ended(n)) => {
                        jobs.drain(..).for_each(|j| _ = j.join());
                        if stream.is_some() {
                            exit::note(exit::Code::Invalid);
                            return Err("-: cut short (what came before written to standard output)".into());
                        }
                        if let Some(m) = unwritten.lock().unwrap().take() {
                            return Err(m);
                        }
                        return Ok(Some(n));
                    }
                    Ok(Heard::Failed(m)) => return Err(m),
                    Err(_) => return Err("standard input: not read to its end".into()),
                    Ok(Heard::Unframed(f)) => {
                        match x {
                            None => whole = true,
                            Some(_) => {
                                _ = broken.get_or_insert(f.map_or("not framed".into(), |f| exit::seen(f).to_string()))
                            }
                        }
                        continue;
                    }
                    Ok(Heard::Arrived(Arrived::Footer { at, end, content_after })) => {
                        footer = Some((at, end, content_after));
                        continue;
                    }
                    Ok(Heard::Arrived(Arrived::Metadata { .. })) if whole || broken.is_some() => continue,
                    // (standard output takes a single file, or one of PATH)
                    Ok(Heard::Arrived(Arrived::Metadata { .. })) if a.stdout => {
                        return Err(err(&"an archive of several files: -o - (standard output) of a PATH"));
                    }
                    Ok(Heard::Arrived(Arrived::Metadata { at, end })) => {
                        spec = None;
                        (at, end)
                    }
                };
                let (at, end) = at;
                // SAFETY: the bytes read so far, written once and not again (the file is this
                // process's alone, of no name)
                let map = unsafe { memmap2::MmapOptions::new().len(end).map(&*spool) }.map_err(|e| err(&e))?;
                let (mut archive, merging) = match segments.open(&map, &runner, a.opt.threads, at) {
                    Ok(r) => r,
                    // (before its first segment: read whole, repaired where it can be)
                    Err(_) if x.is_none() => {
                        whole = true;
                        continue;
                    }
                    Err(f) => {
                        broken = Some(exit::seen(f).to_string());
                        continue;
                    }
                };
                if x.is_none() {
                    let Some((place, force)) = to.destination(a, false, true, &ask)? else { return Ok(None) };
                    let shown = to.told(a, &place);
                    begin("decompress", &[input.to_owned()], shown);
                    _ = rec.set(stats::record(
                        a.stats,
                        "decompress",
                        "-".into(),
                        shown.map_or(String::new(), |o| o.display().to_string()),
                        a.opt.threads,
                    ));
                    x = Some(extract::Extractor::new(
                        place.unwrap(),
                        force,
                        a.links,
                        &ap,
                        &seen,
                        a.select.clone(),
                        &a.names,
                    )?);
                }
                let xr = x.as_ref().unwrap();
                archive.set_budget(aqr_common::budget::global());
                // (the segment's totals, as told)
                let totals = std::sync::Arc::new(std::sync::Mutex::new((0, 0)));
                if !a.quiet && view.shows() {
                    let (view, totals) = (view.clone(), totals.clone());
                    let b = before;
                    archive.on_progress(Some(std::sync::Arc::new(move |s| match s {
                        aqr_archive::Step::Reached(r) => {
                            let (d, e) = (r.decompressed, r.evaluated);
                            *totals.lock().unwrap() = (d.1, e.1);
                            view.tell(aqr_archive::Step::Reached(aqr_archive::Reached {
                                decompressed: (b.0 + d.0, b.0 + d.1),
                                evaluated: (b.1 + e.0, b.1 + e.1),
                            }));
                        }
                        s => view.tell(s),
                    })));
                }
                let changed = told.take(&archive, &merging);
                xr.remove(&told.t, &changed.gone)?;
                match xr.entries(&told.t, &changed.told) {
                    Err(_) if xr.skipped() => return Ok(None),
                    r => r?,
                }
                // the contents new with the segment (of the paths selected)
                let n = archive.contents_len();
                let selected = a.select.as_ref().map(|s| s.contents(archive.tree().unwrap(), n));
                let wanted: Vec<bool> = (0..n)
                    .map(|c| changed.mine[c] >= changed.first_new && selected.as_ref().is_none_or(|s| s[c]))
                    .collect();
                let given = std::sync::Mutex::new(vec![false; n]);
                // (those of the leaves taken ahead, of the first segment: written as they are
                // evaluated, while the others still are; those that failed evaluated with the rest)
                let mut rest = wanted.clone();
                let file = kept.lock().unwrap().as_ref().map(|k| k.file.try_clone());
                if let Some(file) = file {
                    let file = file.map_err(|e| format!("a temporary file: {e}"))?;
                    let mut by_at: HashMap<usize, Ahead> = HashMap::new();
                    for c in (0..n).filter(|&c| wanted[c]) {
                        let (l, o, size) = archive.content_at(c).expect("a content of the tree");
                        if let Some(at) = archive.leaf_position(l).filter(|at| taken.contains(at)) {
                            by_at.entry(at).or_default().push((c, o, size));
                            rest[c] = false;
                        }
                    }
                    let mut ahead = 0;
                    loop {
                        let finished = jobs.iter().all(|j| j.is_finished());
                        let mut wave: Vec<(usize, Option<Out>, u64)> = Vec::new();
                        if let Some(k) = kept.lock().unwrap().as_mut() {
                            let came: Vec<(usize, Ahead)> = by_at.extract_if(|at, _| k.at.contains_key(at)).collect();
                            for (at, cs) in came {
                                let mut outs: Vec<Option<Out>> =
                                    k.at.remove(&at).unwrap().into_iter().map(Some).collect();
                                wave.extend(
                                    cs.into_iter()
                                        .map(|(c, o, size)| (c, outs.get_mut(o).and_then(Option::take), size)),
                                );
                            }
                        }
                        ahead += wave.len();
                        write_ahead(&wave, &file, a.opt.threads, |c, d| {
                            given.lock().unwrap()[c] = true;
                            match d {
                                Some(d) => xr.content(changed.mine[c], d),
                                None => {
                                    let m = "a file of another size than its entry's, or of no output";
                                    lost_ahead.lock().unwrap().push((c, Failure::Invalid(m.into())));
                                    Ok(())
                                }
                            }
                        })?;
                        if by_at.is_empty() {
                            break;
                        }
                        if finished {
                            // (failed: evaluated with the rest)
                            by_at.drain().flat_map(|(_, cs)| cs).for_each(|(c, ..)| rest[c] = true);
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    for (c, f) in std::mem::take(&mut *lost_ahead.lock().unwrap()) {
                        xr.lose(changed.mine[c])?;
                        lost.push((changed.mine[c], f));
                    }
                    tell_ahead(ahead);
                }
                // (of leaves of no file of the first segment, too: done before the outputs go)
                jobs.drain(..).for_each(|j| _ = j.join());
                *kept.lock().unwrap() = None;
                let writing = std::sync::Mutex::new(None);
                let r = archive.contents_of(a.opt.threads, Some(&rest), |c, d| {
                    if stopped() {
                        return Err(Failure::Resource("stopped".into()));
                    }
                    given.lock().unwrap()[c] = true;
                    xr.content(changed.mine[c], d).map_err(|m| {
                        writing.lock().unwrap().get_or_insert(m.clone());
                        Failure::Resource(m)
                    })
                });
                if let Some(m) = writing.into_inner().unwrap() {
                    return Err(m);
                }
                if stopped() {
                    let files = told.alive().entries.iter().filter(|e| matches!(e.node, EntryNode::File(_))).count();
                    let (done, removed) = x.take().unwrap().stop(&told.t)?;
                    let (n, bytes, out) = done.unwrap_or_default();
                    if !a.quiet {
                        eprintln!(
                            "aqr: stopped: {n} of {files}+ files ({}) extracted into {}; {removed} not written whole removed",
                            size(bytes as f64),
                            out.display()
                        );
                    }
                    ipc::tell(serde_json::json!({"event": "stopped", "kept": {"files": n, "bytes": bytes}}));
                    stop::exit(130);
                }
                let l = not_given(r, &given.into_inner().unwrap(), Some(&wanted)).map_err(|e| err(&exit::seen(e)))?;
                for (c, f) in l {
                    xr.lose(changed.mine[c])?;
                    lost.push((changed.mine[c], f));
                }
                let t = *totals.lock().unwrap();
                before = (before.0 + t.0, before.1 + t.1);
                last = Some((at, archive.status()));
            }
        })
    })?;
    let Some(len) = len else { return Ok(false) };
    // read whole: as a file is (a single file of the leaves evaluated ahead)
    let Some(x) = x else {
        let map;
        let c: &[u8] = match len {
            0 => &[],
            // SAFETY: as above, all of it read
            _ => {
                map = unsafe { memmap2::MmapOptions::new().len(len).map(&*spool) }.map_err(|e| err(&e))?;
                &map
            }
        };
        let streamed = streamed.lock().unwrap().take();
        let (streamed, rest) = match streamed {
            Some(st) if st.next > 0 => (None, Some(st)),
            st => (st, None),
        };
        if let Some(st) = rest {
            return stdout_rest(a, input, c, footer, st, &runner, len, start);
        }
        let held = std::sync::Mutex::new(streamed.map(|st| st.held).unwrap_or_default());
        let kept = kept.lock().unwrap().take();
        let has = |at: usize| match &kept {
            Some(k) => k.at.contains_key(&at),
            None => held.lock().unwrap().contains_key(&at),
        };
        let get = |at: usize| match &kept {
            Some(k) => k.get_all(at).map_err(|e| Failure::Resource(format!("a temporary file: {e}"))),
            None => Ok(held.lock().unwrap().remove(&at).expect("held")),
        };
        let given = Given { has: &has, get: &get };
        let ahead = kept.as_ref().map_or(held.lock().unwrap().len(), |k| k.at.len());
        tell_ahead(ahead);
        let any = ahead > 0;
        return decompress_bytes(a, input, c, to, any.then_some(&given));
    };
    let (last_at, status) = last.expect("a segment extracted");
    // the archive ended where its footer is, after the last segment extracted
    if broken.is_none() {
        broken = match footer {
            None => Some("cut short: what came after its last segment lost".into()),
            Some((.., true)) => Some("content blocks after its last metadata block".into()),
            Some((f, end, _)) => {
                // SAFETY: as above
                let map = unsafe { memmap2::MmapOptions::new().len(end).map(&*spool) }.map_err(|e| err(&e))?;
                match aqr_archive::footer_of(&map) {
                    Some((r, Some(m))) if r.start == f && m == last_at => {
                        if !a.quiet && len > end {
                            let n = bytes_of((len - end) as u64);
                            eprintln!("-: {n} after the archive left out");
                        }
                        None
                    }
                    _ => Some("a footer not of its last metadata block".into()),
                }
            }
        };
    }
    if !a.quiet {
        tell_incomplete(status, input);
    }
    let names = x.names();
    let refused = x.refused();
    let done = x.finish(&told.t)?;
    tell_names(a, input, names.told());
    let Some((files, total, out)) = done else { return Ok(false) };
    if !a.quiet {
        summary_d(input, Some(&out), files, total, start);
    }
    end(Some(&out), files, len as u64, total, start);
    if let Some(m) = broken {
        exit::note(exit::Code::Invalid);
        return Err(err(&format!("{m} (the segments before extracted)")));
    }
    if let Some(s) = &a.select {
        s.check(&told.alive(), &|_| Vec::new()).map_err(|e| err(&e))?;
    }
    if !lost.is_empty() {
        let paths = tree_content_paths(&told.t);
        for (c, f) in &lost {
            exit::note(exit::Code::of(f));
            eprintln!("-: {}: lost ({f})", paths.get(*c).map_or("", |p| p));
        }
        let n = lost.len();
        return Err(err(&format!("{n} file{} lost", plural(n))));
    }
    if refused > 0 {
        let what = if refused == 1 { "entry" } else { "entries" };
        exit::note(exit::Code::Incomplete);
        return Err(err(&format!("{refused} {what} not extracted (told above)")));
    }
    if let (Some(s), Some(Some(rec))) = (&a.stats, rec.into_inner()) {
        s.add(stats::Run {
            mode: "decompress",
            input: "-".into(),
            output: out.display().to_string(),
            seconds: start.elapsed().as_secs_f64(),
            threads: a.opt.threads,
            read: len as u64,
            written: total,
            overhead: None,
            contents: seen.contents(tree_content_paths(&told.t)),
            fallbacks: Vec::new(),
            hints: Vec::new(),
            trace: rec.finish(),
        });
    }
    Ok(true)
}

/// The rest of the single file of archive `c` (of standard input, `len` bytes, ending with
/// `footer`) to standard output, the leaves before `st.next` written already ([`Streamed`]).
#[allow(clippy::too_many_arguments)]
fn stdout_rest(
    a: &Args,
    input: &Path,
    c: &[u8],
    footer: Option<(usize, usize, bool)>,
    mut st: Streamed,
    runner: &Decoder,
    len: usize,
    start: Instant,
) -> Result<bool, String> {
    let err = |e: &dyn std::fmt::Display| format!("-: {e} (what came before written to standard output)");
    let Some((_, ends, _)) = footer else {
        exit::note(exit::Code::Invalid);
        return Err(err(&"cut short"));
    };
    let archive = aqr_archive::open(&c[..ends], runner).map_err(|e| err(&exit::seen(e)))?;
    if archive.tree().is_some() {
        return Err(err(&"an archive of several files: -o - (standard output) of a PATH"));
    }
    if !a.quiet && len > ends {
        eprintln!("-: {} after the archive left out", bytes_of((len - ends) as u64));
    }
    tell_ahead(st.next + st.held.len());
    let held = std::sync::Mutex::new(std::mem::take(&mut st.held));
    let mut failed = None;
    let r = archive.write_file_after(
        a.opt.threads,
        st.next,
        &|at| held.lock().unwrap().contains_key(&at),
        &|at| Ok(held.lock().unwrap().remove(&at).expect("held")),
        &mut |d: &[u8]| {
            st.w.write_all(d).map_err(|e| {
                let m = e.to_string();
                failed = Some(e);
                Failure::Resource(m)
            })
        },
    );
    let n = match (r, failed) {
        (_, Some(e)) => return Err(format!("standard output: {e}")),
        (r, None) => r.map_err(|e| err(&exit::seen(e)))?,
    };
    st.w.flush().map_err(|e| format!("standard output: {e}"))?;
    let total = st.total + n;
    if !a.quiet {
        summary_d(input, Some(Path::new("-")), 1, total, start);
    }
    end(Some(Path::new("-")), 1, len as u64, total, start);
    Ok(true)
}
