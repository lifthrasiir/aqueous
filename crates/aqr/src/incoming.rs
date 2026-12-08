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
//! Standard input is read whole first, as a file would be, where it is not an unencrypted
//! archive of a tree extracted into a directory: an encrypted or overlay archive, one of no
//! metadata block (a single file), one tested, `-o -` (a path of it to standard output), `--at`,
//! and one that does not open before its first segment is whole (read whole, it is repaired
//! where it can be). Damaged after a segment was extracted, what came before is kept, told.

use super::*;
use aqr_archive::incoming::{Arrived, Incoming, Kind, Merging, Segments};
use std::collections::HashMap;
use std::io::Read;
use std::sync::mpsc;

/// What the reader of standard input tells ([`read_in`]).
enum Heard {
    Arrived(Arrived),
    /// Not framed (any more): not an unencrypted archive, or its framing failed (why).
    Unframed(Option<Failure>),
    /// All of it read: its bytes.
    Ended(usize),
    Failed(String),
}

/// Reads standard input to its end into `spool`, framing it where `framing`, telling `tx`.
fn read_in(spool: &fs::File, tx: mpsc::Sender<Heard>, framing: bool) {
    let mut stdin = std::io::stdin().lock();
    let mut buf = vec![0u8; 1 << 20];
    let mut incoming = framing.then(Incoming::new);
    let mut len = 0;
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
        match i.take(&buf[..n]) {
            Ok(arrived) => arrived.into_iter().for_each(|x| _ = tx.send(Heard::Arrived(x))),
            Err(f) => {
                _ = tx.send(Heard::Unframed(Some(f)));
                incoming = None;
                continue;
            }
        }
        if matches!(i.kind(), Some(Kind::Other | Kind::Overlay)) {
            _ = tx.send(Heard::Unframed(None));
            incoming = None;
        }
    }
    if let Some(Err(f)) = incoming.as_ref().map(Incoming::finish) {
        _ = tx.send(Heard::Unframed(Some(f)));
    }
    _ = tx.send(Heard::Ended(len));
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
    // (where it is extracted into a directory as it comes; else read whole)
    let framing = !a.stdout && !a.testing() && a.at().is_none();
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
    let mut footer: Option<(usize, usize, bool)> = None;
    let mut broken: Option<String> = None;
    let mut whole = !framing;
    // (the contents lost, by their numbers here, each with why)
    let mut lost: Vec<(usize, Failure)> = Vec::new();
    // (how far decoding is, of the segments before the one decoded)
    let mut before = (0u64, 0u64);
    let len = ticking(a, &*view, || -> Result<Option<usize>, String> {
        loop {
            let at = match rx.recv() {
                Ok(Heard::Ended(n)) => return Ok(Some(n)),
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
                Ok(Heard::Arrived(Arrived::Metadata { at, end })) => (at, end),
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
            let writing = std::sync::Mutex::new(None);
            let r = archive.contents_of(a.opt.threads, Some(&wanted), |c, d| {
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
    })?;
    let Some(len) = len else { return Ok(false) };
    // read whole: as a file is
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
        return decompress_bytes(a, input, c, to);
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
