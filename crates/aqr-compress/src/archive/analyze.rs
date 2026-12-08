//! A batch made ([`analyze`]): its files' formula, laid out as leaves and blocks ([`laid`]), checked
//! ([`check`]) and reported ([`report`]).

use super::*;

/// A file of a batch: its content, the kind its name tells, and what is known of its data,
/// which is held only by the formula of the batch ([`make`]).
#[derive(Clone)]
pub(super) struct File {
    pub(super) c: usize,
    pub(super) kind: Kind,
    /// Whether it is found as an entry or member of another ([`together`]).
    pub(super) entry: bool,
    pub(super) len: usize,
    /// Its XXH3-128 ([`check`]), its content hash and its checksum ([`aqr_archive::checksum`]).
    pub(super) hash: u128,
    pub(super) ch: aqr_archive::chash::Ch,
    pub(super) sum: u64,
    /// The format it starts like ([`detect`]).
    pub(super) format: Option<&'static str>,
    /// Whether it is a file that `--lossy` rewrote ([`crate::lossy::Rewritten`]).
    pub(super) rewritten: bool,
}

impl File {
    pub(super) fn of(c: usize, d: &[u8], hash: u128, kind: Kind, entry: bool) -> File {
        let ch = aqr_archive::chash::Ch::of(d);
        File {
            c,
            kind,
            entry,
            len: d.len(),
            hash,
            ch,
            sum: aqr_archive::checksum(d),
            format: detect(d).map(|f| f.name()),
            rewritten: false,
        }
    }

    /// Whether `d` is the file's data.
    pub(super) fn is(&self, d: &[u8]) -> bool {
        d.len() == self.len && xxhash_rust::xxh3::xxh3_128(d) == self.hash
    }
}

/// The data of `files` read again from `src`, failing where it is no longer what it was.
pub(super) fn reread<S: Source + ?Sized>(src: &S, files: &[File], threads: usize) -> io::Result<Vec<Bytes>> {
    aqr_common::pool::par_map(files.len(), threads, |k| {
        let d = src.read(files[k].c)?;
        match files[k].is(&d) {
            true => Ok(d),
            false => Err(io::Error::other(format!("content {} changed while archived", files[k].c))),
        }
    })
    .into_iter()
    .collect()
}

/// A batch made: its blocks, each file's leaf and output (by its index in the batch), what
/// became of the files (by the same), and those not given back.
pub(super) struct Made {
    pub(super) batch: Batch,
    pub(super) at: Vec<(usize, usize)>,
    pub(super) files: Vec<FileReport>,
    pub(super) solid: Vec<Solid>,
    pub(super) sets: Vec<Vec<usize>>,
    pub(super) bad: Vec<usize>,
    pub(super) alternatives: (usize, usize, usize),
    pub(super) delta: crate::delta::Patched,
}

aqr_common::zopt! {
    /// Text of the files of a batch shorter than this in all is coded with dictionaries of each
    /// text's own: one of them all would cost more than it saves.
    static WORDS_MIN: Opt<usize> = Opt::size("words:min", 256 << 10, "text shorter in all than this is coded with dictionaries of each text");
}

/// The dictionary of the text of a batch ([`Cx::words`]): of the files that are text (at least
/// [`aqr_wrt::formula::MIN_LEN`] bytes, but those kept raw and OBJ files, which aqr-obj takes),
/// where they are [`WORDS_MIN`] bytes in all and are recompressed at all ([`Options::level`]).
pub(super) fn words(
    regions: &[&[u8]],
    files: &[File],
    raw: &HashSet<usize>,
    opt: &Options,
) -> Option<aqr_wrt::formula::Shared> {
    if !opt.recompresses() {
        return None;
    }
    let texts: Vec<&[u8]> = (0..files.len())
        .filter(|k| !raw.contains(k) && aqr_wrt::formula::starts(regions[*k]) && !aqr_obj::formula::starts(regions[*k]))
        .map(|k| regions[k])
        .collect();
    if texts.iter().map(|t| t.len()).sum::<usize>() < WORDS_MIN.get() {
        return None;
    }
    aqr_wrt::formula::Shared::of(&texts, opt.threads)
}

/// A batch analyzed, to be encoded ([`finish`]): its formula, a leaf for each file or set of
/// them, each file's leaf and output, its encoder, and the outputs of applications evaluated
/// beforehand.
pub(super) struct Analyzed {
    pub(super) f: Formula,
    pub(super) leaves: Vec<Leaf>,
    pub(super) at: Vec<(usize, usize)>,
    pub(super) enc: aqr_archive::Encoder,
    pub(super) memo: verify::Memo,
    /// [`Report::alternatives`] of the batch.
    pub(super) alternatives: (usize, usize, usize),
    /// What of its files was patched against their earlier versions ([`Report::delta`]).
    pub(super) delta: crate::delta::Patched,
}

/// The formula of batch `i` of `files` (by index, the data of each in `data`), recompressed but
/// those (by index) in `raw`. The data is the formula's: where it is needed again, to verify
/// the batch, it is read from the source ([`finish`]). Below level 2, [`analyze_plain`].
#[allow(clippy::too_many_arguments)]
pub(super) fn analyze(
    i: usize,
    files: &[File],
    data: Vec<Bytes>,
    raw: &HashSet<usize>,
    opt: &Options,
    notes: &Notes,
    siblings: Option<std::sync::Arc<crate::siblings::Plan>>,
    alone: bool,
    earlier: &dyn crate::delta::Earlier,
) -> Analyzed {
    if !opt.recompresses() {
        return analyze_plain(i, files, data, opt, notes);
    }
    let _s = aqr_common::trace::span("analyze");
    // a formula of the files as the contents of its streams, each a file of its own
    let mut f = Formula::default();
    let mut slices = Vec::with_capacity(files.len());
    for (k, (file, d)) in files.iter().zip(data).enumerate() {
        slices.push(if raw.contains(&k) {
            f.push_as("raw", file.kind, d)
        } else {
            f.push_content("raw", file.kind, d)
        });
    }
    f.root = Node::Concat(slices);
    // (the files that the frames of a Zstandard file hold, taken from them)
    // (a bug of it keeps the files as they are)
    let (hashes, bound) = (files.iter().map(|f| (f.len, f.hash)).collect::<Vec<_>>(), crate::zst::bound(opt));
    crate::caught("zstd-share", files.iter().map(|f| f.len).sum(), || crate::zst::share(&mut f, &hashes, bound));

    // nested a format deeper, so that the files are as deep as a file alone is
    let nopt = Options { depth: opt.depth.saturating_add(1), ..opt.clone() };
    let total = files.iter().map(|f| f.len).sum();
    let mut cx = Cx::of_len(total, &nopt);
    // (the archive has a module block of each module once: the files of a batch share them; of an
    // archive of one file, the batch is the file alone, sized as an archive of it is, its module
    // blocks counted, the formulas losing only by them chosen together, `choose::by_blocks`: as a
    // tree of one file, Info-ZIP's -9 of this repository's crates/ at -8 archived in 4,899,406
    // bytes, against 4,742,609 alone, the formulas of its small members taken for free)
    if !alone {
        cx.enc.share_modules();
    }
    cx.top_sets = Some(opt.set_bytes);
    // (the files known by where their copies are, and taken from the input; and what they
    // hold, a content told by where it is)
    if crate::inflated::on(opt) {
        f.streams.iter_mut().for_each(|s| s.data.share());
        let files: Vec<Bytes> = f.streams.iter().map(|s| s.data.clone()).collect();
        // (a bug of it finds none: the files are made as they would be from level 3 on)
        let found = crate::caught("inflated", files.iter().map(|f| f.len()).sum(), || {
            crate::inflated::Bodies::of(&files, raw, opt.threads)
        });
        cx.shared.bodies = Some(std::sync::Arc::new(found.unwrap_or_default()));
    }
    let regions: Vec<&[u8]> = f.streams.iter().map(|s| &s.data[..]).collect();
    // (the files rewritten by --lossy, by where their data is: their streams coded as zlib's)
    let rewritten = (files.iter().zip(&regions).enumerate())
        .filter(|(k, (file, _))| file.rewritten && !raw.contains(k))
        .map(|(_, (_, d))| d.as_ptr_range());
    cx.shared.rewritten = crate::lossy::Rewritten::of(rewritten).map(std::sync::Arc::new);
    cx.shared.held = Some(std::sync::Arc::new(Held::of(&regions, opt.threads)));
    cx.share_words(words(&regions, files, raw, opt).map(std::sync::Arc::new));
    // (the text of a file found in another coded once, for both)
    cx.shared.once = std::sync::Arc::new(Once::of(
        files.iter().enumerate().filter(|(k, f)| f.entry && !raw.contains(k)).map(|(_, f)| (f.len, f.hash)),
    ));
    cx.pre = opt.verify.then(|| std::sync::Arc::new(verify::Prevalidator::spawn(opt.threads, &regions)));
    let bases: Vec<usize> = f.streams.iter().map(|s| s.data.as_ptr() as usize).collect();
    let contents = files.iter().zip(&f.streams).map(|(file, s)| (file.c, &s.data[..]));
    cx.files = Some(std::sync::Arc::new(Files::of(notes, contents)));
    cx.shared.siblings = siblings
        .map(|p| p.placed(files.iter().zip(&f.streams).map(|(file, s)| (file.c, &s.data[..]))))
        .filter(|p| !p.is_empty())
        .map(std::sync::Arc::new);
    let mut taken = HashSet::new();
    if let Some((mut children, plan)) = nested(&mut f, &[], &nopt, 0, &cx) {
        let sets = sets::sets(&f, &mut children, &plan, &nopt, 0, &cx);
        taken = crate::made::taken_by(&sets, &children, &bases);
        place_all(&mut f, children.into_iter().map(|c| c.1).collect(), sets);
    }
    // (the formulas that lost by little, kept beside their data: chosen now, with the batch,
    // before anything evaluates the formula)
    let (mut f, chosen) = crate::choose::choose(f, &cx.enc);
    let alternatives = (chosen.alternatives, chosen.made, chosen.bytes);
    // (what the files hold of each other, by what they are taken for: a file and the same in
    // an archive, both kept as they are; files none of which is recompressed too)
    f.share_slices(SLICE_MIN.get());
    // (the files of an earlier version, patched against it: but those made again as they are)
    let delta = if crate::delta::ON.get() {
        let of: Vec<Option<usize>> =
            files.iter().enumerate().map(|(k, file)| (!raw.contains(&k)).then_some(file.c)).collect();
        crate::delta::patch(&mut f, &of, earlier, opt.threads)
    } else {
        Default::default()
    };
    // (a text formula kept that none took)
    cx.shared.once = Default::default();
    crate::made::release_deferred(&cx, 0, &taken);
    let memo = cx.pre.take().map(verify::Prevalidator::finish_shared).unwrap_or_default();
    cx.files = None;
    crate::memory::declare(&mut f, &Native { threads: opt.threads }, &memo.1);
    crate::memory::note_kept(&f, opt.application_bound, u64::MAX);
    notes.send(Note::Analyzed(i));
    let Cx { mut enc, .. } = cx;
    // (the batch's modules written once whatever: shared from now on)
    enc.share_modules();
    let mut a = laid(f.into_inner(), files, enc, memo, opt);
    (a.alternatives, a.delta) = (alternatives, delta);
    // (its streams compressed now, on the workers free, rather than by the writer as it comes
    // to the batch: the writer verified a batch and only then compressed the next, which the
    // workers waited for; The Crew's 766 MB in two batches, 6 of 12.6 s)
    let _s = aqr_common::trace::span("encode");
    a.enc.on_precompress(Some(notes.encoding(i)));
    aqr_archive::precompress_leaves(&a.enc, &a.f, &a.leaves).expect("zstd");
    a
}

/// Batch `i` of `files` (by index, the data of each in `data`) below level 2, where nothing is
/// recompressed ([`Options::recompresses`]) nor verified: the files as they are, what they hold
/// of each other stored once ([`Formula::share_slices`]), as [`analyze`] makes them there; and
/// its streams compressed already, on the workers free as a file alone has them, rather than
/// by the writer, a batch at a time ([`finish`]).
pub(super) fn analyze_plain(i: usize, files: &[File], data: Vec<Bytes>, opt: &Options, notes: &Notes) -> Analyzed {
    let analyzing = aqr_common::trace::span("analyze");
    let mut f = Formula::default();
    let slices = files.iter().zip(data).map(|(file, d)| f.push_as("raw", file.kind, d)).collect();
    f.root = Node::Concat(slices);
    f.share_slices(SLICE_MIN.get());
    notes.send(Note::Analyzed(i));
    let mut enc = crate::encoder(opt);
    enc.share_modules();
    let mut a = laid(f, files, enc, verify::Memo::default(), opt);
    drop(analyzing);
    let _s = aqr_common::trace::span("encode");
    a.enc.on_precompress(Some(notes.encoding(i)));
    a.enc.precompress_wide(&a.f.streams.iter().collect::<Vec<_>>()).expect("zstd");
    a
}

/// Formula `f` of `files` (each a part of its root), laid out in leaves: one for each file, or for
/// each set of them; its streams of a class together.
pub(super) fn laid(
    mut f: Formula,
    files: &[File],
    enc: aqr_archive::Encoder,
    memo: verify::Memo,
    opt: &Options,
) -> Analyzed {
    // a leaf for each file, or for each set of them
    let Node::Concat(nodes) = std::mem::replace(&mut f.root, Node::Concat(Vec::new())) else { unreachable!() };
    let mut leaves: Vec<Leaf> = Vec::new();
    let mut at = vec![(0, 0); files.len()];
    let mut set_leaf: HashMap<usize, usize> = HashMap::new();
    // (the files taking pieces of a patch's output, [`crate::zst`]: those taking pieces of the
    // same ones a leaf, as each output is taken in the leaf it is made in; its outputs in the
    // order of the pieces, so that they are made one after another)
    let pieces = |n: &Node| {
        let mut out = Vec::new();
        n.visit(&mut |n| match *n {
            Node::Output { shared, index, .. } if f.shared[shared].apply().is_none() => out.push((shared, index)),
            _ => {}
        });
        out
    };
    let mut group: Vec<usize> = (0..f.shared.len()).collect();
    let taken: Vec<Vec<(usize, usize)>> = nodes.iter().map(pieces).collect();
    for t in &taken {
        for w in t.windows(2) {
            let (a, b) = (root_of(&mut group, w[0].0), root_of(&mut group, w[1].0));
            group[a.max(b)] = a.min(b);
        }
    }
    // (of each group: the files, each with the first piece it takes)
    type Takers = Vec<((usize, usize), usize, Node)>;
    let mut patched: HashMap<usize, Takers> = HashMap::new();
    for (k, node) in nodes.into_iter().enumerate() {
        let sum = Some(files[k].sum);
        if let Some(&first) = taken[k].iter().min() {
            patched.entry(root_of(&mut group, first.0)).or_default().push((first, k, node));
            continue;
        }
        match node {
            Node::Output { shared, index, .. } => {
                let n = f.shared[shared].sizes.len();
                let l = *set_leaf.entry(shared).or_insert_with(|| {
                    leaves.push(Leaf { outputs: vec![Node::Concat(Vec::new()); n], sums: vec![None; n] });
                    leaves.len() - 1
                });
                (leaves[l].outputs[index], leaves[l].sums[index]) = (node, sum);
                at[k] = (l, index);
            }
            node => {
                leaves.push(Leaf { outputs: vec![node], sums: vec![sum] });
                at[k] = (leaves.len() - 1, 0);
            }
        }
    }
    let mut patched: Vec<_> = patched.into_values().collect();
    patched.iter_mut().for_each(|g| g.sort_unstable_by_key(|&(first, ..)| first));
    patched.sort_unstable_by_key(|g| g[0].0);
    for g in patched {
        let l = leaves.len();
        let mut leaf = Leaf { outputs: Vec::new(), sums: Vec::new() };
        for (index, (_, k, node)) in g.into_iter().enumerate() {
            leaf.outputs.push(node);
            leaf.sums.push(Some(files[k].sum));
            at[k] = (l, index);
        }
        leaves.push(leaf);
    }

    // the streams of a class together, within a block each; but those that do not compress,
    // which would gain nothing and only make a file read alone read more, unless they compress
    // after others of their class and kind ([`kin`])
    crate::hints::settle(&mut f);
    let merge_probe = MERGE_PROBE.get();
    let probed: Vec<usize> = (0..f.streams.len())
        .filter(|&s| {
            !matches!(f.streams[s].kind, Kind::Compressed | Kind::Patch) && f.streams[s].data.len() >= merge_probe
        })
        .collect();
    let ds: Vec<&[u8]> = probed.iter().map(|&s| &f.streams[s].data[..]).collect();
    let compresses = {
        let _s = aqr_common::trace::span("compressible");
        let alone = enc.compresses_each(&ds).expect("zstd");
        let of = |i: usize| (&*f.streams[probed[i]].class, f.streams[probed[i]].kind);
        kin(&enc, &ds, alone, of)
    };
    for (s, compresses) in probed.into_iter().zip(compresses) {
        if !compresses {
            f.streams[s].kind = Kind::Compressed;
        }
    }
    f.streams.iter_mut().for_each(|s| s.content = false);
    let counts: Vec<usize> = leaves.iter().map(|l| l.outputs.len()).collect();
    f.root = Node::Concat(leaves.iter_mut().flat_map(|l| std::mem::take(&mut l.outputs)).collect());
    // (at level 0 each file a leaf block of its own, uncompressed: no formula block, which
    // would be Zstandard)
    if opt.level != Level::STORED {
        f.merge_classes_within(opt.block as u64);
    }
    // (with -Z lzma, the streams in groups of several outputs, taken by all the leaves: one
    // leaf of them all, each output taken in the leaf it is made in)
    let solid = crate::lzma::apply(&mut f, opt.threads);
    // (with -Z together:always, the streams of all classes in one: those that -Z lzma's groups
    // left)
    crate::together::apply(&mut f);
    let Node::Concat(nodes) = std::mem::replace(&mut f.root, Node::Concat(Vec::new())) else { unreachable!() };
    let mut nodes = nodes.into_iter();
    leaves.iter_mut().zip(counts).for_each(|(l, n)| l.outputs = nodes.by_ref().take(n).collect());
    if solid && leaves.len() > 1 {
        let starts: Vec<usize> = leaves
            .iter()
            .scan(0, |at, l| {
                let s = *at;
                *at += l.outputs.len();
                Some(s)
            })
            .collect();
        at.iter_mut().for_each(|(l, k)| (*l, *k) = (0, starts[*l] + *k));
        let mut one = Leaf { outputs: Vec::new(), sums: Vec::new() };
        for l in leaves.drain(..) {
            one.outputs.extend(l.outputs);
            one.sums.extend(l.sums);
        }
        leaves.push(one);
    }
    Analyzed { f, leaves, at, enc, memo, alternatives: (0, 0, 0), delta: Default::default() }
}

/// Of streams `ds` and whether each compresses alone (`alone`, [`aqr_archive::Encoder::compresses_each`]),
/// whether each is compressed: those that do not alone, where they compress after the others of
/// their class and kind (`of`), their kin, those nearest in `ds` first
/// ([`aqr_archive::Encoder::compresses_after_each`]): as where the archive puts them one after another.
/// Of WinUHA 2.0's installers, the code streams of the packed programs of their versions
/// (PECompact's sections through the x86 filter), 3 to 5% smaller together, which no anchors
/// shared tell (0.5% of them at 64 bytes, 3% of 8-byte pieces).
pub(super) fn kin<'a>(
    enc: &aqr_archive::Encoder,
    ds: &[&[u8]],
    alone: Vec<bool>,
    of: impl Fn(usize) -> (&'a str, Kind),
) -> Vec<bool> {
    if !KIN_TRIAL.get() {
        return alone;
    }
    let mut groups: HashMap<(&str, Kind), Vec<usize>> = HashMap::new();
    for i in 0..ds.len() {
        groups.entry(of(i)).or_default().push(i);
    }
    // (of each stream that does not compress alone, the others of its group, nearest first)
    let mut asked = Vec::new();
    let mut kin = Vec::new();
    for g in groups.values().filter(|g| g.len() > 1 && g.iter().any(|&i| !alone[i])) {
        for &i in g.iter().filter(|&&i| !alone[i]) {
            let mut k: Vec<usize> = g.iter().copied().filter(|&j| j != i).collect();
            k.sort_by_key(|&j| j.abs_diff(i));
            asked.push(i);
            kin.push(k);
        }
    }
    let mut compresses = alone;
    if asked.is_empty() {
        return compresses;
    }
    // (as the archive's indices, so that the trials are of `ds` themselves)
    let after = enc.compresses_after_each(ds, &{
        let mut all = vec![Vec::new(); ds.len()];
        asked.iter().zip(kin).for_each(|(&i, k)| all[i] = k);
        all
    });
    for (i, c) in after.expect("zstd").into_iter().enumerate() {
        compresses[i] |= c;
    }
    compresses
}

/// Batch `i` of `files` of analysis `a`, to follow the blocks of `w`: encoded, and verified
/// (its files read again from `src`).
#[allow(clippy::too_many_arguments)]
pub(super) fn finish<S: Source + ?Sized>(
    i: usize,
    w: &SegmentWriter,
    files: &[File],
    a: Analyzed,
    src: &S,
    opt: &Options,
    notes: &Notes,
    later: &Later,
) -> Made {
    let Analyzed { f, leaves, at, mut enc, memo, alternatives, delta } = a;
    enc.on_precompress(Some(notes.encoding(i)));
    let encoding = aqr_common::trace::span("encode");
    let batch = w.batch(&enc, &f, &leaves).expect("slices within their streams");
    drop(encoding);
    let (reports, solid, sets) = report(&f, &leaves, &batch.layout, files, &at);
    later.drop((enc, f));

    let bad = if opt.verify {
        let read =
            |k: usize, range: Range<usize>| src.read_range(files[k].c, range.start as u64..range.end as u64).ok();
        let mut m = verify::Cached::new(Native { threads: opt.threads }, memo, &read);
        for (k, f) in files.iter().enumerate() {
            m.whole.entry(f.len).or_default().push((k, f.hash));
        }
        let _s = aqr_common::trace::span("verify");
        check(i, &batch, files, &at, &m, opt.threads, notes)
    } else {
        Vec::new()
    };
    Made { batch, at, files: reports, solid, sets, bad, alternatives, delta }
}

/// A batch's blocks held back ([`Writer::hold`]): its bytes, and where the blocks are in them.
pub(super) struct HeldBack(pub(super) Bytes, pub(super) Range<usize>);

impl std::ops::Deref for HeldBack {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0[self.1.clone()]
    }
}

/// The files of batch `b` (by index; each at its leaf and output in `at`) that its blocks, decoded
/// alone with the modules of `m`, do not give back: all of them where it does not decode.
#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    i: usize,
    b: &Batch,
    files: &[File],
    at: &[(usize, usize)],
    m: &verify::Cached,
    threads: usize,
    notes: &Notes,
) -> Vec<usize> {
    check_in(i, b.standalone(), b, files, at, m, threads, notes)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_in(
    batch: usize,
    c: &[u8],
    b: &Batch,
    files: &[File],
    at: &[(usize, usize)],
    m: &verify::Cached,
    threads: usize,
    notes: &Notes,
) -> Vec<usize> {
    let natives = aqr_decompress::natives(m);
    // the leaves in the order of their blocks, and of each the files of its outputs
    let mut by_block: Vec<usize> = (0..b.leaf_at.len()).collect();
    by_block.sort_by_key(|&l| b.leaf_at[l]);
    let mut of_leaf: Vec<Vec<(usize, usize)>> = vec![Vec::new(); b.leaf_at.len()];
    at.iter().enumerate().for_each(|(k, &(l, o))| of_leaf[l].push((o, k)));
    let bad = Mutex::new(Vec::new());
    let all = || (0..files.len()).collect();
    let Ok(mut a) = aqr_archive::open(c, &natives) else { return all() };
    // by the hashes recorded, without running a module, where they tell a leaf's outputs; the
    // other leaves decoded
    // (the memo taken out meanwhile: what is evaluated runs the modules by `m`, which takes it)
    let memo = std::mem::take(&mut *m.memo.lock().unwrap());
    let hashes = a.hashed_leaves(&memo, &aqr_decompress::identify, threads);
    *m.memo.lock().unwrap() = memo;
    let Ok(hashes) = hashes else { return all() };
    let mut only = vec![false; hashes.len()];
    for (i, h) in hashes.iter().enumerate() {
        let l = by_block[i];
        match h {
            Some(roots) => {
                notes.send(Note::Verified(batch, of_leaf[l].iter().map(|&(_, k)| files[k].len as u64).sum()));
                let same = |o: usize, f: &File| {
                    roots.get(o).is_some_and(|(h, sums)| *h == f.ch && sums.iter().all(|&s| s == f.sum))
                };
                bad.lock().unwrap().extend(of_leaf[l].iter().filter(|&&(o, k)| !same(o, &files[k])).map(|&(_, k)| k));
            }
            None => only[i] = true,
        }
    }
    if !only.contains(&true) {
        let mut bad = bad.into_inner().unwrap();
        bad.sort_unstable();
        return bad;
    }
    // within the process's budget, as `aqr` decodes an archive: a large leaf waits for others to
    // be done rather than run along with them (10gb: `enwik9` and `enwik9.zip`, 1.5 GB each), and
    // then takes the output of a module that is a whole file from the file where the leaf before
    // ran it ([`verify::Cached`])
    a.set_budget(aqr_common::budget::global());
    // (each leaf told of as of its first file)
    a.set_items(by_block.iter().map(|&l| of_leaf[l].first().map(|&(_, k)| files[k].c)).collect());
    let r = a.each_leaf_only(threads, &only, |i, outputs| {
        let l = by_block[i];
        notes.send(Note::Verified(batch, of_leaf[l].iter().map(|&(_, k)| files[k].len as u64).sum()));
        let mut bad = bad.lock().unwrap();
        match outputs {
            Ok(outputs) => bad.extend(
                of_leaf[l].iter().filter(|&&(o, k)| !outputs.get(o).is_some_and(|d| files[k].is(d))).map(|&(_, k)| k),
            ),
            Err(_) => bad.extend(of_leaf[l].iter().map(|&(_, k)| k)),
        }
        Ok(())
    });
    if r.is_err() {
        return all();
    }
    let mut bad = bad.into_inner().unwrap();
    bad.sort_unstable();
    bad
}

/// What became of `files` (by index) in batch `layout` of formula `f` and its `leaves`, each
/// file at its leaf and output in `at`: its report, the solid blocks and the sets.
pub(super) fn report(
    f: &Formula,
    leaves: &[Leaf],
    layout: &[(Placed, usize)],
    files: &[File],
    at: &[(usize, usize)],
) -> (Vec<FileReport>, Vec<Solid>, Vec<Vec<usize>>) {
    // by leaf, the bytes it slices of each stream, and the modules it applies
    let mut sliced: Vec<HashMap<usize, u64>> = vec![HashMap::new(); leaves.len()];
    let mut modules: Vec<Vec<Module>> = vec![Vec::new(); leaves.len()];
    fn visit(n: &Node, sliced: &mut HashMap<usize, u64>, modules: &mut Vec<Module>, shared: &mut [bool]) {
        n.visit(&mut |n| match n {
            &Node::Slice { stream, len: len @ 1.., .. } => *sliced.entry(stream).or_default() += len,
            Node::Apply(a) if !modules.contains(&a.module) => modules.push(a.module),
            &Node::Output { shared: s, .. } => shared[s] = true,
            _ => {}
        })
    }
    for (l, leaf) in leaves.iter().enumerate() {
        let mut shared = vec![false; f.shared.len()];
        leaf.outputs.iter().for_each(|n| visit(n, &mut sliced[l], &mut modules[l], &mut shared));
        for s in (0..f.shared.len()).rev() {
            if shared[s] {
                f.shared[s].inputs().iter().for_each(|n| visit(n, &mut sliced[l], &mut modules[l], &mut shared));
                if let Some(a) = f.shared[s].apply()
                    && !modules[l].contains(&a.module)
                {
                    modules[l].push(a.module);
                }
            }
        }
    }
    let mut by_stream: HashMap<usize, Vec<usize>> = HashMap::new();
    for (l, s) in sliced.iter().enumerate() {
        s.keys().for_each(|&st| by_stream.entry(st).or_default().push(l));
    }
    let mut bytes = vec![0f64; leaves.len()];
    // by leaf, its bytes by the stream holding them (none: its formula block)
    let mut held: Vec<HashMap<Option<usize>, f64>> = vec![HashMap::new(); leaves.len()];
    let mut solid = Vec::new();
    // by leaf, its files
    let mut of_leaf: Vec<Vec<usize>> = vec![Vec::new(); leaves.len()];
    (0..files.len()).for_each(|k| of_leaf[at[k].0].push(k));
    for &(p, n) in layout {
        match p {
            Placed::Formula(l) => {
                bytes[l] += n as f64;
                *held[l].entry(None).or_default() += n as f64;
            }
            Placed::Data(l) => {
                bytes[l] += n as f64;
                // (all of the one stream it slices, if any)
                let st = (sliced[l].len() == 1).then(|| *sliced[l].keys().next().unwrap());
                *held[l].entry(st).or_default() += n as f64;
            }
            Placed::NonLeaf(st) => {
                let ls = &by_stream[&st];
                let total: u64 = ls.iter().map(|&l| sliced[l][&st]).sum();
                for &l in ls {
                    let b = n as f64 * sliced[l][&st] as f64 / total.max(1) as f64;
                    bytes[l] += b;
                    *held[l].entry(Some(st)).or_default() += b;
                }
                let mut ks: Vec<usize> = ls.iter().flat_map(|&l| of_leaf[l].iter().copied()).collect();
                ks.sort_unstable();
                if ks.len() > 1 {
                    let s = &f.streams[st];
                    solid.push(Solid {
                        class: s.class.to_string(),
                        kind: s.kind,
                        len: s.data.len(),
                        archived: n,
                        contents: ks,
                    });
                }
            }
            Placed::Module | Placed::Resource | Placed::Dictionary | Placed::Metadata => {}
        }
    }
    let mut sets = Vec::new();
    for (l, ks) in of_leaf.iter().enumerate() {
        if leaves[l].outputs.len() > 1 {
            let mut set = ks.clone();
            set.sort_by_key(|&k| at[k].1);
            sets.push(set);
        }
    }
    let out_len = |k: usize| leaves[at[k].0].outputs[at[k].1].len() as f64;
    let leaf_len: Vec<f64> = leaves.iter().map(|l| l.outputs.iter().map(|o| o.len() as f64).sum()).collect();
    // by leaf, its bytes by class, largest first
    let classes: Vec<Vec<ClassBytes>> = held
        .iter()
        .map(|h| {
            let mut by: HashMap<&str, f64> = HashMap::new();
            for (&st, &b) in h {
                *by.entry(st.map_or(ClassBytes::FORMULA, |st| &f.streams[st].class)).or_default() += b;
            }
            let mut v: Vec<ClassBytes> =
                by.into_iter().map(|(class, archived)| ClassBytes { class: class.to_string(), archived }).collect();
            v.sort_by(|a, b| b.archived.total_cmp(&a.archived).then_with(|| a.class.cmp(&b.class)));
            v
        })
        .collect();
    let reports = (0..files.len())
        .map(|k| {
            let l = at[k].0;
            // (the file's share of its leaf)
            let share = match leaf_len[l] {
                n if n > 0.0 => out_len(k) / n,
                _ => 1.0 / leaves[l].outputs.len() as f64,
            };
            FileReport {
                format: files[k].format,
                modules: modules[l].clone(),
                archived: bytes[l] * share,
                classes: classes[l].iter().map(|c| ClassBytes { archived: c.archived * share, ..c.clone() }).collect(),
                same_as: None,
                imported: false,
                len: files[k].len as u64,
                // (told once its batch is written)
                lossy: None,
            }
        })
        .collect();
    (reports, solid, sets)
}
