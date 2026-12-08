//! The batches being made ahead of the writer: what they share ([`Ctx`]), the pipe between those
//! making them and the writer ([`Pipe`]), and what they drop ([`Later`]).

use super::*;

/// What a batch made drops, dropped on threads of their own ([`Later::drop`]), all of them joined
/// as it is dropped: of linux-4.0.1 at -1, its encoder and formula took 0.12 s of the thread
/// making the archive, of 10gb's 1.1 s, for which nothing else was written.
#[derive(Default)]
pub(super) struct Later(Mutex<Vec<std::thread::JoinHandle<()>>>);

impl Later {
    /// `t` dropped on a thread of its own (here, where none can be made: the thread's closure,
    /// which holds it, dropped as it fails).
    pub(super) fn drop<T: Send + 'static>(&self, t: T) {
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|h| !h.is_finished());
        if let Ok(h) = std::thread::Builder::new().name("aqr-drop".into()).spawn(move || drop(t)) {
            held.push(h);
        }
    }
}

impl Drop for Later {
    fn drop(&mut self) {
        for h in std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner())) {
            let _ = h.join();
        }
    }
}

/// What the batches being made share ([`compress_tree_noting`]).
pub(super) struct Ctx<'a, S: ?Sized> {
    pub(super) later: &'a Later,
    pub(super) src: &'a S,
    pub(super) opt: &'a Options,
    pub(super) notes: &'a Notes,
    pub(super) batches: &'a [Vec<usize>],
    /// The bytes of each batch, as it is let in ([`AHEAD`]).
    pub(super) weights: &'a [u64],
    /// The contents found as entries or members of others ([`together`]).
    pub(super) entries: &'a HashSet<usize>,
    /// The entries archived, those of each segment written as it is closed.
    pub(super) tree: &'a Tree,
    pub(super) stop: Option<&'a Stop<'a>>,
    /// The files to take apart by others ([`crate::siblings`]).
    pub(super) siblings: Option<std::sync::Arc<crate::siblings::Plan>>,
    /// What became of the contents that a rewriter of [`Options::lossy`] took, as they are read.
    pub(super) lossy: &'a Mutex<HashMap<usize, crate::lossy::Rewrite>>,
    /// The contents made again as they were ([`crate::lossy::Rewriting::revoke`]).
    pub(super) revoke: &'a (dyn Fn(usize) -> Option<crate::lossy::Rewrite> + Sync),
}

impl<S: ?Sized> Ctx<'_, S> {
    pub(super) fn stopping(&self) -> bool {
        self.stop.is_some_and(Stop::is_requested)
    }

    /// Whether content `c`, read, is a file that `--lossy` rewrote.
    pub(super) fn rewritten(&self, c: usize) -> bool {
        matches!(self.lossy.lock().unwrap().get(&c), Some(crate::lossy::Rewrite::Made { .. }))
    }
}

/// The batches being made: read in order (under [`Pipe::reader`]) as there is room for them,
/// each analyzed by the thread making the archive or, as a worker is free, by the helper
/// ([`Pipe::help`]), and written in order by the thread making the archive ([`Writer::run`]).
pub(super) struct Pipe {
    pub(super) reader: Mutex<Reader>,
    pub(super) state: Mutex<State>,
    pub(super) changed: Condvar,
}

/// The contents read: the first of each hash and length.
pub(super) struct Reader {
    pub(super) first: HashMap<(u128, usize), usize>,
}

/// Of each content of a batch read, its bytes and the content before it of the same content.
pub(super) type Lens = Vec<(u64, Option<usize>)>;

pub(super) struct State {
    /// The batches let in, and the weight of those not yet written.
    pub(super) claimed: usize,
    pub(super) held: u64,
    /// The batches analyzed, by index: their files and analysis, or none where nothing is to
    /// be made of the batch (its files all of contents before it).
    pub(super) made: Vec<Option<(Lens, Option<Ready>)>>,
    pub(super) failed: Option<io::Error>,
    /// Whether the archive is written (or failed), for the helper to stop.
    pub(super) written: bool,
}

impl State {
    /// Whether the next batch to let in has room: those let in and not yet written are none,
    /// or with it of at most [`ahead`] batches' bytes, its bytes fitting in the budget of the
    /// process beside the heap in use ([`aqr_common::budget::global`]: what it holds, as its
    /// data is inflated, is about as many bytes again).
    pub(super) fn room<S: ?Sized>(&self, cx: &Ctx<S>) -> bool {
        let w = cx.weights[self.claimed];
        self.held == 0
            || (self.held.saturating_add(w) <= (cx.opt.batch as u64).saturating_mul(ahead(cx.opt))
                && aqr_common::budget::global().room().fits(w))
    }
}

/// How often those waiting for room for a batch look again: the heap tells nobody as it
/// shrinks ([`State::room`]).
pub(super) const LOOK: std::time::Duration = std::time::Duration::from_millis(10);

/// The files of a batch read and their data (none: all of contents before it).
pub(super) type Taken = Option<(Vec<File>, Vec<Bytes>)>;

/// A batch let in: its index, its contents' [`Lens`], and what is [`Taken`] of it.
pub(super) type Claimed = (usize, Lens, Taken);

/// A batch analyzed: its files and their analysis.
pub(super) type Ready = (Vec<File>, Analyzed);

impl Pipe {
    /// Lets in and reads the next batch, where there is one and room for it.
    pub(super) fn claim<S: Source + ?Sized>(&self, cx: &Ctx<S>) -> Option<Claimed> {
        // (read in order: the reader held from letting in to reading)
        let mut reader = self.reader.lock().unwrap();
        let i = {
            let mut st = self.state.lock().unwrap();
            let i = st.claimed;
            if st.failed.is_some() || i >= cx.batches.len() || cx.stopping() {
                return None;
            }
            if !st.room(cx) {
                return None;
            }
            (st.claimed, st.held) = (i + 1, st.held.saturating_add(cx.weights[i]));
            i
        };
        match reader.read(i, cx) {
            Ok((lens, taken)) => Some((i, lens, taken)),
            Err(e) => {
                self.state.lock().unwrap().failed.get_or_insert(e);
                self.changed.notify_all();
                None
            }
        }
    }

    /// Analyzes batch `i` of `taken`, for the writer.
    pub(super) fn analyze<S: Source + ?Sized>(&self, (i, lens, taken): Claimed, cx: &Ctx<S>) {
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            taken.map(|(files, data)| {
                // (what is cut out of the files mapped shared, not copied: an image's files, say)
                let _known: Vec<_> = data.iter().map(aqr_formula::store::known).collect();
                let a = analyze(
                    i,
                    &files,
                    data,
                    &HashSet::new(),
                    cx.opt,
                    cx.notes,
                    cx.siblings.clone(),
                    cx.src.len() == 1,
                    &EarlierOf(cx.src),
                );
                (files, a)
            })
        }));
        let mut st = self.state.lock().unwrap();
        match made {
            Ok(made) => st.made[i] = Some((lens, made)),
            // (the writer stopped rather than waiting for the batch)
            Err(p) => {
                st.failed.get_or_insert(io::Error::other(format!("batch {i} not analyzed: a panic")));
                drop(st);
                self.changed.notify_all();
                std::panic::resume_unwind(p);
            }
        }
        drop(st);
        self.changed.notify_all();
    }

    /// What the helper does until the archive is written: lets in and analyzes a batch on a
    /// worker of the pool as one is free, where there is room for one.
    pub(super) fn help<S: Source + ?Sized>(&self, cx: &Ctx<S>) {
        // (none with a pool of one worker, which makes the archive: waiting for it to be free,
        // the helper would hold up the end of the archive, which waits for the helper)
        if aqr_common::pool::size() < 2 {
            return;
        }
        loop {
            {
                let mut st = self.state.lock().unwrap();
                loop {
                    if st.written || st.failed.is_some() || st.claimed >= cx.batches.len() || cx.stopping() {
                        return;
                    }
                    if st.room(cx) {
                        break;
                    }
                    st = self.changed.wait_timeout(st, LOOK).unwrap().0;
                }
            }
            // (the batch let in only once a worker is free, unless the writer has let it in
            // meanwhile)
            aqr_common::pool::run(|| {
                if let Some(c) = self.claim(cx) {
                    self.analyze(c, cx);
                }
            });
        }
    }
}

impl Reader {
    /// Batch `i` read, its files but those of contents before it.
    pub(super) fn read<S: Source + ?Sized>(&mut self, i: usize, cx: &Ctx<S>) -> io::Result<(Lens, Taken)> {
        let _s = aqr_common::trace::span("read");
        let (src, batch) = (cx.src, &cx.batches[i]);
        let bytes = batch.iter().map(|&c| src.size(c)).sum();
        cx.notes.send(Note::Batch { batch: i, bytes, verify: cx.opt.verify, contents: batch.clone() });
        // (each file's facts made as it is read, on the threads reading, but of those the same as
        // a content of a batch before: of 48,933 files of a Linux tree, the formats looked for
        // one after another took 3.3 s, the batch read in 0.3 s)
        let first = &self.first;
        let read = aqr_common::pool::par_map(batch.len(), cx.opt.threads, |i| {
            let c = batch[i];
            let d = src.read(c)?;
            let hash = xxhash_rust::xxh3::xxh3_128(&d);
            let f = (!first.contains_key(&(hash, d.len())))
                .then(|| File::of(c, &d, hash, src.kind(c), cx.entries.contains(&c)));
            Ok::<_, io::Error>((d, hash, f))
        });
        let mut files: Vec<File> = Vec::with_capacity(batch.len());
        let mut data = Vec::with_capacity(batch.len());
        let mut lens = Vec::with_capacity(batch.len());
        for (&c, d) in batch.iter().zip(read) {
            let (d, hash, f) = d?;
            lens.push((d.len() as u64, None));
            match self.first.entry((hash, d.len())) {
                std::collections::hash_map::Entry::Occupied(e) => lens.last_mut().unwrap().1 = Some(*e.get()),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(c);
                    let mut f = f.expect("made of a content not of a batch before");
                    f.rewritten = cx.rewritten(c);
                    files.push(f);
                    data.push(d);
                }
            }
        }
        Ok((lens, (!files.is_empty()).then_some((files, data))))
    }
}
