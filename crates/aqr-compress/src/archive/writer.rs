//! The archive written so far ([`Writer`]): its segments, commits and mirror blocks, and where it is
//! written ([`Out`]).

use super::*;

/// The archive written so far, a batch after another in their order, closing a segment after
/// the batch that makes it [`Options::segment`] bytes long.
pub(super) struct Writer {
    pub(super) w: SegmentWriter,
    pub(super) at: Vec<Option<ContentAt>>,
    pub(super) r: Report,
    /// The batch to write next.
    pub(super) next: usize,
    /// Whether the last batches are held back, at least [`aqr_archive::mirror::FAR`] bytes of them, for
    /// the metadata block's mirror block to be written before them ([`Options::mirrors`]).
    pub(super) hold: bool,
    pub(super) held: std::collections::VecDeque<HeldBack>,
    pub(super) held_len: usize,
    /// The contents of the segment being written (those of the same content as one before it
    /// too), where it starts, and the segments closed.
    pub(super) segment: Vec<usize>,
    pub(super) segment_at: usize,
    pub(super) segments: usize,
    /// Of the contents of segments closed that contents of this one are the same as: the one
    /// of them made again in this one.
    pub(super) again: HashMap<usize, usize>,
    /// Where the last metadata block written ends: the blocks before it are mirrored before the
    /// next one ([`Options::mirrors`]).
    pub(super) metadata_end: Option<u64>,
    /// Bytes of the mirror blocks written between batches.
    pub(super) inserted: usize,
    /// Where the archive starts in the file, where it is committed as it is written, at each
    /// segment closed ([`Output::commits`]).
    pub(super) commit: Option<u64>,
    /// Whether it is committed once, as it ends ([`Output::commits_once`]).
    pub(super) once: bool,
    /// By content, the files of it (each hard link).
    pub(super) files_of: Vec<u64>,
    /// The least archive-wide link group of the archive appended to ([`Appending`]): those of
    /// the segments written taken below it.
    pub(super) link_groups: i128,
    /// The entries of no content (directories, links, specials, of no fork), in order, which the
    /// segments take as far as there is room ([`Options::entries`]), and the first of them not
    /// yet taken.
    pub(super) loose: Vec<usize>,
    pub(super) loose_at: usize,
    /// The entries the segment being written takes (with the directories they are in) by the
    /// contents of its batches, by index and as listed, and their weight ([`costs`]).
    pub(super) taken: Vec<bool>,
    pub(super) taken_list: Vec<usize>,
    pub(super) taken_weight: u64,
    pub(super) owners: Owners,
    pub(super) costs: Vec<u64>,
}

/// The bytes of a metadata block decoded that the entries of a segment are to take at most, by
/// [`costs`]: below the 128 MiB of every block kind but the leaf data (spec, S79), leaving room
/// for the rest of the block (its counts, its archive-wide members).
pub(super) const METADATA_BUDGET: u64 = 120 << 20;

/// By entry of `tree`, the most bytes it takes of a metadata block decoded
/// ([`aqr_archive::entry_len`]), but at least a `max`th of [`METADATA_BUDGET`]: a segment takes
/// entries as long as their sum is within it, no more than `max` of them.
pub(super) fn costs(tree: &Tree, max: usize) -> Vec<u64> {
    let least = METADATA_BUDGET / max.max(1) as u64;
    tree.entries.iter().map(|e| (aqr_archive::entry_len(e) as u64).max(least)).collect()
}

/// By content, the entries of a tree of it (its file, or one of its forks): those a segment takes
/// with it.
pub(super) struct Owners {
    pub(super) at: Vec<usize>,
    pub(super) entries: Vec<usize>,
}

impl Owners {
    pub(super) fn new(tree: &Tree, n: usize) -> Owners {
        let each = |f: &mut dyn FnMut(usize, usize)| {
            for (k, e) in tree.entries.iter().enumerate() {
                if let EntryNode::File(c) = e.node {
                    f(c, k);
                }
                e.extra.forks.iter().for_each(|fk| f(fk.1, k));
            }
        };
        let mut at = vec![0; n + 1];
        each(&mut |c, _| at[c + 1] += 1);
        (0..n).for_each(|c| at[c + 1] += at[c]);
        let mut entries = vec![0; at[n]];
        let mut next = at.clone();
        each(&mut |c, k| {
            entries[next[c]] = k;
            next[c] += 1;
        });
        Owners { at, entries }
    }

    pub(super) fn of(&self, c: usize) -> &[usize] {
        &self.entries[self.at[c]..self.at[c + 1]]
    }
}

/// Puts in `new` entry `k` of `tree` and the directories it is in, as far as one is neither
/// `taken` nor in it already.
pub(super) fn take(tree: &Tree, k: usize, taken: impl Fn(usize) -> bool, new: &mut HashSet<usize>) {
    let mut at = Some(k);
    while let Some(k) = at {
        if taken(k) || !new.insert(k) {
            break;
        }
        at = tree.entries[k].parent;
    }
}

/// By content of `tree` (of `n`), the files of it (each hard link).
pub(super) fn files_of(tree: &Tree, n: usize) -> Vec<u64> {
    let mut of = vec![0; n];
    for e in &tree.entries {
        if let EntryNode::File(c) = e.node {
            of[c] += 1;
        }
    }
    of
}

pub(super) fn bad_tree(e: aqr_formula::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, e.0)
}

/// The footer at `f` of the commit before made a spacer block, once the one after is durable:
/// its head first, and once that is durable the rest of it zeroed.
pub(super) fn kill_footer(o: &mut dyn Output, f: std::ops::Range<usize>) -> io::Result<()> {
    let k = aqr_archive::kill(f.len());
    o.patch(f.start as u64, &k)?;
    o.sync()?;
    o.patch((f.start + k.len()) as u64, &vec![0; f.len() - k.len()])
}

/// Where the archive is written: as it is, or with mirror blocks ([`Options::mirrors`]).
pub(super) enum Out<'a> {
    Plain(&'a mut dyn Output),
    // (boxed: far larger than the other)
    Mirrored(Box<aqr_archive::Mirroring<&'a mut dyn Output>>),
}

impl Out<'_> {
    /// The output written to, past the mirror blocks.
    pub(super) fn output(&mut self) -> &mut dyn Output {
        match self {
            Out::Plain(o) => &mut **o,
            Out::Mirrored(m) => &mut **m.get_mut(),
        }
    }

    /// Bytes of the mirror and recovery blocks written (and of the footer as it grew).
    pub(super) fn added(&self) -> u64 {
        match self {
            Out::Plain(_) => 0,
            Out::Mirrored(m) => m.added(),
        }
    }

    /// Bytes of the recovery blocks written.
    pub(super) fn recovery(&self) -> u64 {
        match self {
            Out::Plain(_) => 0,
            Out::Mirrored(m) => m.recovery(),
        }
    }
}

impl Write for Out<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Out::Plain(o) => o.write(buf),
            Out::Mirrored(m) => m.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Out::Plain(o) => o.flush(),
            Out::Mirrored(m) => m.flush(),
        }
    }
}

/// The root of `i` in the union-find forest `parent` (a root is its own parent), the path halved.
pub(super) fn root_of(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        (parent[i], i) = (parent[parent[i]], parent[i]);
    }
    i
}

/// The contents of each entry of `tree` (its file's and its forks', and the root's forks) in one
/// group of `group` (each content's first of those that may hold each other, [`together`]),
/// which are in a batch together: an entry is of the segment of its contents.
pub(super) fn entry_units(tree: &Tree, group: &mut [usize]) {
    let extras = std::iter::once(&tree.root).chain(tree.entries.iter().map(|e| &e.extra));
    let nodes = std::iter::once(None).chain(tree.entries.iter().map(|e| Some(&e.node)));
    let mut joined: Vec<Vec<usize>> = Vec::new();
    for (x, node) in extras.zip(nodes) {
        let file = match node {
            Some(&EntryNode::File(c)) => Some(c),
            _ => None,
        };
        let cs: Vec<usize> = file.into_iter().chain(x.forks.iter().map(|f| f.1)).collect();
        if cs.len() > 1 {
            joined.push(cs);
        }
    }
    if joined.is_empty() {
        return;
    }
    // (the groups joined, each the least of them)
    // (a group is the first content in it, below the number of contents)
    let mut parent: Vec<usize> = (0..group.len()).collect();
    for cs in joined {
        let roots: Vec<usize> = cs.iter().map(|&c| root_of(&mut parent, group[c])).collect();
        let least = *roots.iter().min().expect("contents");
        roots.iter().for_each(|&r| parent[r] = least);
    }
    for g in group.iter_mut() {
        *g = root_of(&mut parent, *g);
    }
}

impl Writer {
    /// Writes the leaves of the contents imported ([`Source::imported`]), the first of the
    /// segment: of the archive appended to as it was, before what the segments written change
    /// of it.
    pub(super) fn imports<S: Source + ?Sized>(
        &mut self,
        cx: &Ctx<S>,
        tell: &(dyn Fn(Event) + Sync),
        out: &mut Out,
    ) -> io::Result<()> {
        self.continued(cx, tell, out)?;
        let imported: Vec<(usize, aqr_archive::Imported)> =
            (0..cx.src.len()).filter_map(|c| Some((c, cx.src.imported(c)?))).collect();
        if imported.is_empty() {
            return Ok(());
        }
        let enc = aqr_archive::Encoder::with_threads(cx.opt.level, cx.opt.threads);
        let files: Vec<aqr_archive::Imported> = imported.iter().map(|(_, i)| i.clone()).collect();
        let mut leaf_at = Vec::with_capacity(files.len());
        let pad = self.w.pad().to_vec();
        let blocks = self.w.imports(&enc, &files, &mut leaf_at).map_err(bad_tree)?;
        out.write_all(&pad)?;
        out.write_all(&blocks)?;
        // (each file's share of the blocks: of its formula block, and of the import block's by
        // its number)
        let share = blocks.len() as f64 / files.len() as f64;
        let contents: Vec<usize> = imported.iter().map(|&(c, _)| c).collect();
        for (&(c, ref i), &leaf) in imported.iter().zip(&leaf_at) {
            self.at[c] = Some(ContentAt { leaf, output: 0, size: i.size });
            let f = &mut self.r.files[c];
            (f.imported, f.len, f.archived) = (true, i.size, share);
        }
        self.segment.extend_from_slice(&contents);
        tell(Event::Written { contents: &contents, report: &self.r });
        Ok(())
    }

    /// Writes the leaves of the contents continuing a file ([`Source::continued`]), each as it is
    /// read, in the first segment.
    fn continued<S: Source + ?Sized>(
        &mut self,
        cx: &Ctx<S>,
        tell: &(dyn Fn(Event) + Sync),
        out: &mut Out,
    ) -> io::Result<()> {
        let enc = aqr_archive::Encoder::with_threads(cx.opt.level, cx.opt.threads);
        for c in 0..cx.src.len() {
            let Some(k) = cx.src.continued(c) else { continue };
            let d = cx.src.read(c)?;
            cx.src.intact(c)?;
            let pad = self.w.pad().to_vec();
            let (blocks, leaf) = self.w.continued(&enc, &k, &d).map_err(bad_tree)?;
            out.write_all(&pad)?;
            out.write_all(&blocks)?;
            let size = k.import.size + d.len() as u64;
            self.at[c] = Some(ContentAt { leaf, output: 0, size });
            let f = &mut self.r.files[c];
            (f.len, f.archived) = (d.len() as u64, blocks.len() as f64);
            self.r.read += d.len() as u64;
            cx.src.done(c);
            self.segment.push(c);
            tell(Event::Written { contents: &[c], report: &self.r });
        }
        Ok(())
    }

    /// Writes the batches in order: the next as it is analyzed, else analyzing the next to let
    /// in where there is room for it, else waiting.
    pub(super) fn run<S: Source + ?Sized>(
        &mut self,
        pipe: &Pipe,
        cx: &Ctx<S>,
        tell: &(dyn Fn(Event) + Sync),
        out: &mut Out,
    ) -> io::Result<()> {
        while self.next < cx.batches.len() {
            if cx.stopping() {
                return Err(self.stopped(cx, out));
            }
            let made = {
                let mut st = pipe.state.lock().unwrap();
                if let Some(e) = st.failed.take() {
                    return Err(e);
                }
                st.made[self.next].take()
            };
            if let Some((lens, made)) = made {
                let r = self.write(self.next, &lens, made, cx, tell, out);
                let mut st = pipe.state.lock().unwrap();
                if let Err(e) = r {
                    // (ended as it is already: passed up, not ended again)
                    if is_ended(&e) {
                        return Err(e);
                    }
                    st.failed.get_or_insert(e);
                    continue;
                }
                st.held = st.held.saturating_sub(cx.weights[self.next]);
                self.next += 1;
                drop(st);
                pipe.changed.notify_all();
                let segment = cx.opt.segment;
                // (the batch of the contents led with ended by a segment: [`Options::lead`])
                let led = self.next == 1 && cx.opt.lead.first().is_some_and(|c| cx.batches[0].contains(c));
                if self.next < cx.batches.len()
                    && (led || segment > 0 && self.w.segment_len() >= segment || self.full(cx))
                {
                    self.close(cx, out)?;
                }
                continue;
            }
            // (read and analyzed as a stop is looked for)
            if self.watched(cx, out, || pipe.claim(cx).map(|c| pipe.analyze(c, cx)).is_some())? {
                continue;
            }
            let st = pipe.state.lock().unwrap();
            if st.made[self.next].is_none() && st.failed.is_none() {
                let _w = aqr_common::trace::wait("batch");
                drop(pipe.changed.wait_timeout(st, LOOK).unwrap());
            }
        }
        Ok(())
    }

    /// Encodes, verifies and writes batch `i` of `made` (its files and analysis): those of its
    /// files not given back made again kept as they are.
    pub(super) fn write<S: Source + ?Sized>(
        &mut self,
        i: usize,
        lens: &Lens,
        made: Option<Ready>,
        cx: &Ctx<S>,
        tell: &(dyn Fn(Event) + Sync),
        out: &mut Out,
    ) -> io::Result<()> {
        let (src, notes, batch) = (cx.src, cx.notes, &cx.batches[i]);
        for (&c, &(len, same_as)) in batch.iter().zip(lens) {
            self.r.read += len;
            (self.r.files[c].len, self.r.files[c].same_as) = (len, same_as);
        }
        self.segment.extend_from_slice(batch);
        let mut new = HashSet::new();
        for &c in batch {
            for &k in self.owners.of(c) {
                take(cx.tree, k, |k| self.taken[k], &mut new);
            }
        }
        for k in new {
            self.taken[k] = true;
            self.taken_list.push(k);
            self.taken_weight += self.costs[k];
        }
        if let Some((files, part)) = made {
            self.put(i, &files, part, cx, out)?;
        }
        // those of the same content as one of a segment closed made again, apart (by its first
        // of them, the others of the same content as it)
        let mut again: Vec<usize> = Vec::new();
        for &c in batch {
            let Some(d) = self.r.files[c].same_as else { continue };
            if self.at[d].is_some_and(|a| a.leaf < self.segment_at) {
                match self.again.entry(d) {
                    std::collections::hash_map::Entry::Occupied(e) => self.r.files[c].same_as = Some(*e.get()),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(c);
                        self.r.files[c].same_as = None;
                        again.push(c);
                    }
                }
            }
        }
        if !again.is_empty() {
            // (each file's facts made as it is read, as `Reader::read` does)
            let read = aqr_common::pool::par_map(again.len(), cx.opt.threads, |k| {
                let c = again[k];
                let d = src.read(c)?;
                let hash = xxhash_rust::xxh3::xxh3_128(&d);
                let mut f = File::of(c, &d, hash, src.kind(c), cx.entries.contains(&c));
                f.rewritten = cx.rewritten(c);
                Ok::<_, io::Error>((d, f))
            });
            let (data, files): (Vec<Bytes>, Vec<File>) =
                read.into_iter().collect::<io::Result<Vec<_>>>()?.into_iter().unzip();
            let part = self.watched(cx, out, || {
                let earlier = EarlierOf(cx.src);
                analyze(
                    i,
                    &files,
                    data,
                    &HashSet::new(),
                    cx.opt,
                    notes,
                    cx.siblings.clone(),
                    cx.src.len() == 1,
                    &earlier,
                )
            })?;
            self.put(i, &files, part, cx, out)?;
        }
        batch.iter().try_for_each(|&c| src.intact(c))?;
        {
            let mut lossy = cx.lossy.lock().unwrap();
            for &c in batch {
                self.r.files[c].lossy = lossy.remove(&c);
                src.done(c);
            }
            // (those of the same content as another: what became of it, its length, as one made
            // again as it was is no longer what they were read as)
            for &c in batch {
                if let Some(t) = self.r.files[c].same_as {
                    let (len, w) = (self.r.files[t].len, self.r.files[t].lossy.clone());
                    (self.r.files[c].len, self.r.files[c].lossy) = (len, w);
                }
            }
        }
        notes.send(Note::Written(i));
        tell(Event::Written { contents: batch, report: &self.r });
        Ok(())
    }

    /// Encodes, verifies and writes `files` (of batch `i`) of analysis `part`: those not given
    /// back made again kept as they are.
    pub(super) fn put<S: Source + ?Sized>(
        &mut self,
        i: usize,
        files: &[File],
        mut part: Analyzed,
        cx: &Ctx<S>,
        out: &mut Out,
    ) -> io::Result<()> {
        let (src, opt, notes, batch) = (cx.src, cx.opt, cx.notes, &cx.batches[i]);
        // (those not given back; those recompressed that archived in as many bytes as they are,
        // or more: both made again kept as they are)
        let (mut raw, mut kept) = (HashSet::new(), HashSet::new());
        let mut files = std::borrow::Cow::Borrowed(files);
        // (below level 2, of a batch not verified nor held back nor made again, the blocks written
        // to the archive as they are made, nothing of them held: [`Writer::put_direct`])
        let direct = !opt.recompresses() && !opt.verify && !self.hold && !files.iter().any(|f| f.rewritten);
        let mut made = if direct {
            if cx.stopping() {
                return Err(self.stopped(cx, out));
            }
            self.put_direct(i, &files, part, cx, out)?
        } else {
            loop {
                let w = &self.w;
                let fs = &files[..];
                let later = cx.later;
                let made = self.watched(cx, out, move || finish(i, w, fs, part, src, opt, notes, later))?;
                // (the files `--lossy` rewrote that archive in as many bytes as they were, or more:
                // made again as they were, which kept as they are cost no more, docs/lossy-design.md §1)
                let larger: Vec<usize> = (0..files.len())
                    .filter(|&k| files[k].rewritten && !raw.contains(&k))
                    .filter(|&k| match cx.lossy.lock().unwrap().get(&files[k].c) {
                        Some(crate::lossy::Rewrite::Made { mark, .. }) => made.files[k].archived >= mark.size as f64,
                        _ => false,
                    })
                    .collect();
                // (and any recompressed that archives in as many bytes as it is, or more, though each
                // formula of it was compared with its data as it was made: the contents of a
                // formula compared kept as they are, each made after into one compared alone, which
                // together archive larger than the contents did, as a tar's members of an .xz file)
                // (of a file alone in its batch: a file's share does not tell what the others take of
                // its streams, stored once for several, or held by others, which are lost kept as it
                // is: on 10gb at -5, of 10 files taken so (7 batches made again) the archive was
                // 2,464,160,095 bytes rather than 2,437,777,215; nor below level 3, where files are
                // made of the DEFLATE streams kept, `inflated`; nor files coded against each other)
                let in_sets: HashSet<usize> = made.sets.iter().flatten().copied().collect();
                let costly: Vec<usize> = (0..files.len())
                    .filter(|_| opt.smaller && !crate::inflated::on(opt) && KEPT_LARGER.get() && files.len() == 1)
                    .filter(|&k| {
                        !files[k].rewritten && !raw.contains(&k) && !kept.contains(&k) && !in_sets.contains(&k)
                    })
                    .filter(|&k| !made.files[k].modules.is_empty() && made.files[k].archived >= files[k].len as f64)
                    .collect();
                let bad: Vec<usize> = made.bad.iter().copied().filter(|k| !raw.contains(k)).collect();
                if bad.is_empty() && larger.is_empty() && costly.is_empty() {
                    break made;
                }
                if bad.is_empty() {
                    let owned = files.to_mut();
                    for &k in &larger {
                        let c = owned[k].c;
                        let w = (cx.revoke)(c);
                        let d = src.read(c)?;
                        let hash = xxhash_rust::xxh3::xxh3_128(&d);
                        owned[k] = File::of(c, &d, hash, owned[k].kind, owned[k].entry);
                        cx.lossy.lock().unwrap().extend(w.map(|w| (c, w)));
                    }
                    kept.extend(costly);
                } else {
                    // (not given back as it was not read as it is: told so, not made again)
                    files.iter().try_for_each(|f| src.intact(f.c))?;
                    raw.extend(bad);
                }
                let bytes = batch.iter().map(|&c| src.size(c)).sum();
                notes.send(Note::Batch { batch: i, bytes, verify: opt.verify, contents: batch.clone() });
                let data = reread(src, &files, opt.threads)?;
                let fs = &files[..];
                let as_they_are: HashSet<usize> = raw.union(&kept).copied().collect();
                part = self.watched(cx, out, || {
                    let earlier = EarlierOf(cx.src);
                    analyze(i, fs, data, &as_they_are, opt, notes, cx.siblings.clone(), cx.src.len() == 1, &earlier)
                })?;
            }
        };
        files.iter().try_for_each(|f| src.intact(f.c))?;
        self.w.commit(&made.batch);
        if !direct {
            let _s = aqr_common::trace::span("write");
            match self.hold {
                false => {
                    out.write_all(self.w.pad())?;
                    out.write_all(made.batch.blocks())?;
                    out.write_all(made.batch.tail())?
                }
                true => {
                    let (mut d, mut r) = made.batch.take_blocks();
                    // (its data pointer blocks after the others, where it has)
                    if !made.batch.tail().is_empty() {
                        d = [&d[r], made.batch.tail()].concat().into();
                        r = 0..d.len();
                    }
                    self.held_len += r.len();
                    self.held.push_back(HeldBack(d, r));
                    while let Some(b) = self.held.front()
                        && (self.held_len - b.len()) as u64 >= aqr_archive::mirror::FAR
                    {
                        out.write_all(b)?;
                        self.held_len -= b.len();
                        self.held.pop_front();
                    }
                }
            }
        }
        let r = &mut self.r;
        for (k, file) in files.iter().enumerate() {
            let (l, o) = made.at[k];
            self.at[file.c] = Some(ContentAt { leaf: made.batch.leaf_at[l], output: o, size: file.len as u64 });
            let f = &made.files[k];
            let c = file.c;
            (r.files[c].format, r.files[c].modules, r.files[c].archived) = (f.format, f.modules.clone(), f.archived);
            // (of the file as it is archived: X's where it was made again as it was)
            r.files[c].len = file.len as u64;
            r.files[c].classes = f.classes.clone();
        }
        let global = |ks: &[usize]| ks.iter().map(|&k| files[k].c).collect::<Vec<_>>();
        for s in made.solid {
            r.solid.push(Solid { contents: global(&s.contents), ..s });
        }
        r.sets.extend(made.sets.iter().map(|s| global(s)));
        r.unverified.extend(raw.iter().map(|&k| files[k].c));
        let (a, b) = (r.alternatives, made.alternatives);
        r.alternatives = (a.0 + b.0, a.1 + b.1, a.2 + b.2);
        r.delta.add(made.delta);
        Ok(())
    }

    /// Batch `i` of `files` of analysis `part` (below level 2: [`analyze_plain`]) written to `out`
    /// as its blocks are made ([`SegmentWriter::batch_to`]), after the padding due, its streams
    /// compressed beforehand. (A stop waits for the batch: what is written of one is not undone.)
    pub(super) fn put_direct<S: Source + ?Sized>(
        &mut self,
        i: usize,
        files: &[File],
        part: Analyzed,
        cx: &Ctx<S>,
        out: &mut Out,
    ) -> io::Result<Made> {
        let Analyzed { f, leaves, at, mut enc, memo: _, alternatives, delta } = part;
        enc.on_precompress(Some(cx.notes.encoding(i)));
        let _s = aqr_common::trace::span("encode");
        out.write_all(self.w.pad())?;
        let batch = self.w.batch_to(&enc, &f, &leaves, out)?.expect("slices within their streams");
        let (reports, solid, sets) = report(&f, &leaves, &batch.layout, files, &at);
        cx.later.drop((enc, f));
        Ok(Made { batch, at, files: reports, solid, sets, bad: Vec::new(), alternatives, delta })
    }

    /// Closes the segment: the batches held back written, then the mirror blocks of the
    /// segments closed before (as far from their blocks as this segment is long), then its
    /// metadata block, of its entries ([`Writer::segment_tree`]).
    pub(super) fn close<S: Source + ?Sized>(&mut self, cx: &Ctx<S>, out: &mut Out) -> io::Result<()> {
        let _s = aqr_common::trace::span("write");
        for b in std::mem::take(&mut self.held) {
            out.write_all(&b)?;
        }
        self.held_len = 0;
        // (of the first, the recovery blocks alone where there are)
        if let Out::Mirrored(m) = &mut *out {
            let n = m.mirror_before(self.metadata_end.unwrap_or(0))? as usize;
            self.w.skip(n);
            self.inserted += n;
        }
        let (t, contents, loose_at) = self.segment_tree(cx.tree);
        let enc = aqr_archive::Encoder::with_threads(cx.opt.level, cx.opt.threads).with_modules(cx.opt.modules);
        let commits = self.commit.is_some() && !self.once;
        let status = if commits { self.left(cx) } else { aqr_archive::Status::None };
        let meta = self.w.close_as(&enc, &t, &contents, status).map_err(bad_tree)?;
        if commits {
            self.commit(out, &meta)?;
        } else {
            out.write_all(self.w.pad())?;
            out.write_all(&meta)?;
        }
        self.metadata_end = Some(self.w.len() as u64);
        (self.segment_at, self.segments) = (self.w.len(), self.segments + 1);
        self.segment.clear();
        self.again.clear();
        self.loose_at = loose_at;
        self.taken_list.drain(..).for_each(|k| self.taken[k] = false);
        self.taken_weight = 0;
        Ok(())
    }

    /// Whether the entries of the segment being written would weigh more than
    /// [`METADATA_BUDGET`] with the next batch ([`costs`]).
    pub(super) fn full<S: Source + ?Sized>(&self, cx: &Ctx<S>) -> bool {
        let mut new = HashSet::new();
        for &c in &cx.batches[self.next] {
            for &k in self.owners.of(c) {
                take(cx.tree, k, |k| self.taken[k], &mut new);
            }
        }
        self.taken_weight + new.iter().map(|&k| self.costs[k]).sum::<u64>() > METADATA_BUDGET
    }

    /// What is left to write, as a commit tells it (`segment-status`): the files and bytes of the
    /// contents not written.
    pub(super) fn left<S: Source + ?Sized>(&self, cx: &Ctx<S>) -> aqr_archive::Status {
        let at = |c: usize| self.at[c].or_else(|| self.at[self.r.files[c].same_as?]);
        let (mut files, mut bytes) = (0, 0);
        for c in (0..self.at.len()).filter(|&c| at(c).is_none()) {
            files += self.files_of[c];
            bytes += cx.src.size(c);
        }
        aqr_archive::Status::Incomplete { files: Some(files), bytes: Some(bytes) }
    }

    /// `work` done on a thread of its own while this one looks for a stop ([`Ctx::stop`]): where
    /// one is requested, the archive is ended as it is ([`Writer::stopped`]) without waiting for
    /// `work` (but where [`Stop::ended`] returns).
    pub(super) fn watched<S: Source + ?Sized, T: Send>(
        &self,
        cx: &Ctx<S>,
        out: &mut Out,
        work: impl FnOnce() -> T + Send,
    ) -> io::Result<T> {
        if cx.stop.is_none() {
            return Ok(work());
        }
        std::thread::scope(|s| {
            // (this one woken as it is done, not left to look again)
            let me = std::thread::current();
            let h = s.spawn(move || {
                let t = work();
                me.unpark();
                t
            });
            while !h.is_finished() {
                if cx.stopping() {
                    return Err(self.stopped(cx, out));
                }
                std::thread::park_timeout(LOOK);
            }
            Ok(h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
        })
    }

    /// Ends the archive as it is, of the batches written, as a stop requests ([`Stop`]), and
    /// tells [`Stop::ended`] of it: the error to pass up ([`Ended`]), or that of the ending.
    pub(super) fn stopped<S: Source + ?Sized>(&self, cx: &Ctx<S>, out: &mut Out) -> io::Error {
        let _s = aqr_common::trace::span("write");
        match self.end_stopped(cx, out) {
            Ok(r) => {
                (cx.stop.expect("a stop").ended)(&r);
                io::Error::new(io::ErrorKind::Interrupted, Ended(r))
            }
            Err(e) => e,
        }
    }

    pub(super) fn end_stopped<S: Source + ?Sized>(&self, cx: &Ctx<S>, out: &mut Out) -> io::Result<Report> {
        let (t, contents, _) = self.segment_tree(cx.tree);
        let status = self.left(cx);
        let aqr_archive::Status::Incomplete { files: Some(files), bytes: Some(bytes) } = status else { unreachable!() };
        let mut r = Report { stopped: Some(Stopped { files, bytes, kept: false }), ..self.r.clone() };
        // (no file of the segment: the commit before stands, where there is one; where there is
        // none, nothing to keep, the directories alone not; nor where segments closed are not
        // committed, their footer made by Mirroring or a size hint block to be filled in)
        if contents.is_empty() {
            if self.commit.is_some() && self.segments > 0 {
                r.stopped.as_mut().unwrap().kept = true;
                r.len = self.w.len() - self.w.pad_due() as usize;
            }
            return Ok(r);
        }
        // (on a thread of no worker: the workers busy with the batch let go)
        let enc = aqr_archive::Encoder::with_threads(cx.opt.level, 1).with_modules(cx.opt.modules);
        if let Some(base) = self.commit {
            let (end, before) = self.w.end(&enc, &t, &contents, status, base).map_err(bad_tree)?;
            if self.w.pad_due() {
                out.write_all(&[0])?;
            }
            out.write_all(&end)?;
            let o = out.output();
            o.sync()?;
            if let Some(f) = before {
                kill_footer(o, f)?;
            }
            o.end()?;
            r.len = self.w.len() + end.len();
        } else {
            (r.recovery, r.mirrors, r.len) = self.end_whole(&enc, &t, &contents, status, cx.opt, out)?;
        }
        r.stopped.as_mut().unwrap().kept = true;
        r.overhead = r.len.saturating_sub(r.files.iter().map(|f| f.archived).sum::<f64>().round() as usize);
        r.unverified.sort_unstable();
        Ok(r)
    }

    /// Ends the archive of segments written whole, as it is (no commit of each): the metadata
    /// block with the footer, and with mirror blocks ([`Options::mirrors`]) the metadata block's
    /// before the batches held back, where it can be far enough from it; else after it, as the
    /// others are ([`aqr_archive::Mirroring`]). Written to `out`, with the batches held back.
    /// Returns the bytes of the recovery blocks, those of the mirror and recovery blocks that
    /// are of the end, and the length of the archive (that of the mirror and recovery blocks of
    /// segments closed, written between batches, counted by the writer).
    pub(super) fn end_whole(
        &self,
        enc: &aqr_archive::Encoder,
        t: &Tree,
        contents: &[ContentAt],
        status: aqr_archive::Status,
        opt: &Options,
        out: &mut Out,
    ) -> io::Result<(usize, usize, usize)> {
        let front = self.w.len() - self.held_len;
        let mirrored = match opt.mirrors {
            true => self.w.finish_mirrored(enc, t, contents, front, opt.size_hint, status).map_err(bad_tree)?,
            false => None,
        };
        let (mirror, end) = match mirrored {
            Some(m) => m,
            None => (Vec::new(), self.w.finish_as(enc, t, contents, status).map_err(bad_tree)?.0),
        };
        out.write_all(&mirror)?;
        for b in &self.held {
            out.write_all(b)?;
        }
        out.write_all(&end)?;
        out.output().end()?;
        let recovery = out.recovery() as usize;
        let mirrors = mirror.len() + out.added() as usize - recovery;
        Ok((recovery, mirrors, self.w.len() + end.len() + mirrors + recovery - self.inserted))
    }

    /// Commits the segment closed with metadata block `meta` (spec, "Appending to an archive"):
    /// writes it and a footer after it, and once they are durable, makes the footer of the commit
    /// before a spacer block.
    pub(super) fn commit(&mut self, out: &mut Out, meta: &[u8]) -> io::Result<()> {
        let base = self.commit.expect("an archive committed");
        out.write_all(self.w.pad())?;
        out.write_all(meta)?;
        let (footer, before) = self.w.footer(base);
        out.write_all(&footer)?;
        let o = out.output();
        o.sync()?;
        if let Some(f) = before {
            kill_footer(o, f)?;
        }
        Ok(())
    }

    /// The entries of the segment being written, of `tree`, and its contents (by
    /// [`EntryNode::File`]): those whose contents (file and forks) are of it, those of none
    /// (from [`Writer::loose_at`] on) as far as the entries of the segment then weigh at most
    /// [`METADATA_BUDGET`] (one at least, [`costs`]); and the directories they are in, again (their extra where they are of
    /// the segment, else none, which keeps theirs before). The root's extra is of the first
    /// segment where it has no fork. Link groups are taken as archive-wide (negative), as the
    /// archive is of several segments. With them, the first of those of no content left.
    pub(super) fn segment_tree(&self, tree: &Tree) -> (Tree, Vec<ContentAt>, usize) {
        let at = |c: usize| self.at[c].or_else(|| self.at[self.r.files[c].same_as?]);
        // (those written: of a batch being made, none where the archive is stopped)
        let mine: HashSet<usize> = self.segment.iter().copied().filter(|&c| at(c).is_some()).collect();
        let first = self.segments == 0;
        // whether an entry (or the root, of an extra alone) is of the segment
        let of = |node: Option<&EntryNode>, x: &Extra| {
            let file = match node {
                Some(&EntryNode::File(c)) => Some(c),
                _ => None,
            };
            let mut cs = file.into_iter().chain(x.forks.iter().map(|f| f.1)).peekable();
            match cs.peek() {
                None => first,
                Some(_) => cs.all(|c| mine.contains(&c)),
            }
        };
        let n = tree.entries.len();
        let mut loose = self.loose[self.loose_at..].iter().peekable();
        let mut own: Vec<bool> = (0..n)
            .map(|k| {
                let e = &tree.entries[k];
                loose.next_if_eq(&&k).is_none() && of(Some(&e.node), &e.extra)
            })
            .collect();
        drop(loose);
        let mut taken = own.clone();
        for k in (0..n).rev() {
            if taken[k]
                && let Some(p) = tree.entries[k].parent
            {
                taken[p] = true;
            }
        }
        let mut weight: u64 = (0..n).filter(|&k| taken[k]).map(|k| self.costs[k]).sum();
        let mut loose_at = self.loose_at;
        for &k in &self.loose[self.loose_at..] {
            let mut new = HashSet::new();
            take(tree, k, |k| taken[k], &mut new);
            let add: u64 = new.iter().map(|&k| self.costs[k]).sum();
            if weight > 0 && weight + add > METADATA_BUDGET {
                break;
            }
            new.into_iter().for_each(|k| taken[k] = true);
            (own[k], weight, loose_at) = (true, weight + add, loose_at + 1);
        }
        let mut contents: Vec<ContentAt> = Vec::new();
        let mut index: HashMap<usize, usize> = HashMap::new();
        let mut content = |c: usize| {
            *index.entry(c).or_insert_with(|| {
                contents.push(at(c).expect("a content of the segment made"));
                contents.len() - 1
            })
        };
        let below = self.link_groups;
        let extra = |x: &Extra, own: bool, content: &mut dyn FnMut(usize) -> usize| -> Extra {
            if !own {
                return Extra::default();
            }
            let mut x = x.clone();
            x.forks.iter_mut().for_each(|f| f.1 = content(f.1));
            x.link_group = x.link_group.map(|g| if g >= 0 { below - (g + 1) } else { g });
            x
        };
        let root = extra(&tree.root, of(None, &tree.root), &mut content);
        let mut new = vec![None; n];
        let mut entries = Vec::new();
        for (k, e) in tree.entries.iter().enumerate().filter(|&(k, _)| taken[k]) {
            let node = match e.node {
                EntryNode::File(c) => EntryNode::File(content(c)),
                ref node => node.clone(),
            };
            new[k] = Some(entries.len());
            let parent = e.parent.map(|p| new[p].expect("a directory taken"));
            let mut x = extra(&e.extra, own[k], &mut content);
            if own[k] {
                self.mark(&e.node, &mut x);
            }
            entries.push(Entry { parent, name: e.name.clone(), node, extra: x });
        }
        (Tree { root, entries }, contents, loose_at)
    }

    /// The mark of a file of `node` archived as another file than it was ([`crate::lossy::Mark`]),
    /// put in its extra `x`.
    pub(super) fn mark(&self, node: &EntryNode, x: &mut Extra) {
        if let &EntryNode::File(c) = node
            && let Some(crate::lossy::Rewrite::Made { mark, .. }) = &self.r.files[c].lossy
        {
            let (k, v) = mark.extension();
            x.extensions.retain(|e| e.0 != k);
            x.extensions.push((k, v));
        }
    }
}
