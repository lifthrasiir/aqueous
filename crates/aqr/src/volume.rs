//! Volumes (`-S SIZE!`; `docs/split-files-design.md`, "볼륨"): the archive made of files of
//! `SIZE` bytes at most, a standalone archive `NAME.000.aqr` followed by overlay archives
//! `NAME.001.aqo`, ..., each applied to the result of those before it (spec, "Continuing a
//! file": "a standalone archive followed by overlay archives").
//!
//! The inputs gathered are taken in the order of their entries, a file at a time (with its hard
//! links and forks, a unit), as many as a volume holds; the file where a volume is full is cut
//! there, where it may be (of no hard links nor forks), and continued in the volumes after it in
//! the append form, its parts but the last telling the bytes to come (`remaining-size`): the
//! bytes it had imported from the base (an external import of all of the file so far, its
//! SHA-512/256 and the XXH64 of the whole kept as the file is read, [`aqr_archive::Running`]),
//! followed by the next part, as it is in data blocks of its own (a part is not recompressed).
//!
//! How many bytes of the inputs a volume holds is not known before it is made: it is made of
//! as many as the last volume's ratio tells (of all of `SIZE` at first), and made again of fewer
//! where it is larger than `SIZE`, or of more where it is much smaller (a few times at most), the
//! largest of those made that fits kept. A unit that cannot be cut and makes a volume larger than
//! `SIZE` alone is an error.
//!
//! The first volume holds every entry but the files (the directories, links and others); the
//! others the directories on the way to their files, keeping their metadata, but for the last,
//! which gives every directory again with its metadata (as putting files in it changed them).

use std::ops::Range;

use aqr_archive::{Continued, Extra, Running};
use aqr_compress::Source as _;

use super::*;

/// The fewest bytes of a part of a file cut (but where that is what is left of it).
const PART_MIN: u64 = 64 << 10;

/// How many times a volume is made at most.
const TRIES: usize = 5;

/// What of the inputs is in a volume: a unit whole, or a part of a file.
#[derive(Clone)]
enum Piece {
    Whole(usize),
    /// Bytes `range` of the file of unit `.0` (from 0: its first part).
    Part(usize, Range<u64>),
}

/// The files of an inode (its entries), of their content and forks.
struct Unit {
    entries: Vec<usize>,
    contents: Vec<usize>,
    size: u64,
    /// Whether it may be cut: a file of a single entry and no forks.
    cut: bool,
}

/// The contents of a volume, of those of `g`: of content `.0`, its bytes `.1`, continuing a
/// file where `.2` tells.
struct Source<'g> {
    g: &'g Gathered,
    contents: Vec<(usize, Range<u64>, Option<Continued>)>,
}

impl aqr_compress::Source for Source<'_> {
    fn len(&self) -> usize {
        self.contents.len()
    }

    fn name(&self, c: usize) -> &[u8] {
        self.g.name(self.contents[c].0)
    }

    fn kind(&self, c: usize) -> aqr_formula::Kind {
        self.g.kind(self.contents[c].0)
    }

    fn size(&self, c: usize) -> u64 {
        let r = &self.contents[c].1;
        r.end - r.start
    }

    fn read(&self, c: usize) -> std::io::Result<Bytes> {
        let (k, r, _) = &self.contents[c];
        let d = self.g.read(*k)?;
        if r.start == 0 && r.end == d.len() as u64 {
            return Ok(d);
        }
        if r.end > d.len() as u64 {
            return Err(std::io::Error::other(format!(
                "{}: cut short while archived",
                self.g.contents[*k].0.display()
            )));
        }
        Ok(d.slice(r.start as usize..r.end as usize))
    }

    fn read_range(&self, c: usize, range: Range<u64>) -> std::io::Result<Vec<u8>> {
        let (k, r, _) = &self.contents[c];
        let end = (r.start + range.end).min(r.end);
        self.g.read_range(*k, (r.start + range.start).min(end)..end)
    }

    fn intact(&self, c: usize) -> std::io::Result<()> {
        self.g.intact(self.contents[c].0)
    }

    fn continued(&self, c: usize) -> Option<Continued> {
        self.contents[c].2.clone()
    }
}

/// The name of volume `n` of `out` (`NAME.aqr`, or `NAME.NNN.aqr` of the number of the first):
/// `NAME.NNN.aqr` for the first, `.aqo` for the others.
fn volume_name(out: &Path, n: usize) -> Result<(PathBuf, usize), String> {
    let name = os_bytes(out.file_name().ok_or_else(|| format!("{}: no file name", out.display()))?);
    let (stem, _) = decompress::stem(&name).ok_or_else(|| format!("{}: volumes are named .aqr", out.display()))?;
    // (numbered from that of the name given, where it is a volume's)
    let first = match name.len() - 4 > stem.len() {
        true => {
            std::str::from_utf8(&name[stem.len() + 1..name.len() - 4]).ok().and_then(|n| n.parse().ok()).unwrap_or(0)
        }
        false => 0,
    };
    let ext: &[u8] = if n == 0 { b".aqr" } else { b".aqo" };
    let named = [stem, format!(".{:03}", first + n).as_bytes(), ext].concat();
    Ok((out.with_file_name(os_from(&named)), first + n))
}

/// The units of `g`'s files, in the order of their entries (their first), and the entries that
/// are not files.
fn units(g: &Gathered) -> (Vec<Unit>, Vec<usize>) {
    let mut of: HashMap<usize, usize> = HashMap::new();
    let (mut units, mut others) = (Vec::<Unit>::new(), Vec::new());
    for (k, e) in g.tree.entries.iter().enumerate() {
        let EntryNode::File(c) = e.node else {
            others.push(k);
            continue;
        };
        let forks: Vec<usize> = e.extra.forks.iter().map(|f| f.1).collect();
        match of.get(&c) {
            Some(&u) => {
                let u = &mut units[u];
                u.entries.push(k);
                u.cut = false;
                for f in forks {
                    u.size += g.contents[f].2;
                    u.contents.push(f);
                }
            }
            None => {
                of.insert(c, units.len());
                let size = g.contents[c].2 + forks.iter().map(|&f| g.contents[f].2).sum::<u64>();
                let cut = forks.is_empty() && g.contents[c].2 > 0;
                units.push(Unit { entries: vec![k], contents: [vec![c], forks].concat(), size, cut });
            }
        }
    }
    (units, others)
}

use std::collections::HashMap;

/// Where the volumes have got to: the unit, and the bytes of its file given (of a file cut),
/// their hashes.
#[derive(Clone)]
struct At {
    unit: usize,
    part: Option<Running>,
}

/// The pieces of a volume of `budget` bytes of the inputs from `at` ([module](self)), and
/// where they end.
fn select(units: &[Unit], at: &At, budget: u64) -> (Vec<Piece>, usize, u64) {
    let mut left = budget;
    let mut pieces = Vec::new();
    let mut u = at.unit;
    // (a file cut, continued)
    if let Some(r) = &at.part {
        let size = units[u].size;
        let rest = size - r.len();
        if rest > left.max(PART_MIN) {
            let n = left.max(PART_MIN);
            return (vec![Piece::Part(u, r.len()..r.len() + n)], u, r.len() + n);
        }
        pieces.push(Piece::Part(u, r.len()..size));
        left = left.saturating_sub(rest);
        u += 1;
    }
    while u < units.len() {
        let unit = &units[u];
        if unit.size <= left {
            pieces.push(Piece::Whole(u));
            left -= unit.size;
            u += 1;
            continue;
        }
        if unit.cut && (left >= PART_MIN || pieces.is_empty()) {
            let n = left.max(PART_MIN).min(unit.size);
            if n < unit.size {
                pieces.push(Piece::Part(u, 0..n));
                return (pieces, u, n);
            }
        }
        if pieces.is_empty() {
            pieces.push(Piece::Whole(u));
            u += 1;
        }
        break;
    }
    (pieces, u, 0)
}

/// The volumes of `g` (gathered for archive `out`) of `limit` bytes at most ([module](self)),
/// compressed by `opt`: the paths removed with `--rm`.
pub(crate) fn write(
    a: &Args,
    mut g: Gathered,
    opt: &Options,
    out: &Path,
    limit: u64,
    force: bool,
    start: Instant,
) -> Result<Vec<Gone>, String> {
    let (units, others) = units(&g);
    let paths = append::paths(&g.tree);
    let total: u64 = units.iter().map(|u| u.size).sum();
    let mut at = At { unit: 0, part: None };
    // (bytes of the inputs to an archived one, of the last volume)
    let mut ratio = 1.0f64;
    let mut made: Vec<(PathBuf, u64)> = Vec::new();
    let mut read = 0u64;
    loop {
        let v = made.len();
        let (name, _) = volume_name(out, v)?;
        if !force && fs::symlink_metadata(&name).is_ok() {
            return Err(format!("{} exists (-f to overwrite)", name.display()));
        }
        let part = name.with_file_name(format!(
            ".{}.aqr-volume-{}",
            name.file_name().unwrap().to_string_lossy(),
            std::process::id()
        ));
        let mut budget = ((limit as f64 * ratio * 0.97) as u64).max(1);
        // (the largest made that fits: its size, pieces, where it ends, and the file kept)
        let mut best: Option<(u64, u64, At, PathBuf)> = None;
        // (the least made larger than the limit: of how many bytes of the inputs, and its size)
        let mut over: Option<(u64, u64)> = None;
        for t in 0..TRIES {
            let (pieces, end_unit, end_at) = select(&units, &at, budget);
            let raw: u64 = pieces
                .iter()
                .map(|p| match p {
                    Piece::Whole(u) => units[*u].size,
                    Piece::Part(_, r) => r.end - r.start,
                })
                .sum();
            if best.as_ref().is_some_and(|b| b.1 >= raw) || over.is_some_and(|o| o.0 <= raw) {
                break;
            }
            let last = end_unit >= units.len();
            let file = part.with_extension(format!("{t}"));
            let (tree, source, next) = volume(&g, &units, &others, &paths, &pieces, &at, v, last, end_at)?;
            let mut o = opt.clone();
            o.overlay = v > 0;
            let size = {
                let f = fs::File::create(&file).map_err(|e| format!("{}: {e}", file.display()))?;
                let mut w = std::io::BufWriter::with_capacity(8 << 20, f);
                let r = aqr_compress::compress_tree_into(
                    &tree,
                    &source,
                    &o,
                    &mut aqr_compress::Plain(&mut w),
                    None,
                    None,
                    &|_| {},
                );
                let r = r.and_then(|r| w.flush().map(|()| r));
                if let Err(e) = r {
                    let _ = fs::remove_file(&file);
                    return Err(format!("{}: {e}", name.display()));
                }
                fs::metadata(&file).map_err(|e| format!("{}: {e}", file.display()))?.len()
            };
            let next_at = At { unit: end_unit, part: next };
            if size <= limit {
                let before = best.replace((size, raw, next_at, file)).map(|(size, raw, _, old)| {
                    let _ = fs::remove_file(old);
                    (raw, size)
                });
                // (much smaller: made again of more, where there is more)
                if last || size as f64 >= limit as f64 * 0.9 {
                    break;
                }
                budget = next_budget((raw, size), before, over, limit);
            } else {
                let _ = fs::remove_file(&file);
                let one = pieces.len() == 1
                    && match &pieces[0] {
                        Piece::Whole(_) => true,
                        Piece::Part(_, r) => r.end - r.start <= PART_MIN,
                    };
                if one && best.is_none() {
                    return Err(format!(
                        "{}: {} archived alone, more than a volume (-S {}!)",
                        name.display(),
                        size_text(size),
                        size_text(limit)
                    ));
                }
                over = Some((raw, size));
                budget = match &best {
                    Some(b) => next_budget((b.1, b.0), None, over, limit),
                    None => ((raw as f64 * limit as f64 * 0.95 / size as f64) as u64).min(raw - 1).max(1),
                };
            }
        }
        let Some((size, raw, next, file)) = best else {
            return Err(format!("{}: no volume of {} bytes at most made", name.display(), limit));
        };
        fs::rename(&file, &name).map_err(|e| format!("{}: {e}", name.display()))?;
        if !a.quiet && a.verbose {
            eprintln!("{}: {} -> {}", name.display(), size_text(raw), size_text(size));
        }
        ratio = (raw.max(1) as f64 / size.max(1) as f64).clamp(0.01, 1000.0);
        read += raw;
        made.push((name, size));
        at = next;
        if at.unit >= units.len() {
            break;
        }
    }
    let archived: u64 = made.iter().map(|m| m.1).sum();
    let files = g.tree.entries.iter().filter(|e| matches!(e.node, EntryNode::File(_))).count();
    if !a.quiet {
        let (first, last) = (&made[0].0, &made[made.len() - 1].0);
        let shown = match made.len() {
            1 => first.display().to_string(),
            _ => format!("{} .. {}", first.display(), last.file_name().unwrap().to_string_lossy()),
        };
        summary(Path::new(&shown), files, total as usize, archived as usize, start);
        if let Ok((after, _)) = volume_name(out, made.len())
            && fs::symlink_metadata(&after).is_ok()
        {
            eprintln!("{}: a volume after the last, of another set", after.display());
        }
    }
    let _ = read;
    crate::report::set("volumes", || {
        made.iter().map(|(p, n)| serde_json::json!({"path": p.display().to_string(), "size": n})).collect()
    });
    end(Some(&made[0].0), files, total, archived, start);
    Ok(g.gone.take().unwrap_or_default())
}

/// How many bytes of the inputs to make a volume of next, of `limit` bytes at most: of those of
/// the largest volume made that fits (`fits`: of how many, and its size), and of the least made
/// larger (`over`), by their sizes, between the two; else by what the bytes added to the one made
/// before that (`before`) took; else as the volume that fits tells.
fn next_budget(fits: (u64, u64), before: Option<(u64, u64)>, over: Option<(u64, u64)>, limit: u64) -> u64 {
    let want = limit as f64 * 0.97;
    let (raw, size) = (fits.0 as f64, fits.1.max(1) as f64);
    if over.is_none()
        && let Some((b_raw, b_size)) = before
        && b_raw < fits.0
    {
        // (where the bytes added took next to nothing, all that is left)
        let marginal = fits.1.saturating_sub(b_size) as f64 / (fits.0 - b_raw) as f64;
        return match marginal < 1e-3 {
            true => u64::MAX / 2,
            false => (raw + (want - size).max(0.0) / marginal) as u64,
        };
    }
    match over {
        Some((o_raw, o_size)) if o_raw > fits.0 + 1 && o_size > fits.1 => {
            let at = raw + (o_raw as f64 - raw) * (want - size) / (o_size as f64 - size);
            (at as u64).clamp(fits.0 + 1, o_raw - 1)
        }
        Some((o_raw, _)) => fits.0.max(o_raw.min(fits.0 + 1) - 1),
        _ => (raw * want / size) as u64,
    }
}

fn size_text(n: u64) -> String {
    size(n as f64)
}

/// The tree and contents of volume `v` of `pieces` (from `at`; `last`: the last volume), and
/// the hashes of the file cut at its end where it is (`end_at` bytes of it).
#[allow(clippy::too_many_arguments)]
fn volume<'g>(
    g: &'g Gathered,
    units: &[Unit],
    others: &[usize],
    paths: &[Vec<Vec<u8>>],
    pieces: &[Piece],
    at: &At,
    v: usize,
    last: bool,
    end_at: u64,
) -> Result<(Tree, Source<'g>, Option<Running>), String> {
    let n = g.tree.entries.len();
    // the entries, of what each is: of its own (its metadata), or on the way (none)
    let mut own = vec![false; n];
    let mut on_way = vec![false; n];
    let mut contents: Vec<(usize, Range<u64>, Option<Continued>)> = Vec::new();
    let mut number: HashMap<usize, usize> = HashMap::new();
    let mut content_of = |c: usize, r: Range<u64>, k: Option<Continued>, contents: &mut Vec<_>| -> usize {
        *number.entry(c).or_insert_with(|| {
            contents.push((c, r, k));
            contents.len() - 1
        })
    };
    let mut files: HashMap<usize, (usize, Option<u64>)> = HashMap::new();
    let mut next = None;
    for p in pieces {
        match p {
            Piece::Whole(u) => {
                for &k in &units[*u].entries {
                    own[k] = true;
                }
            }
            Piece::Part(u, r) => {
                let k = units[*u].entries[0];
                let c = units[*u].contents[0];
                own[k] = true;
                let size = units[*u].size;
                let d = g.read(c).map_err(|e| e.to_string())?;
                if (d.len() as u64) < r.end {
                    return Err(format!("{}: cut short while archived", g.contents[c].0.display()));
                }
                let mut running = match r.start {
                    0 => Running::default(),
                    _ => at.part.clone().expect("a file continued"),
                };
                let continued = (r.start > 0).then(|| running.import(paths[k].clone()).external());
                running.update(&d[r.start as usize..r.end as usize]);
                let continued = continued.map(|import| Continued { import, sum: running.sum() });
                let new = content_of(c, r.clone(), continued, &mut contents);
                files.insert(k, (new, (r.end < size).then(|| size - r.end)));
                if r.end < size {
                    debug_assert_eq!(r.end, end_at);
                    next = Some(running);
                }
            }
        }
    }
    if v == 0 {
        others.iter().for_each(|&k| own[k] = true);
    }
    if last && v > 0 {
        for (k, e) in g.tree.entries.iter().enumerate() {
            if matches!(e.node, EntryNode::Dir) {
                own[k] = true;
            }
        }
    }
    for k in (0..n).rev() {
        if (own[k] || on_way[k])
            && let Some(p) = g.tree.entries[k].parent
        {
            on_way[p] = true;
        }
    }
    let mut at_new = vec![None; n];
    let mut entries = Vec::new();
    for (k, e) in g.tree.entries.iter().enumerate() {
        if !own[k] && !on_way[k] {
            continue;
        }
        // (a directory on the way given by the first volume, its metadata kept)
        let mut extra = match own[k] || v == 0 {
            true => e.extra.clone(),
            false => Extra::default(),
        };
        extra.forks.iter_mut().for_each(|f| f.1 = content_of(f.1, 0..g.contents[f.1].2, None, &mut contents));
        let node = match e.node {
            EntryNode::File(c) => match files.get(&k) {
                Some(&(new, remaining)) => {
                    extra.remaining_size = remaining;
                    EntryNode::File(new)
                }
                None => EntryNode::File(content_of(c, 0..g.contents[c].2, None, &mut contents)),
            },
            ref other => other.clone(),
        };
        at_new[k] = Some(entries.len());
        let parent = e.parent.map(|p| at_new[p].expect("a directory on the way"));
        entries.push(Entry { parent, name: e.name.clone(), node, extra });
    }
    let mut root = match v == 0 || last {
        true => g.tree.root.clone(),
        false => Extra::default(),
    };
    root.forks.iter_mut().for_each(|f| f.1 = content_of(f.1, 0..g.contents[f.1].2, None, &mut contents));
    Ok((Tree { root, entries }, Source { g, contents }, next))
}
