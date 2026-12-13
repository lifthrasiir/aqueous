//! Document frequencies of short strings, for the registered dictionary "text-latin"
//! (docs/shorthand-dictionaries.md, scripts/text-dict/).
//!
//! Reads documents (records of a u32 LE length and the bytes, from `sources.py`), each standing
//! for an independent source, from one or more inputs (groups, e.g. web pages and code), and
//! writes every string of at most `--max-atoms` atoms and `--max-len` bytes found in at least
//! `--min` documents in all, as TSV: that number `df`, the number of atoms, the numbers of each
//! group joined by commas, the string escaped (`\\`, `\t`, `\n`, `\r`, `\xHH` for other control
//! bytes and invalid UTF-8). Sorted by df, then by the string.
//!
//! An atom is a maximal run of word bytes (ASCII alphanumerics, `_`, and every byte 80 or above,
//! so that a UTF-8 letter is never cut), a maximal run of spaces, or any other byte alone.
//! Strings are counted level by level, as in Apriori: one of k atoms only where both of its
//! k - 1 atoms long prefix and suffix are frequent; at each level a count-min sketch (one row,
//! an overestimate) first passes over the documents, and only strings it lets through are
//! counted exactly. A string is counted once per document.
//!
//! Usage: text-dict-count INPUT[,INPUT...] OUTPUT [--min 50] [--max-atoms 12] [--max-len 48]

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// A hasher passing on the u64 it is given: the keys are hashes already.
#[derive(Default)]
struct Id(u64);

impl Hasher for Id {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!()
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}

type Map<V> = HashMap<u64, V, BuildHasherDefault<Id>>;
type Set = HashSet<u64, BuildHasherDefault<Id>>;

fn hash(b: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut h = (b.len() as u64).wrapping_mul(K);
    let mut chunks = b.chunks_exact(8);
    for c in &mut chunks {
        h = (h.rotate_left(23) ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(K);
    }
    let mut last = [0u8; 8];
    last[..chunks.remainder().len()].copy_from_slice(chunks.remainder());
    h = (h.rotate_left(23) ^ u64::from_le_bytes(last)).wrapping_mul(K);
    h ^ (h >> 29)
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// The offsets where the atoms of `d` begin, and its length.
fn atoms(d: &[u8], out: &mut Vec<u32>) {
    out.clear();
    let mut i = 0;
    while i < d.len() {
        out.push(i as u32);
        let b = d[i];
        i += 1;
        if word(b) {
            while i < d.len() && word(d[i]) {
                i += 1;
            }
        } else if b == b' ' {
            while i < d.len() && d[i] == b' ' {
                i += 1;
            }
        }
    }
    out.push(d.len() as u32);
}

const GROUPS: usize = 4;

struct Docs {
    /// The input as it is, lengths and all.
    data: Vec<u8>,
    /// Each document's range in `data`, and its group (the input it is of).
    ranges: Vec<(usize, usize, usize)>,
    groups: usize,
}

impl Docs {
    fn read(paths: &str) -> Docs {
        let (mut data, mut ranges) = (vec![], vec![]);
        let paths: Vec<&str> = paths.split(',').collect();
        assert!(paths.len() <= GROUPS, "at most {GROUPS} inputs");
        for (g, path) in paths.iter().enumerate() {
            let base = data.len();
            data.extend_from_slice(&std::fs::read(path).expect("reading an input"));
            let mut at = base;
            while at < data.len() {
                let n = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
                ranges.push((at + 4, at + 4 + n, g));
                at += 4 + n;
            }
        }
        Docs { data, ranges, groups: paths.len() }
    }

    fn len(&self) -> usize {
        self.ranges.len()
    }

    fn get(&self, i: usize) -> &[u8] {
        &self.data[self.ranges[i].0..self.ranges[i].1]
    }
}

struct Params {
    min: u32,
    max_len: usize,
}

/// A frequent string: its document frequency in each group, and where one of it is in `Docs::data`.
struct Found {
    hash: u64,
    df: [u32; GROUPS],
    at: usize,
    len: usize,
}

/// The frequent strings of `k` atoms, whose prefixes and suffixes of `k - 1` atoms are in `prev`
/// (any for one atom).
fn level(docs: &Docs, k: usize, prev: &Set, p: &Params, threads: usize) -> Vec<Found> {
    const BITS: u32 = 28;
    let sketch: Vec<AtomicU32> = (0..1usize << BITS).map(|_| AtomicU32::new(0)).collect();
    let slot = |h: u64| (h >> (64 - BITS)) as usize;
    // Calls `g(hash, start, end)` once for each distinct candidate of k atoms of document `d`.
    let walk = |d: usize, bounds: &mut Vec<u32>, seen: &mut Set, g: &mut dyn FnMut(u64, usize, usize)| {
        let doc = docs.get(d);
        atoms(doc, bounds);
        seen.clear();
        let n = bounds.len() - 1;
        for i in 0..n.saturating_sub(k - 1) {
            let (s, e) = (bounds[i] as usize, bounds[i + k] as usize);
            if e - s > p.max_len {
                continue;
            }
            if k > 1 {
                let pre = hash(&doc[s..bounds[i + k - 1] as usize]);
                let suf = hash(&doc[bounds[i + 1] as usize..e]);
                if !prev.contains(&pre) || !prev.contains(&suf) {
                    continue;
                }
            }
            let h = hash(&doc[s..e]);
            if seen.insert(h) {
                g(h, s, e);
            }
        }
    };
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let (mut bounds, mut seen) = (vec![], Set::default());
                loop {
                    let b = next.fetch_add(256, Ordering::Relaxed);
                    if b >= docs.len() {
                        break;
                    }
                    for d in b..(b + 256).min(docs.len()) {
                        walk(d, &mut bounds, &mut seen, &mut |h, _, _| {
                            sketch[slot(h)].fetch_add(1, Ordering::Relaxed);
                        });
                    }
                }
            });
        }
    });
    next.store(0, Ordering::Relaxed);
    let maps: Vec<Map<([u32; GROUPS], usize, usize)>> = std::thread::scope(|scope| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let (mut bounds, mut seen) = (vec![], Set::default());
                    let mut map = Map::<([u32; GROUPS], usize, usize)>::default();
                    loop {
                        let b = next.fetch_add(256, Ordering::Relaxed);
                        if b >= docs.len() {
                            break;
                        }
                        for d in b..(b + 256).min(docs.len()) {
                            walk(d, &mut bounds, &mut seen, &mut |h, s, e| {
                                if sketch[slot(h)].load(Ordering::Relaxed) >= p.min {
                                    let (start, _, g) = docs.ranges[d];
                                    map.entry(h).or_insert(([0; GROUPS], start + s, e - s)).0[g] += 1;
                                }
                            });
                        }
                    }
                    map
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut all = Map::<([u32; GROUPS], usize, usize)>::default();
    for m in maps {
        for (h, (n, at, len)) in m {
            let e = &mut all.entry(h).or_insert(([0; GROUPS], at, len)).0;
            for g in 0..GROUPS {
                e[g] += n[g];
            }
        }
    }
    all.into_iter()
        .filter(|(_, v)| v.0.iter().sum::<u32>() >= p.min)
        .map(|(hash, (df, at, len))| Found { hash, df, at, len })
        .collect()
}

fn escape(b: &[u8], out: &mut Vec<u8>) {
    let s = String::from_utf8_lossy(b);
    let valid = matches!(s, std::borrow::Cow::Borrowed(_));
    for &c in b {
        match c {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            c if c < 0x20 || c == 0x7F || (c >= 0x80 && !valid) => write!(out, "\\x{c:02x}").unwrap(),
            c => out.push(c),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let opt = |name: &str, default: usize| {
        args.iter().position(|a| a == name).map_or(default, |i| args[i + 1].parse().expect(name))
    };
    let p = Params { min: opt("--min", 50) as u32, max_len: opt("--max-len", 48) };
    let max_atoms = opt("--max-atoms", 12);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let t0 = std::time::Instant::now();
    let docs = Docs::read(&args[1]);
    let mut per = vec![0usize; docs.groups];
    for r in &docs.ranges {
        per[r.2] += 1;
    }
    eprintln!("documents {per:?}, {} bytes, {:.1} s", docs.data.len() - 4 * docs.len(), t0.elapsed().as_secs_f64());
    let mut rows = vec![];
    let mut prev = Set::default();
    for k in 1..=max_atoms {
        let found = level(&docs, k, &prev, &p, threads);
        eprintln!("{k} atoms: {} frequent, {:.1} s", found.len(), t0.elapsed().as_secs_f64());
        if found.is_empty() {
            break;
        }
        prev = found.iter().map(|f| f.hash).collect();
        rows.extend(found.into_iter().map(|f| (f.df.iter().sum::<u32>(), k, f)));
    }
    let bytes = |f: &Found| &docs.data[f.at..f.at + f.len];
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| bytes(&a.2).cmp(bytes(&b.2))));
    let mut w = BufWriter::new(std::fs::File::create(&args[2]).expect("creating the output"));
    let mut line = vec![];
    for (n, k, f) in rows {
        line.clear();
        write!(line, "{n}\t{k}\t").unwrap();
        for g in 0..docs.groups {
            write!(line, "{}{}", if g > 0 { "," } else { "" }, f.df[g]).unwrap();
        }
        line.push(b'\t');
        escape(bytes(&f), &mut line);
        line.push(b'\n');
        w.write_all(&line).unwrap();
    }
}
