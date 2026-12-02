//! The contents that may hold each other ([`together`]), kept in one batch, and the order of the
//! files ([`lay_alike`], [`sort_key`]).

use super::*;

aqr_common::zopt! {
    /// Contents of at least this many bytes are looked into for others they may hold
    /// ([`together`]), as [`Held`] is.
    static TOGETHER_MIN: Opt<usize> = Opt::size("together:min", Held::MIN, "contents of at least this are looked into for others they hold");
}

aqr_common::zopt! {
    /// Samples of FSB5 banks of at least this many bytes tell banks that hold each other: a bank and
    /// its patches share many samples of tens of KiB (of The Crew's, 44 of 46 MB of Vorbis samples
    /// repeated, against 27 MB of samples of 256 KiB or more).
    static FSB_SAMPLE_MIN: Opt<usize> = Opt::size("together:fsb-sample-min", 16 << 10, "FSB5 samples of at least this tell banks that hold each other");
}

aqr_common::zopt! {
    /// Members of ar, tar and cpio archives of at least this many bytes are looked for among the
    /// contents ([`together`]): the files of a tar archive are mostly small.
    static MEMBER_MIN: Opt<usize> = Opt::size("together:member-min", 4 << 10, "ar, tar and cpio members of at least this are looked for among the contents");
}

aqr_common::zopt! {
    /// Slices shorter than this are not shared with others ([`Formula::share_slices`]): what they
    /// share is found by compressing them solid, or not at all where they are apart (a tar
    /// archive's members of a kind, and the same files of other kinds, apart from it).
    pub(crate) static SLICE_MIN: Opt<usize> =
        Opt::size("slice-min", 1 << 10, "slices shorter than this are not shared with others");
}

aqr_common::zopt! {
    /// Pieces of the starts of more distinct contents than this tell nothing of which are alike
    /// ([`together`]).
    static CHUNK_COMMON: Opt<usize> = Opt::value("together:chunk-common", 8, "pieces of the starts of more distinct contents than this tell nothing");
}

aqr_common::zopt! {
    /// Two to this many contents of the same start (its first bytes) are taken for one file; more
    /// have a header in common ([`together`]).
    static SAME_HEADS: Opt<usize> = Opt::value("together:same-heads", 8, "two to this many contents of the same start are one file");
}

aqr_common::zopt! {
    /// Contents of at least this many bytes of the same bytes as others are put in one batch
    /// ([`together`]): one smaller costs little made again in a segment of its own.
    static SAME_MIN: Opt<usize> = Opt::size("together:same-min", 64 << 10, "contents of the same bytes as others, of at least this, share a batch");
}

aqr_common::zopt! {
    /// The most bytes of contents put in one batch for holding each other ([`together`]).
    static TOGETHER_MAX: Opt<usize> = Opt::size("together:max", 2 << 30, "the most bytes of contents put in one batch for holding each other");
    /// The most bytes of files of tensors put in one batch for a tensor in common ([`together`]):
    /// the shards of a model, its embeddings in one and the same as the output's weights in
    /// another, are each larger than [`TOGETHER_MAX`] mostly.
    static TENSORS_MAX: Opt<usize> = Opt::size("together:tensors-max", 16 << 30, "the most bytes of files of tensors put in one batch for a tensor in common");
}

aqr_common::zopt! {
    /// The start of a content that [`together`] reads.
    static HEAD: Opt<usize> = Opt::size("together:head", 64 << 10, "the start of each content that is read to tell those that hold each other");
    /// The end of a content that [`together`] reads (a ZIP archive's central directory, mostly).
    static TAIL: Opt<usize> = Opt::size("together:tail", 1 << 20, "the end of each content that is read to tell its entries");
}

/// For each content of `src`, the first of those that may hold each other (where the archive
/// stores what they share once, [`Formula::share_slices`], only within a batch): a ZIP archive,
/// 7z archive or gzip file and the contents of its entries (of the CRC-32 and size that its
/// central directory, header or trailer tells; and other archives with such entries), a git loose object
/// and the file of its data (inflated whole where its header tells a large one), an ar, tar or cpio
/// archive or ISO 9660 or UDF image and the contents of its members (read whole, one at a time,
/// for their CRC-32; those of at least [`MEMBER_MIN`] bytes), a git pack and its indexes (by name and the pack's
/// trailer, of any size), a `.lzma`, `.xz` or Zstandard file and those of what its streams hold
/// (decoded whole, [`stream_sums`]), an NSIS installer and those of the files its data stores
/// (read whole, the tarballs decoded, [`crate::nsis::sums`]), FSB5 banks and those of their samples (read whole, by the samples'
/// CRC-32; banks sharing samples so), and contents that start alike (their first 64 KiB, or
/// two or more of its pieces, [`probe::chunks`]; the same file, longer or shorter, or edited),
/// and contents of the same bytes (of at least [`SAME_MIN`] bytes, of a size others have, read
/// whole), for a segment not to make again one of another's; and files of tensors of a large
/// tensor in common (`aqr_tensors::formula::shared_keys`: the shards of a model, its embeddings
/// in one and the output's weights of the same bytes in another), whose applications of it are
/// made alike, to [`TENSORS_MAX`] bytes together.
/// Of the contents of at least [`TOGETHER_MIN`] bytes, which are read at their start (and the
/// archives at their end, the contents of the sizes of entries whole); together, no more than
/// [`TOGETHER_MAX`] bytes. Returns them, and the contents found
/// as entries or members of others, and the PE and ELF files.
pub(super) fn together<S: Source + ?Sized>(
    src: &S,
    opt: &Options,
    notes: &Notes,
) -> io::Result<(Vec<usize>, HashSet<usize>, Vec<usize>)> {
    let _s = aqr_common::trace::span("probe");
    let (head_len, tail_len) = (HEAD.get() as u64, TAIL.get() as u64);
    let n = src.len();
    let (together_min, together_max, member_min) =
        (TOGETHER_MIN.get() as u64, TOGETHER_MAX.get() as u64, MEMBER_MIN.get() as u64);
    let (fsb_sample_min, same_min) = (FSB_SAMPLE_MIN.get() as u64, SAME_MIN.get() as u64);
    let (tensors_min, tensors_max) = (aqr_tensors::formula::SEGMENT_BYTES.get() as u64, TENSORS_MAX.get() as u64);
    let (chunk_common, same_heads) = (CHUNK_COMMON.get(), SAME_HEADS.get());
    let large: Vec<usize> = (0..n).filter(|&c| src.size(c) >= together_min).collect();
    notes.send(Note::More(large.len() as u64));
    // of each: the hash of its start and those of its start's pieces, the CRC-32 and size of
    // the entries it holds, and whether it only bundles files (whose members are known once it
    // is read whole) or is a PE file
    // (and of a file of tensors, the keys of its large tensors: `aqr_tensors::formula::shared_keys`)
    type Looked = (u64, Vec<u64>, Vec<(u32, u64)>, bool, bool, Vec<u64>);
    let looked = aqr_common::pool::par_map(large.len(), opt.threads, |i| -> io::Result<Looked> {
        let (c, size) = (large[i], src.size(large[i]));
        let head = src.read_range(c, 0..head_len)?;
        // (what is not taken at this level holds nothing)
        let format = detect(&head).filter(|&f| crate::format_on(f, opt));
        let held = match format {
            Some(detect::Format::Zip) => {
                aqr_zip::zip::entry_sums(&src.read_range(c, size.saturating_sub(tail_len)..size)?)
            }
            // (its header and the packed stream of an encoded one: at its end, mostly)
            Some(detect::Format::SevenZip) => aqr_7z::formula::entry_sums(&mut |r| {
                src.read_range(c, r.clone()).ok().filter(|d| d.len() as u64 == r.end - r.start)
            }),
            // (their headers, one after another from the start)
            Some(detect::Format::Alz) => aqr_alz::alz::entry_sums(&mut windowed(src, c)),
            Some(detect::Format::Egg) => aqr_egg::egg::entry_sums(&mut windowed(src, c)),
            Some(detect::Format::Gzip) => {
                let t = src.read_range(c, size - 8..size)?;
                // (a file cut short since its size was taken has no trailer)
                match t.first_chunk::<8>() {
                    Some(t) => {
                        let word = |p: usize| u32::from_le_bytes(t[p..p + 4].try_into().expect("4 bytes"));
                        vec![(word(0), word(4) as u64)]
                    }
                    None => Vec::new(),
                }
            }
            // a git loose object (inflated whole where its header tells a large object)
            Some(detect::Format::Zlib) if size <= together_max => {
                crate::flate::git_loose_sum(&head, || src.read(c).ok(), together_min).into_iter().collect()
            }
            _ => Vec::new(),
        };
        let mut held: Vec<(u32, u64)> = held.into_iter().filter(|e| e.1 >= together_min).collect();
        if format == Some(detect::Format::Lzma) && size <= together_max {
            held.extend(stream_sums(aqr_lzma::formula::data(&src.read(c)?).as_deref()));
        }
        if format == Some(detect::Format::Xz) && size <= together_max {
            held.extend(stream_sums(aqr_lzma::formula::data_xz(&src.read(c)?).as_deref()));
        }
        // (a Zstandard file's frames, which the files they hold are taken from: `crate::zst`)
        if opt.recompresses() && aqr_zstd::starts(&head) && size <= together_max {
            held.extend(stream_sums(crate::zst::content(&src.read(c)?, crate::zst::bound(opt)).as_deref()));
        }
        // (an NSIS installer's stored files: tarballs of the files installed, mostly)
        if format == Some(detect::Format::Pe) && size <= together_max {
            let at = crate::extent::pe_overlay(&head).filter(|&at| at < size);
            let first = at.map(|at| src.read_range(c, at..at + crate::nsis::FIRST_HEADER as u64)).transpose()?;
            if first.is_some_and(|h| crate::nsis::data_len(&h).is_some()) {
                let d = src.read(c)?;
                let blocks = crate::nsis::in_pe(&d).unwrap_or_default();
                held.extend(crate::nsis::sums(&d, &blocks, 1));
            }
        }
        // (banks sharing samples: a bank and its patches)
        if format == Some(detect::Format::Fsb5) && size <= together_max {
            held.extend(aqr_fsb::fsb5::sample_sums(&src.read(c)?, fsb_sample_min));
        }
        let bundle = format.is_some_and(detect::Format::is_bundle);
        // (read whole: mapped, of a file this large, and only a few pages of each tensor touched)
        let tensors = [detect::Format::Gguf, detect::Format::Pth, detect::Format::Safetensors];
        let keys = match format {
            Some(f) if tensors.contains(&f) && opt.recompresses() && size >= tensors_min => {
                aqr_tensors::formula::shared_keys(&src.read(c)?)
            }
            _ => Vec::new(),
        };
        notes.send(Note::Looked);
        let (hash, chunks) = (xxhash_rust::xxh3::xxh3_64(&head), probe::chunks(&head));
        Ok((hash, chunks, held, bundle, matches!(format, Some(detect::Format::Pe | detect::Format::Elf)), keys))
    });
    let mut parent: Vec<usize> = (0..n).collect();
    let mut bytes: Vec<u64> = (0..n).map(|c| src.size(c)).collect();
    let mut join = |a: usize, b: usize, max: u64| {
        let (a, b) = (root_of(&mut parent, a), root_of(&mut parent, b));
        if a != b && bytes[a].saturating_add(bytes[b]) <= max {
            let (a, b) = (a.min(b), a.max(b));
            parent[b] = a;
            bytes[a] += bytes[b];
        }
    };
    // by what they start with (but for many alike, which are not the same file), and by the
    // entries of the archives (the contents of their sizes told by their CRC-32, of the sizes
    // of few)
    let mut heads: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut by_chunk: HashMap<u64, Vec<usize>> = HashMap::new();
    // (what tells the same file: its size and start)
    let mut same: HashMap<usize, (u64, u64)> = HashMap::new();
    let mut sizes: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut by_entry: HashMap<(u32, u64), Vec<usize>> = HashMap::new();
    let mut by_tensor: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut exes = Vec::new();
    for (&c, l) in large.iter().zip(looked) {
        let (head, chunks, mut entries, bundle, is_exe, keys) = l?;
        keys.into_iter().for_each(|k| by_tensor.entry(k).or_default().push(c));
        if is_exe {
            exes.push(c);
        }
        // (one past what a batch may hold is not put with others)
        if bundle && src.size(c) <= together_max {
            entries = member_sums(&src.read(c)?, opt.threads);
        }
        heads.entry(head).or_default().push(c);
        chunks.into_iter().for_each(|k| by_chunk.entry(k).or_default().push(c));
        same.insert(c, (src.size(c), head));
        entries.into_iter().for_each(|e| by_entry.entry(e).or_default().push(c));
    }
    // (of those that may be a member)
    for c in (0..n).filter(|&c| src.size(c) >= member_min) {
        sizes.entry(src.size(c)).or_default().push(c);
    }
    // files of tensors of a large tensor in common, first (each larger than a batch for holding
    // each other, mostly), in an order of their own
    let mut shared: Vec<&Vec<usize>> = by_tensor.values().filter(|cs| cs.len() > 1).collect();
    shared.sort_unstable();
    for cs in shared {
        cs.iter().for_each(|&c| join(cs[0], c, tensors_max));
    }
    for cs in heads.values().filter(|cs| (2..=same_heads).contains(&cs.len())) {
        cs.iter().for_each(|&c| join(cs[0], c, together_max));
    }
    // and by pieces of their starts, two or more in common ([`probe::chunks`]: the same start
    // but for some bytes, or shifted), but those that many files have (a common header, the
    // same stub), which tell little
    let mut common: HashMap<(usize, usize), u32> = HashMap::new();
    for cs in by_chunk.values().filter(|cs| (2..=chunk_common * 8).contains(&cs.len())) {
        if cs.iter().map(|c| same[c]).collect::<HashSet<_>>().len() > chunk_common {
            continue;
        }
        for (i, &a) in cs.iter().enumerate() {
            cs[i + 1..].iter().for_each(|&b| *common.entry((a.min(b), a.max(b))).or_default() += 1);
        }
    }
    // (in an order of their own, as joins stop at what a batch may hold)
    let mut alike: Vec<(usize, usize)> = common.into_iter().filter(|e| e.1 >= 2).map(|e| e.0).collect();
    alike.sort_unstable();
    alike.into_iter().for_each(|(a, b)| join(a, b, together_max));
    // a git pack and its index and reverse index, by the pack's trailer that theirs repeat
    // ([`crate::git::sets`])
    let git: Vec<(usize, u64)> = (0..n)
        .filter_map(|c| {
            let name = src.name(c);
            let back = if name.ends_with(b".pack") { 20 } else { 40 };
            let git = [&b".pack"[..], b".idx", b".rev"].iter().any(|e| name.ends_with(e));
            (git && src.size(c) >= back).then(|| (c, src.size(c) - back))
        })
        .collect();
    if git.len() > 1 {
        let trailers = aqr_common::pool::par_map(git.len(), opt.threads, |i| {
            let (c, at) = git[i];
            src.read_range(c, at..at + 20)
        });
        let mut by_trailer: HashMap<Vec<u8>, usize> = HashMap::new();
        for (&(c, _), t) in git.iter().zip(trailers) {
            let first = *by_trailer.entry(t?).or_insert(c);
            join(first, c, together_max);
        }
    }
    let wanted: Vec<usize> = {
        let mut w: Vec<usize> =
            by_entry.keys().filter_map(|e| sizes.get(&e.1).filter(|cs| cs.len() <= 8)).flatten().copied().collect();
        w.sort_unstable();
        w.dedup();
        w
    };
    notes.send(Note::More(wanted.len() as u64));
    let sums = aqr_common::pool::par_map(wanted.len(), opt.threads, |i| {
        let sum = src.read(wanted[i]).map(|d| aqr_common::crc32::hash(&d));
        notes.send(Note::Looked);
        sum
    });
    let mut by_sum: HashMap<(u32, u64), Vec<usize>> = HashMap::new();
    for (&c, sum) in wanted.iter().zip(sums) {
        by_sum.entry((sum?, src.size(c))).or_default().push(c);
    }
    let mut entries = HashSet::new();
    for (e, archives) in &by_entry {
        let alike = by_sum.get(e).map_or(&[][..], |cs| &cs[..]);
        archives.iter().chain(alike).for_each(|&c| join(archives[0], c, together_max));
        entries.extend(alike);
    }
    // contents of the same bytes, for those after the first to be stored as the same as it rather
    // than made again in a segment of their own ([`Writer::write`]): of a size (at least
    // [`SAME_MIN`] bytes) that others have, hashed whole; but those of a start that 2 to 8 have,
    // joined by it already
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for c in (0..n).filter(|&c| src.size(c) >= same_min) {
        if same.get(&c).is_some_and(|s| (2..=same_heads).contains(&heads[&s.1].len())) {
            continue;
        }
        by_size.entry(src.size(c)).or_default().push(c);
    }
    let mut wanted: Vec<usize> = by_size.into_values().filter(|cs| cs.len() > 1).flatten().collect();
    wanted.sort_unstable();
    notes.send(Note::More(wanted.len() as u64));
    let hashes = aqr_common::pool::par_map(wanted.len(), opt.threads, |i| {
        let hash = src.read(wanted[i]).map(|d| xxhash_rust::xxh3::xxh3_128(&d));
        notes.send(Note::Looked);
        hash
    });
    let mut by_hash: HashMap<(u128, u64), usize> = HashMap::new();
    for (&c, hash) in wanted.iter().zip(hashes) {
        let first = *by_hash.entry((hash?, src.size(c))).or_insert(c);
        join(first, c, together_max);
    }
    Ok(((0..n).map(|c| root_of(&mut parent, c)).collect(), entries, exes))
}

/// Contents `cs` alike laid next to each other in `order`, each chain of them
/// ([`probe::alike_chains`]) where its first is, the rest where they are; but those put
/// together with others (`group`, [`together`]): PE files, of which those of a program in
/// several versions, apart by their names, compress far better within a block of each other
/// (in 10gb, 436.7 → 395.6 MB in blocks of 16 MiB at zstd level 9, of 371.3 MB as one), and
/// ELF files alike. Of other files, those alike are mostly next to each other by their names
/// already.
pub(super) fn lay_alike<S: Source + ?Sized>(
    order: &mut [usize],
    cs: &[usize],
    group: &[usize],
    src: &S,
    opt: &Options,
    notes: &Notes,
) -> io::Result<()> {
    let mut members = vec![0usize; group.len()];
    group.iter().for_each(|&g| members[g] += 1);
    let alone: HashSet<usize> = cs.iter().copied().filter(|&c| members[group[c]] == 1).collect();
    let these: Vec<usize> = order.iter().copied().filter(|c| alone.contains(c)).collect();
    if these.len() < 2 {
        return Ok(());
    }
    notes.send(Note::More(these.len() as u64));
    let likes = aqr_common::pool::par_map(these.len(), opt.threads, |i| {
        let like = src.read(these[i]).map(|d| probe::likeness(&d));
        notes.send(Note::Looked);
        like
    });
    let likes = likes.into_iter().collect::<io::Result<Vec<_>>>()?;
    // each chain where its first is, the rest where they are
    let mut key: HashMap<usize, (usize, usize)> = order.iter().enumerate().map(|(i, &c)| (c, (i, 0))).collect();
    for chain in probe::alike_chains(&likes) {
        let at = key[&these[chain[0]]].0;
        chain.iter().enumerate().skip(1).for_each(|(k, &i)| _ = key.insert(these[i], (at, k)));
    }
    order.sort_by_key(|c| key[c]);
    Ok(())
}

/// The ranges of content `c`, read through a window of 64 KiB at least (each
/// [`Source::read_range`] may open the file again): for headers read one after another.
pub(super) fn windowed<S: Source + ?Sized>(src: &S, c: usize) -> impl FnMut(Range<u64>) -> Option<Vec<u8>> {
    const WINDOW: u64 = 64 << 10;
    let mut held: (u64, Vec<u8>) = (0, Vec::new());
    move |r: Range<u64>| {
        let (at, w) = &held;
        if r.start < *at || r.end > at + w.len() as u64 {
            let end = r.end.max(r.start.saturating_add(WINDOW));
            held = (r.start, src.read_range(c, r.start..end).ok()?);
        }
        let (at, w) = &held;
        w.get((r.start - at) as usize..(r.end - at) as usize).map(<[u8]>::to_vec)
    }
}

/// What the data of a `.lzma`, `.xz` or Zstandard file holds (None where it does not decode), as
/// [`together`] takes it: the CRC-32 and size of the members of an ar, tar or cpio archive
/// ([`member_sums`]), or else of all of it.
pub(crate) fn stream_sums(data: Option<&[u8]>) -> Vec<(u32, u64)> {
    match data {
        Some(data) if detect(data).is_some_and(detect::Format::is_bundle) => member_sums(data, 1),
        Some(data) if data.len() as u64 >= MEMBER_MIN.get() as u64 => {
            vec![(aqr_common::crc32::hash(data), data.len() as u64)]
        }
        _ => Vec::new(),
    }
}

/// The CRC-32 and size of the files' contents in ar, tar, cpio or asar archive or disk image `d`,
/// those of at least [`MEMBER_MIN`] bytes.
pub(super) fn member_sums(d: &[u8], threads: usize) -> Vec<(u32, u64)> {
    let min = MEMBER_MIN.get();
    let bodies: Vec<&[u8]> = member_spans(d).into_iter().filter(|s| s.len() >= min).map(|s| &d[s]).collect();
    aqr_common::pool::par_map(bodies.len(), threads, |i| (aqr_common::crc32::hash(bodies[i]), bodies[i].len() as u64))
}

/// Where the files' contents are in ar, tar, cpio or asar archive or disk image `d` (none where
/// it is none of them): of an image, those of one piece.
pub(crate) fn member_spans(d: &[u8]) -> Vec<std::ops::Range<usize>> {
    use aqr_bundle::{formula, layout::Role};
    if aqr_disk::starts(d, bundle::FILE_SYSTEMS) {
        let files = aqr_disk::files(d, bundle::FILE_SYSTEMS);
        let pieces = aqr_disk::pieces(d, &files);
        let mut of = vec![0usize; files.len()];
        pieces.iter().filter_map(|p| p.file).for_each(|(i, _)| of[i] += 1);
        pieces.into_iter().filter(|p| p.file.is_some_and(|(i, _)| of[i] == 1)).map(|p| p.span).collect()
    } else if aqr_asar::starts(d) {
        aqr_asar::formula::files(d).into_iter().map(|f| f.1).collect()
    } else {
        let recs = formula::detect(d).and_then(|f| formula::records(f, d)).unwrap_or_default();
        recs.iter().filter_map(|r| r.body()).filter(|b| b.role == Role::File).map(|b| b.span.clone()).collect()
    }
}

/// What files are ordered by, to put those alike next to each other: the extension, then the
/// name, of the last component.
pub(super) fn sort_key(name: &[u8]) -> (Vec<u8>, &[u8]) {
    let base = name.rsplit(|&b| b == b'/').next().unwrap_or(name);
    let ext = base.iter().rposition(|&b| b == b'.').filter(|&p| p > 0).map_or(&[][..], |p| &base[p + 1..]);
    (ext.to_ascii_lowercase(), base)
}
