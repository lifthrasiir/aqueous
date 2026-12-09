//! aqr-zip as a module of entry formulas (see aqr-formula): a ZIP archive rebuilt from the
//! contents of its entries ([`MODULE`]), its DEFLATE streams given by an application of
//! aqr-flate's module (`flate-set`) with what that derives of them (CRC-32 and sizes).
//! `FORMAT.md` specifies it. Bodies of bzip2 and LZMA are made in the bytes it keeps by aqr-bz2's
//! and aqr-lzma's modules. The contents may be recompressed in turn.

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use aqr_flate::formula::Derived;
use aqr_flate::{Hints, Parsed};
use aqr_formula::probe::{self, Held, Probe};
use aqr_formula::{Apply, ByKind, Bytes, Formula, Kind, Kinds, Module, Node};

use crate::layout::{self, Made, Writer};
use crate::zip::{self, DEFLATED, ENCRYPTED, Rec, STORED};
use crate::{Result, corrupt};

pub use crate::module::decode;
use crate::module::{par_jobs, par_map};

/// The methods of bzip2 and LZMA.
const BZIP2: u16 = 12;
const LZMA: u16 = 14;

/// An archive rebuilt from the contents of its entries, the deflated bodies given by aqr-flate's
/// module ([`decode`]).
pub const MODULE: Module = Module::new("zip-recons", 6).with_plan(memory).with_contents(&[0]);

/// The memory of the module: its initial memory, and its plan ([`crate::module::plan`]).
fn memory(u: &aqr_formula::Usage<'_>) -> Option<u64> {
    let &[data, flate, layout, kept] = u.inputs else { return None };
    Some(u.initial() + crate::module::plan([data, flate, layout, kept], u.content(2)?)?)
}

aqr_common::zopt_namespace!("zip", "ZIP archives (aqr-zip)");

aqr_common::zopt! {
    /// Bodies shorter than this are not looked for among earlier ones.
    static SAME_MIN: Opt<usize> = Opt::value("zip:same-min", 16, "bodies shorter are not looked for among earlier ones");
}

#[derive(Debug, Clone)]
pub struct Options {
    pub threads: usize,
    /// The aqr-flate profile of the records.
    pub profile: u16,
    /// With an adaptive profile, whether to try zlib emulation ([`aqr_flate::Options::zlib`]).
    pub zlib: bool,
    /// zlib's parameters that the DEFLATE bodies are taken to be made with, if any (hinted to
    /// aqr-flate, [`aqr_flate::Hints::params`]: none searched for where they predict a body).
    pub params: Option<aqr_flate::zlib::Params>,
    /// The most bytes of data that DEFLATE bodies may inflate to, all together; the bodies past
    /// it, those of the highest ratios first, are kept as they are.
    pub limit: u64,
    /// What an entry's contents are by its name (in the local header): the contents of each
    /// [`Kind`] are a stream of their own (those of [`Kind::Unknown`] the stream `raw`, the
    /// others after the four inputs), sliced in order. By default all are unknown.
    pub kind: Kinds,
    /// Where given, the DEFLATE bodies of at least [`PROBE_MIN`] bytes are rebuilt from their
    /// data only where the probe tells that it may pay (their contents of the kind of their
    /// names); the others are kept as they are. By default all are rebuilt.
    pub probe: Option<Probe>,
    /// What data archived along with the archive holds, and the data (its index) the archive is
    /// part of: the probe counts the contents held by the others as nothing, as the archive
    /// stores them once.
    pub held: Option<(Arc<Held>, Option<usize>)>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            threads: 1,
            profile: aqr_flate::PROFILE.get(),
            zlib: aqr_flate::ZLIB.get(),
            params: None,
            limit: u64::MAX,
            kind: Kinds::default(),
            probe: None,
            held: None,
        }
    }
}

aqr_common::zopt! {
    /// Bodies shorter than this are rebuilt without a probe: the contents of entries of a kind are
    /// archived together, and those of small entries compress far better so than alone (as a
    /// probe would estimate them); and they cost little to rebuild.
    pub static PROBE_MIN: Opt<usize> = Opt::size("zip:probe-min", 256 << 10, "bodies shorter are rebuilt without a probe");
    /// The contents of entries of at least this many bytes are slices of their own, apart from the
    /// others of their kind next to them: each recompressed as a file of its own (a tar archive is
    /// known only at its start), and found where the same file is archived along with them.
    pub static OWN_MIN: Opt<usize> = Opt::size("zip:own-min", 256 << 10, "contents at least this long are slices of their own");
    /// Bodies kept as they are of at least this many bytes are slices of their own, so that the
    /// same bodies elsewhere (another build's archive) are found by their slices; they are not
    /// recompressed, so that costs only the slices.
    pub static KEPT_OWN: Opt<usize> = Opt::size("zip:kept-own", 1 << 10, "kept bodies at least this long are slices of their own");
    /// The base of [`limit`] (by default that of all formats, `limit-base`).
    pub static LIMIT_BASE: Opt<usize> = Opt::size("zip:limit-base", 0, "bytes the bodies may inflate to, besides limit-ratio per byte")
        .derived(|| aqr_common::zopt::LIMIT_BASE.get(), "limit-base");
    /// The ratio of [`limit`] (by default that of all formats, `limit-ratio`).
    pub static LIMIT_RATIO: Opt<usize> = Opt::value("zip:limit-ratio", 0, "bytes per byte of the archive the bodies may inflate to")
        .derived(|| aqr_common::zopt::LIMIT_RATIO.get(), "limit-ratio");
}

/// [`Options::limit`] for an archive of `n` bytes on its own: 64 MiB, and 32 times the archive
/// (by default).
pub fn limit(n: usize) -> u64 {
    aqr_common::zopt::limit_of(n, &LIMIT_BASE, &LIMIT_RATIO) as u64
}

/// What [`encode_with`] made.
pub struct Encoded {
    pub formula: Formula,
    /// Bytes of data inflated from DEFLATE bodies (what counts against [`Options::limit`]).
    pub inflated: u64,
}

/// The formula rebuilding the archive `input`, inflating at most [`limit`] bytes, or None where
/// it has no local entry.
pub fn encode(input: &[u8], threads: usize) -> Option<Formula> {
    encode_with(input, &Options { threads, limit: limit(input.len()), ..Options::default() }).map(|e| e.formula)
}

/// The CRC-32 and size of the data of a body kept as it is: what the central directory says,
/// else the local header, else the data descriptor.
fn kept_entry(d: &[u8], l: &zip::Local, map: &BTreeMap<usize, zip::Info>) -> (u32, u64) {
    if let Some(i) = map.get(&l.pos) {
        return (i.crc, i.usize);
    }
    let f = l.fixed(d);
    if l.flags(d) & zip::DESCRIPTOR == 0 || l.desc == zip::Desc::None {
        return (zip::u32_at(f, 10), zip::u32_at(f, 18) as u64);
    }
    let x = l.desc_fields(d);
    (zip::u32_at(x, 0), if l.desc.long() { zip::u64_at(x, 12) } else { zip::u32_at(x, 8) as u64 })
}

/// The DEFLATE bodies of the archive `input` that are not encrypted, each with the CRC-32 and
/// size of its data as the archive tells them: for files archived along with it that hold the
/// same data, which aqr-flate's module `flate-inflate` makes of the body, where the body is kept
/// as it is (of at least [`KEPT_OWN`] bytes, a slice of its own; every one with
/// [`Options::limit`] 0).
pub fn deflated(input: &[u8]) -> Vec<(u32, u64, std::ops::Range<usize>)> {
    let (_, map, recs) = zip::records(input);
    recs.iter()
        .filter_map(|r| if let Rec::Local(l) = r { Some(l) } else { None })
        .filter(|l| l.method(input) == DEFLATED && l.flags(input) & ENCRYPTED == 0)
        .map(|l| {
            let (crc, usize) = kept_entry(input, l, &map);
            (crc, usize, l.body.clone())
        })
        .collect()
}

/// The formula rebuilding the archive `input`, or None where it has no local entry. Stored and
/// DEFLATE bodies (within [`Options::limit`] and where aqr-flate takes them) are rebuilt from
/// their data; bodies seen before are taken again; the rest are kept as they are.
pub fn encode_with(input: &[u8], opt: &Options) -> Option<Encoded> {
    let (base, map, recs) = zip::records(input);
    let locals: Vec<&zip::Local> =
        recs.iter().filter_map(|r| if let Rec::Local(l) = r { Some(l) } else { None }).collect();
    if locals.is_empty() {
        return None;
    }
    // Bodies seen before: no need to look into them again (42.zip has every one 16 times).
    let mut first: HashMap<&[u8], usize> = HashMap::new();
    let same_min = SAME_MIN.get();
    let mut made: Vec<Option<Made>> = locals
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let b = &input[l.body.clone()];
            match first.entry(b) {
                Entry::Occupied(e) if b.len() >= same_min => Some(Made::Same(*e.get())),
                Entry::Occupied(_) => None,
                Entry::Vacant(v) => {
                    v.insert(i);
                    None
                }
            }
        })
        .collect();
    let flags = |l: &zip::Local| l.flags(input);
    let candidates: Vec<usize> = (0..locals.len())
        .filter(|&i| made[i].is_none() && locals[i].method(input) == DEFLATED && flags(locals[i]) & ENCRYPTED == 0)
        .collect();
    // (the data written to the store: of every body parsed at once)
    let fopt = aqr_flate::Options { zlib: opt.zlib, store: true, ..aqr_flate::Options::for_profile(opt.profile).ok()? };
    // The bodies of `jobs` made from their data (the data and record), each refused of more than
    // it is given; None
    // where one has more. They are parsed first, the large ones' records estimated where there
    // is a probe; those are probed, what the other entries of their kind hold of their data
    // counted as nothing (the contents of a kind compress together: and an entry turned down
    // is not there for the others either), and only the bodies that may pay are rebuilt.
    // (each job's data and record, where it is a stream that deconstructs)
    type Split = Option<Vec<Option<(Bytes, Vec<u8>)>>>;
    let split = |jobs: &[(usize, u64)]| -> Split {
        let fopt = |threads: usize, max: u64| aqr_flate::Options {
            threads,
            max_data: usize::try_from(max).unwrap_or(usize::MAX),
            ..fopt.clone()
        };
        let probe_min = PROBE_MIN.get();
        let probed = |i: usize| opt.probe.is_some() && locals[i].body.len() >= probe_min;
        let size = |&(i, _): &(usize, u64)| locals[i].body.len();
        // (each with its options, made once: they hold the profile's catalog)
        let parsed = par_jobs(jobs, size, opt.threads, |&(i, max), threads| {
            // (room made at once for the size the headers tell)
            let declared = usize::try_from(kept_entry(input, locals[i], &map).1).unwrap_or(0);
            let fopt = aqr_flate::Options { size: declared, ..fopt(threads, max) };
            match Parsed::new(&input[locals[i].body.clone()], &fopt) {
                Ok(p) => {
                    let record = if probed(i) { p.estimate(&fopt).ok() } else { None };
                    Some(Some((p, record, fopt)))
                }
                Err(aqr_flate::Error::Limit) => None,
                Err(_) => Some(None),
            }
        });
        let mut parsed: Vec<Option<(Parsed, Option<usize>, aqr_flate::Options)>> =
            parsed.into_iter().collect::<Option<_>>()?;
        if let Some(probe) = &opt.probe {
            let enc = (probe.archiver)(opt.threads);
            let kinds: Vec<Kind> = jobs.iter().map(|&(i, _)| opt.kind.of(&input[locals[i].name.clone()])).collect();
            // what each holds of the others of its kind, for each kind once where asked
            let shares: RefCell<Vec<Option<f64>>> = RefCell::new(vec![None; jobs.len()]);
            let shared = |j: usize| {
                if let Some(f) = shares.borrow()[j] {
                    return f;
                }
                let group: Vec<usize> =
                    (0..jobs.len()).filter(|&e| kinds[e] == kinds[j] && parsed[e].is_some()).collect();
                let datas: Vec<&[u8]> = group.iter().map(|&e| parsed[e].as_ref().expect("parsed").0.data()).collect();
                let mut shares = shares.borrow_mut();
                for (&e, f) in group.iter().zip(probe::shared(&datas)) {
                    shares[e] = Some(f);
                }
                shares[j].unwrap_or(0.0)
            };
            let held = |j: usize| {
                let data = parsed[j].as_ref().map_or(&[][..], |p| p.0.data());
                opt.held.as_ref().is_some_and(|(h, except)| h.holds(data, *except)) as u8 as f64
            };
            let mut turned_down = Vec::new();
            for (j, p) in parsed.iter().enumerate() {
                let (i, Some((p, record, _))) = (jobs[j].0, p) else { continue };
                if probed(i)
                    && !probe.pays(
                        &*enc,
                        locals[i].body.len(),
                        || *record,
                        p.data(),
                        || shared(j).max(held(j)),
                        kinds[j],
                    )
                {
                    turned_down.push(j);
                }
            }
            for j in turned_down {
                parsed[j] = None;
            }
        }
        let parsed: Vec<Mutex<Option<(Parsed, aqr_flate::Options)>>> =
            parsed.into_iter().map(|p| Mutex::new(p.map(|p| (p.0, p.2)))).collect();
        let items: Vec<usize> = (0..jobs.len()).collect();
        // (on as many threads as they were parsed for: the sizes are the same)
        let made = par_jobs(
            &items,
            |&j| size(&jobs[j]),
            opt.threads,
            |&j, _| {
                let (p, fopt) = parsed[j].lock().unwrap().take()?;
                let body = &locals[jobs[j].0].body;
                match p.deconstruct_bytes(&fopt, &Hints { params: opt.params, ..Hints::default() }) {
                    // kept, the body would also take its CRC-32 and size
                    // (and tiny records are much alike, so that they compress well together)
                    Ok((data, record, _)) => (record.len() < body.len() + 16).then_some((data, record)),
                    Err(_) => None,
                }
            },
        );
        Some(made)
    };
    let bound =
        candidates.iter().fold(0u64, |b, &i| b.saturating_add(locals[i].body.len() as u64 * zip::MAX_EXPANSION));
    let declared: Vec<(usize, u64)> = candidates.iter().map(|&i| (i, kept_entry(input, locals[i], &map).1)).collect();
    let fit = |jobs: &[(usize, u64)]| {
        jobs.iter().try_fold(0u64, |b, &(_, n)| b.checked_add(n)).is_some_and(|n| n <= opt.limit)
    };
    let (chosen, split) = match () {
        // all fit whatever they hold
        _ if bound <= opt.limit => {
            let all: Vec<(usize, u64)> = candidates.iter().map(|&i| (i, u64::MAX)).collect();
            (candidates, split(&all)?)
        }
        // all fit if they hold no more than the headers say, which they are held to: measuring
        // them first would choose them all as well
        _ if let Some(made) = fit(&declared).then(|| split(&declared)).flatten() => (candidates, made),
        _ => {
            // by their data's size, measured without keeping it, the least expanding first
            let sizes = par_map(&candidates, opt.threads, |&i| zip::inflated_len(&input[locals[i].body.clone()]));
            let mut order: Vec<(usize, u64)> =
                candidates.iter().zip(&sizes).filter_map(|(&i, s)| Some((i, (*s)? as u64))).collect();
            order.sort_by_key(|&(i, n)| (n as u128 * u64::MAX as u128 / (locals[i].body.len() as u128 + 1), i));
            let mut budget = opt.limit;
            let chosen: Vec<(usize, u64)> = order
                .into_iter()
                .filter(|&(_, n)| {
                    let fits = n <= budget;
                    if fits {
                        budget -= n;
                    }
                    fits
                })
                .collect();
            let made = split(&chosen)?;
            (chosen.into_iter().map(|(i, _)| i).collect(), made)
        }
    };
    let mut inflated = 0;
    // (each deflated body's data and record)
    let mut bodies: Vec<Option<(Bytes, Vec<u8>)>> = (0..locals.len()).map(|_| None).collect();
    for (&i, m) in chosen.iter().zip(split) {
        if let Some((data, _)) = &m {
            inflated += data.len() as u64;
            made[i] = Some(Made::Deflated { usize: data.len() as u64 });
        }
        bodies[i] = m;
    }
    // The bodies of bzip2 and LZMA rebuilt from their data by aqr-bz2's and aqr-lzma's modules,
    // within what is left of the limit; kept to the layout (with the CRC-32 and size the headers
    // tell), their bytes made by those modules in `kept`.
    let mut left = opt.limit.saturating_sub(inflated);
    let enc = opt.probe.as_ref().map(|p| (p.archiver)(opt.threads));
    let mut others: Vec<Option<Other>> = (0..locals.len()).map(|_| None).collect();
    for (i, l) in locals.iter().enumerate() {
        let method = l.method(input);
        if made[i].is_some() || flags(l) & ENCRYPTED != 0 || ![BZIP2, LZMA].contains(&method) {
            continue;
        }
        let usize = kept_entry(input, l, &map).1;
        if usize > left {
            continue;
        }
        let body = &input[l.body.clone()];
        let kind = opt.kind.of(&input[l.name.clone()]);
        let other = match method {
            BZIP2 => {
                let probed = body.len() >= PROBE_MIN.get();
                let mut pays = |coded: usize, data: &[u8], whole: bool| match (&opt.probe, &enc) {
                    (Some(p), Some(enc)) if whole && probed => {
                        let held = || opt.held.as_ref().is_some_and(|(h, x)| h.holds(data, *x)) as u8 as f64;
                        p.pays(&**enc, coded, || Some(16), data, held, kind)
                    }
                    _ => true,
                };
                aqr_bz2::formula::take_whole(body, aqr_bz2::Framing::Bzip2, opt.threads, usize as usize, &mut pays)
                    .filter(|(_, d)| d.len() as u64 == usize)
                    .map(|(p, d)| Other::Bzip2(p, d))
            }
            _ => take_lzma(body, flags(l), usize, opt.threads),
        };
        if let Some(o) = &other {
            left -= usize;
            inflated += o.data().len() as u64;
        }
        others[i] = other;
    }
    for (i, l) in locals.iter().enumerate() {
        if made[i].is_none() {
            made[i] = Some(if l.method(input) == STORED && flags(l) & ENCRYPTED == 0 {
                Made::Stored
            } else {
                let (crc, usize) = kept_entry(input, l, &map);
                Made::Kept { crc, usize }
            });
        }
    }
    let made: Vec<Made> = made.into_iter().map(Option::unwrap).collect();
    let crcs =
        par_map(&made.iter().zip(&locals).zip(&bodies).collect::<Vec<_>>(), opt.threads, |((m, l), b)| match (m, b) {
            (Made::Stored, _) => aqr_common::crc32::hash(&input[l.body.clone()]),
            (Made::Deflated { .. }, Some((data, _))) => aqr_common::crc32::hash(data),
            _ => 0,
        });

    // the bytes of the deflated bodies that later entries take again (of an entry whose body is
    // that of an earlier one, the body it takes)
    let mut deflated = vec![false; made.len()];
    let mut taken = vec![false; made.len()];
    for (i, m) in made.iter().enumerate() {
        deflated[i] = match *m {
            Made::Deflated { .. } => true,
            Made::Same(j) => {
                taken[j] = true;
                deflated[j]
            }
            _ => false,
        };
    }
    let again = (0..made.len()).filter(|&i| taken[i] && deflated[i]).map(|i| locals[i].body.len() as u64).sum();
    drop((deflated, taken));
    // (the largest deflated body, which the module reads a piece at a time)
    let body = made.iter().zip(&locals).filter(|(m, _)| matches!(m, Made::Deflated { .. }));
    let body = body.map(|(_, l)| l.body.len() as u64).max().unwrap_or(0);
    let mut w = Writer::new(input, base, again, body);
    // The contents of the stored bodies and the data of the deflated ones apart, by kind,
    // each body's data dropped once written; the records one after another.
    let records_len = bodies.iter().flatten().map(|b| b.1.len()).sum();
    let (mut stored, mut data) = (ByKind::new(OWN_MIN.get()), ByKind::new(OWN_MIN.get()));
    // (the stored bodies one after another, for the check below)
    let stored_len =
        made.iter().zip(&locals).filter(|(m, _)| matches!(m, Made::Stored)).map(|(_, l)| l.body.len()).sum();
    let mut stored_all = aqr_formula::store::Writer::new(Some(stored_len));
    let mut records = Vec::with_capacity(records_len);
    // the lengths of each deflated body's data and record, and what flate-set derives of it
    let (mut lens, mut derived) = (Vec::new(), Vec::new());
    // (the deflated bodies as they are, for the check below)
    let mut deflated = Vec::new();
    // the bodies of other methods rebuilt: their data by kind, their pieces of `kept` (with the
    // bytes kept at their start) and their lengths, bzip2's streams, LZMA's records
    let (mut bz2_data, mut lzma_data) = (ByKind::new(OWN_MIN.get()), ByKind::new(OWN_MIN.get()));
    let mut rebuilt: Vec<(usize, usize, u16)> = Vec::new();
    let (mut bz2_sizes, mut bz2_params, mut lzma_sizes) = (Vec::new(), Vec::new(), Vec::new());
    let (mut lzma_lens, mut lzma_records) = (Vec::new(), Vec::new());
    let mut locals = locals.iter().zip(made.iter()).zip(bodies.iter_mut()).zip(crcs).zip(others);
    for r in &recs {
        match r {
            Rec::Gap(g) => w.gap(g.clone()),
            Rec::Local(_) => {
                let ((((l, m), body), crc), other) = locals.next().unwrap();
                w.local(l, m, crc);
                let kind = opt.kind.of(&input[l.name.clone()]);
                if let (Made::Kept { .. }, Some(o)) = (m, other) {
                    let piece = w.kept_ends.len() - 1;
                    match o {
                        Other::Bzip2(p, d) => {
                            rebuilt.push((piece, 0, BZIP2));
                            bz2_sizes.push(l.body.len() as u64);
                            bz2_params.push(p);
                            bz2_data.add(kind, &d);
                        }
                        Other::Lzma(d, record) => {
                            rebuilt.push((piece, LZMA_HEADER, LZMA));
                            lzma_sizes.push((l.body.len() - LZMA_HEADER) as u64);
                            lzma_lens.push((d.len(), record.len()));
                            lzma_records.extend_from_slice(&record);
                            lzma_data.add(kind, &d);
                        }
                    }
                }
                match (m, body.take()) {
                    (Made::Stored, _) => {
                        stored.add(kind, &input[l.body.clone()]);
                        stored_all.write(&input[l.body.clone()]);
                    }
                    (Made::Deflated { .. }, Some((dd, record))) => {
                        lens.push((dd.len(), record.len(), l.body.len(), crc));
                        derived.extend_from_slice(&crc.to_le_bytes());
                        derived.extend_from_slice(&(dd.len() as u64).to_le_bytes());
                        derived.extend_from_slice(&(l.body.len() as u64).to_le_bytes());
                        let entry = layout::Entry { crc, csize: l.body.len() as u64, usize: dd.len() as u64 };
                        deflated.push((&input[l.body.clone()], entry));
                        data.add(kind, &dd);
                        records.extend_from_slice(&record);
                    }
                    _ => {}
                }
            }
            Rec::Central(c) => w.central(c),
            Rec::End64 { pos, ext } => w.end64(*pos, ext.clone()),
            Rec::Locator { pos } => w.locator(*pos),
            Rec::End { pos, comment } => w.end(*pos, comment.clone()),
        }
    }
    let (layout, kept, kept_ends) = (w.layout, w.kept, w.kept_ends);
    // The layout must give the archive back with the bodies as they are: a check of everything
    // but aqr-flate, which is cheap (compared with the archive as it is made, not kept).
    let flate_len = deflated.iter().map(|b| b.0.len()).sum::<usize>() + derived.len();
    let mut check = aqr_common::out::Check::new(input);
    let stored_all = stored_all.into_bytes();
    let mut inputs = layout::Slices::new(&stored_all, &deflated, &kept);
    if layout::assemble_into(&layout, &mut inputs, input.len(), &mut check).is_err() || !check.same() {
        return None;
    }
    drop((deflated, stored_all));
    // (the inputs the first streams, the kinds' after them)
    let mut f = Formula::default();
    f.push("raw", Vec::new());
    f.push("raw", Vec::new());
    let layout = f.push("zip/layout", layout);
    // (the bytes kept but those that other methods' modules make, and the pieces they are cut in)
    let (kept, pieces) = kept_pieces(kept, &kept_ends, &rebuilt);
    let kept = f.push("zip/kept", kept);
    let flate = match lens.is_empty() {
        true => None,
        false => {
            let records = f.push("flate/record", records);
            let index = match aqr_flate::formula::index_before(&lens) {
                i if i.is_empty() => Node::Concat(Vec::new()),
                i => f.push("flate/index", i),
            };
            Some((records, index))
        }
    };
    let stored = stored.push(&mut f, 0, "zip");
    let flate = match flate {
        None => Node::Concat(Vec::new()),
        Some((records, index)) => {
            let data = data.push(&mut f, 1, "zip");
            let a = aqr_flate::formula::apply(opt.profile, data, records, index, flate_len as u64, Derived::ZipBefore)
                .ok()?;
            Node::Apply(Box::new(a))
        }
    };
    // the bodies of bzip2 and LZMA, each method's of one application, in the order of the entries
    let mut bz2 = Vec::new().into_iter();
    if !bz2_sizes.is_empty() {
        let raw = f.streams.len();
        f.push("raw", Vec::new());
        let data = bz2_data.push(&mut f, raw, "zip");
        let a = aqr_bz2::formula::apply_framed(aqr_bz2::Framing::Bzip2, &bz2_params, data, bz2_sizes.iter().sum());
        bz2 = outputs(&mut f, a, bz2_sizes).into_iter();
    }
    let mut lzma = Vec::new().into_iter();
    if !lzma_sizes.is_empty() {
        let raw = f.streams.len();
        f.push("raw", Vec::new());
        let data = lzma_data.push(&mut f, raw, "zip");
        let records = f.push("lzma/record", lzma_records);
        let index = f.push("lzma/index", aqr_lzma::module::index(&lzma_lens));
        let len = lzma_sizes.iter().sum();
        let a = Apply {
            module: aqr_lzma::formula::MODULE,
            resources: vec![],
            params: Vec::new(),
            inputs: vec![data, records, index],
            len,
            memory_limit: aqr_formula::NO_LIMIT,
            task_limits: Vec::new(),
        };
        lzma = outputs(&mut f, a, lzma_sizes).into_iter();
    }
    let pieces = pieces.into_iter().map(|p| match p {
        Piece::Kept(end) => Piece::Kept(end),
        Piece::Made(BZIP2) => Piece::Made(bz2.next().expect("a node for each body")),
        Piece::Made(_) => Piece::Made(lzma.next().expect("a node for each body")),
    });
    let kept = own_slices(kept, pieces);
    f.root = Node::apply(MODULE, Vec::new(), vec![stored, flate, layout, kept], input.len() as u64);
    Some(Encoded { formula: f, inflated })
}

/// A piece of `kept` (a gap, a body): kept, ending at this byte of the stream; or made by
/// another node (of [`Other`]'s method, then that node).
enum Piece<M> {
    Kept(usize),
    Made(M),
}

/// The bytes of `kept` (pieces ending at `ends`) but those of the bodies `rebuilt` (each its
/// piece, the bytes at its start kept, and its method), and its pieces in order: each of those
/// bodies the bytes at its start kept, then made.
fn kept_pieces(kept: Vec<u8>, ends: &[usize], rebuilt: &[(usize, usize, u16)]) -> (Vec<u8>, Vec<Piece<u16>>) {
    if rebuilt.is_empty() {
        return (kept, ends.iter().map(|&e| Piece::Kept(e)).collect());
    }
    let (mut rest, mut pieces, mut start) = (Vec::new(), Vec::new(), 0);
    let mut rebuilt = rebuilt.iter().peekable();
    for (k, &end) in ends.iter().enumerate() {
        match rebuilt.next_if(|r| r.0 == k) {
            Some(&(_, head, method)) => {
                rest.extend_from_slice(&kept[start..start + head]);
                if head > 0 {
                    pieces.push(Piece::Kept(rest.len()));
                }
                pieces.push(Piece::Made(method));
            }
            None => {
                rest.extend_from_slice(&kept[start..end]);
                pieces.push(Piece::Kept(rest.len()));
            }
        }
        start = end;
    }
    (rest, pieces)
}

/// `all`, a slice of a whole stream, as slices of the pieces kept of at least [`KEPT_OWN`]
/// bytes, those shorter one after another being one, and the nodes of the pieces made between
/// them.
fn own_slices(all: Node, pieces: impl IntoIterator<Item = Piece<Node>>) -> Node {
    let Node::Slice { stream, .. } = all else { return all };
    // (a slice of the stream, or a node made)
    let (mut parts, mut start, mut open) = (Vec::<std::result::Result<(usize, usize), Node>>::new(), 0, false);
    let mut made = false;
    let kept_own = KEPT_OWN.get();
    for p in pieces {
        let end = match p {
            Piece::Made(n) => {
                parts.push(Err(n));
                (open, made) = (false, true);
                continue;
            }
            Piece::Kept(end) => end,
        };
        let small = end - start < kept_own;
        match parts.last_mut() {
            Some(Ok(p)) if open && small => p.1 = end,
            _ if end == start => {}
            _ => parts.push(Ok((start, end))),
        }
        (open, start) = (small, end);
    }
    if !made && parts.len() <= 1 {
        return all;
    }
    let node = |p| match p {
        Ok((a, b)) => Node::slice(stream, a as u64, (b - a) as u64),
        Err(n) => n,
    };
    Node::Concat(parts.into_iter().map(node).collect())
}

/// How a body of another method than DEFLATE is rebuilt.
enum Other {
    /// bzip2 (as libbzip2 makes it): the stream's parameters, the data.
    Bzip2(aqr_bz2::module::StreamParams, Vec<u8>),
    /// LZMA: the data and the record of the stream after the body's header.
    Lzma(Vec<u8>, Vec<u8>),
}

impl Other {
    fn data(&self) -> &[u8] {
        match self {
            Other::Bzip2(_, d) | Other::Lzma(d, _) => d,
        }
    }
}

/// The bytes of an LZMA body's header: the LZMA SDK's version, the size of the properties (5)
/// and the properties (APPNOTE 5.8.8).
const LZMA_HEADER: usize = 9;

/// The LZMA body `body` of an entry of `flags` and `usize` bytes of data, rebuilt from its data
/// (with an end marker where bit 1 of the flags tells, else without), where it is all the stream.
fn take_lzma(body: &[u8], flags: u16, usize: u64, threads: usize) -> Option<Other> {
    let h = body.get(..LZMA_HEADER)?;
    if h[2..4] != [5, 0] {
        return None;
    }
    let props = aqr_lzma::lzma::Props::from_byte(h[4])?;
    let dict = u32::from_le_bytes(h[5..9].try_into().unwrap());
    let s = &body[LZMA_HEADER..];
    let known = (flags & 2 == 0).then_some(usize);
    let sp = aqr_lzma::recons::split(s, props, dict, known, usize::try_from(usize).ok()?, threads).ok()?;
    (sp.used == s.len() && sp.data.len() as u64 == usize).then_some(Other::Lzma(sp.data, sp.record))
}

/// The outputs of `a`, of `sizes` bytes.
fn outputs(f: &mut Formula, a: Apply, sizes: Vec<u64>) -> Vec<Node> {
    match sizes.len() {
        1 => vec![Node::Apply(Box::new(a))],
        _ => f.split(a, sizes),
    }
}

/// The output of `a`, an application of [`MODULE`] or of aqr-flate's, aqr-bz2's (`bz2-recons`)
/// or aqr-lzma's (`lzma-recons`), on `inputs`.
pub fn apply(a: &aqr_formula::Apply, inputs: &[&[u8]], threads: usize) -> Result<Vec<u8>> {
    let res: Vec<&[u8]> = a.resources.iter().map(|r| &r[..]).collect();
    match a.module {
        m if m == MODULE && res.is_empty() => decode(&a.params, inputs, a.len, threads),
        m if m == aqr_flate::formula::MODULE => aqr_flate::formula::decode(&a.params, &res, inputs, a.len, threads)
            .map_err(|_| crate::Error("DEFLATE stream not rebuilt")),
        m if m == aqr_bz2::formula::MODULE && res.is_empty() => {
            aqr_bz2::formula::decode(&a.params, inputs, a.len, threads)
                .map_err(|_| crate::Error("bzip2 stream not rebuilt"))
        }
        m if m == aqr_lzma::formula::MODULE && res.is_empty() => {
            aqr_lzma::formula::decode(&a.params, inputs, a.len, threads)
                .map_err(|_| crate::Error("LZMA stream not rebuilt"))
        }
        _ => Err(corrupt()),
    }
}
