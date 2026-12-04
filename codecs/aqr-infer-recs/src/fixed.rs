//! Tables of fixed-size records: a record size k found in windows of the file, grown into the
//! region the records hold.

use crate::fields::{self, Cost};
use crate::kt::{self, best_run};
use crate::{MIN_RECORDS, linspace};

/// Big tables: a window of WINDOW bytes for each WINDOW_EVERY of the file (MAX_WINDOWS at most,
/// one at least), records up to MAX_K.
const WINDOW_EVERY: usize = 1 << 19;
aqr_common::zopt! {
    /// The bytes of a window of big tables.
    static WINDOW: Opt<usize> = Opt::size("recs:window", 1 << 16, "bytes of a window to look for big tables in");
    /// The widest record.
    pub static MAX_K: Opt<usize> = Opt::value("recs:max-k", 256, "widest record of a fixed table, in bytes");
}
const MAX_WINDOWS: usize = 8;
/// Small tables: windows over the whole file, records up to FINE_K.
const FINE_WINDOW: usize = 1 << 12;
const FINE_K: usize = 64;
const MAX_FINE_WINDOWS: usize = 64;
/// How far a region grows from a small window.
const FINE_SPAN: usize = 1 << 18;
/// How far a region grows from a big window.
const SPAN: usize = 1 << 22;
aqr_common::zopt! {
    /// The most regions taken from the seeds.
    static MAX_REGIONS: Opt<usize> = Opt::value("recs:max-regions", 32, "most regions of fixed records taken in a file");
    /// The times a region is grown, its models refitted on the last.
    static ROUNDS: Opt<usize> = Opt::value("recs:rounds", 2, "times a region is grown, its models refitted on the last");
}
/// The record sizes of a window measured: those of the most equal bytes (and their divisors),
/// counted on its first quarter.
const SCAN_KS: usize = 8;

/// The best k of a window and its code length against k = 1, in bits per byte, and the
/// window's order-0 code length in bits per byte. The code length of the window under k
/// column models (one per position mod k) is summed byte by byte as the adaptive models code
/// them: the symbols' terms by their counts, undone afterwards, and the models' terms (which
/// depend only on how many bytes each column holds) at once.
///
/// Only a few k are so measured: those at which the window's bytes equal the bytes k before
/// most often (records repeat their constant and slowly changing bytes), and their divisors.
pub fn scan_window(a: &[u8], max_k: usize, counts: &mut Vec<u16>) -> (usize, f64, f64) {
    scan_window_max_h0(a, max_k, f64::INFINITY, counts)
}

pub fn scan_window_max_h0(a: &[u8], max_k: usize, max_h0: f64, counts: &mut Vec<u16>) -> (usize, f64, f64) {
    let t = kt::tables();
    let n = a.len();
    let top = max_k.min(n / MIN_RECORDS.get());
    let models = |k: usize| {
        // n % k columns of n / k + 1 bytes, the rest of n / k
        let (q, r) = (n / k, n % k);
        r as f64 * t.all_sum(q + 1) + (k - r) as f64 * t.all_sum(q)
    };
    let mut c0 = [0u32; 256];
    let mut base = models(1);
    for &b in a {
        base -= t.sym[c0[b as usize] as usize];
        c0[b as usize] += 1;
    }
    let h0 = base / n as f64;
    if h0 > max_h0 {
        return (1, 0.0, h0);
    }
    counts.resize(top.max(1) * 256, 0);
    let mut best = (base, 1);
    let q = &a[..(n / 4).max(2 * top + 1).min(n)];
    let mut by_eq: Vec<(usize, usize)> = (2..=top).map(|k| (equal_bytes(&q[k..], q), k)).collect();
    let cut = by_eq.len().min(SCAN_KS);
    if cut > 0 {
        by_eq.select_nth_unstable_by(cut - 1, |x, y| y.cmp(x));
    }
    let mut ks: Vec<usize> = by_eq[..cut].iter().flat_map(|&(_, k)| (2..=k).filter(move |d| k % d == 0)).collect();
    ks.sort_unstable();
    ks.dedup();
    for k in ks {
        let mut bits = models(k);
        for chunk in a.chunks(k) {
            for (col, &b) in chunk.iter().enumerate() {
                let c = &mut counts[col * 256 + b as usize];
                bits -= t.sym[*c as usize];
                *c += 1;
            }
        }
        if k * 256 <= n {
            counts[..k * 256].fill(0);
        } else {
            for chunk in a.chunks(k) {
                for (col, &b) in chunk.iter().enumerate() {
                    counts[col * 256 + b as usize] = 0;
                }
            }
        }
        if bits < best.0 {
            best = (bits, k);
        }
    }
    (best.1, (base - best.0) / n as f64, base / n as f64)
}

/// How many of the bytes of `a` are those of `b` at the same index (`b` as long at least):
/// 16 at a time, as vectors compare them.
fn equal_bytes(a: &[u8], b: &[u8]) -> usize {
    let b = &b[..a.len()];
    let (av, ar) = a.as_chunks::<16>();
    let (bv, br) = b.as_chunks::<16>();
    let mut n = 0;
    for (x, y) in av.iter().zip(bv) {
        n += x.iter().zip(y).map(|(x, y)| (x == y) as u8).sum::<u8>() as usize;
    }
    n + ar.iter().zip(br).filter(|(x, y)| x == y).count()
}

/// The columns `i % k` of positions i from `from` on, counted rather than divided.
fn columns(from: usize, k: usize) -> impl Iterator<Item = usize> {
    let mut c = from % k;
    std::iter::repeat_with(move || {
        let at = c;
        c += 1;
        if c == k {
            c = 0;
        }
        at
    })
}

/// The region of records of size k grown from the window [wo, wo + wlen): (start, end, gain
/// in bits). A maximum-sum run of each byte's log-ratio of the column models against the
/// order-0 model; the column models are refitted on the region found and the region grown
/// again, as a window alone misses values that drift along the file (counters, timestamps).
/// The region stays within `span` bytes of the window.
pub fn grow_region(data: &[u8], k: usize, wo: usize, wlen: usize, span: usize) -> (usize, usize, f64) {
    let base = wo.saturating_sub(span);
    let data = &data[base..(wo + wlen + span).min(data.len())];
    let wo = wo - base;
    let bg = kt::order0_log2(data);
    let (mut s, mut e, mut gain) = (wo, wo + wlen, 0.0);
    let mut counts = vec![0u32; k * 256];
    let mut llr = vec![0.0f64; k * 256];
    // the column of position i: (i - wo) mod k
    let phase = (k - wo % k) % k;
    for _ in 0..ROUNDS.get() {
        counts.fill(0);
        for (c, &b) in columns(s + phase, k).zip(&data[s..e]) {
            counts[c * 256 + b as usize] += 1;
        }
        for c in 0..k {
            let row = &counts[c * 256..c * 256 + 256];
            let lp = kt::column_log2(row, row.iter().sum::<u32>() as usize);
            for s in 0..256 {
                llr[c * 256 + s] = (lp[s] - bg[s]).max(kt::CLIP);
            }
        }
        let (ns, ne, g) = best_run(columns(phase, k).zip(data).map(|(c, &b)| llr[c * 256 + b as usize]));
        gain = g;
        if (ns, ne) == (s, e) {
            break;
        }
        (s, e) = (ns, ne);
    }
    (base + s, base + e, gain)
}

/// The region of records of size k starting at p (mod k) around the window seed, with each
/// record coded by fields: (start, end).
///
/// Order-0 columns cannot tell a sorted table from the bytes after it (offsets that rise
/// look like any other bytes), so the region they find can run on. Here the fields of the
/// window's records (deltas and xors) code each record against the record before, and a
/// record scores the code length of its bytes under the order-0 model of the file less that
/// of its fields' planes under column models, refitted on the region.
/// `bg` is the order-0 model of the file ([`kt::order0_log2`]).
pub fn grow_fields(
    data: &[u8],
    bg: &[f64; 256],
    k: usize,
    p: usize,
    seed: (usize, usize),
    span: usize,
) -> (usize, usize) {
    let (k_, p_) = (k as i64, p as i64);
    let floor = seed.0.saturating_sub(span) as i64;
    let lo = (p_ - (p_ - floor).div_euclid(k_) * k_) as usize;
    let hi = (seed.1 + span).min(data.len());
    if hi <= lo {
        return seed;
    }
    let nrec = (hi - lo) / k;
    let m = &data[lo..lo + nrec * k];
    let r0 = seed.0.saturating_sub(lo).div_ceil(k);
    let r1 = (seed.1.saturating_sub(lo) / k).min(nrec);
    if r1 < r0 + MIN_RECORDS.get() {
        return seed;
    }
    let (fl, _, _) = fields::split(&m[r0 * k..r1 * k], k, Cost::Kt, false);
    // the coded records, rows of k bytes: each field's planes in turn
    let planes = fields::encode(m, k, &fl);
    let mut t = vec![0u8; nrec * k];
    let mut col = 0;
    let mut at = 0;
    for f in &fl {
        for _ in 0..f.width {
            for i in 0..nrec {
                t[i * k + col] = planes[at + i];
            }
            at += nrec;
            col += 1;
        }
    }
    let (mut s, mut e) = (r0, r1);
    let mut counts = vec![0u32; k * 256];
    for _ in 0..3 {
        counts.fill(0);
        for r in t[s * k..e * k].chunks_exact(k) {
            for (c, &b) in r.iter().enumerate() {
                counts[c * 256 + b as usize] += 1;
            }
        }
        let lp = kt::column_log2(&counts, e - s);
        let scores = t.chunks_exact(k).zip(m.chunks_exact(k)).map(|(tr, mr)| {
            tr.iter()
                .zip(mr)
                .enumerate()
                .map(|(c, (&x, &y))| (lp[c * 256 + x as usize] - bg[y as usize]).max(kt::CLIP))
                .sum()
        });
        let (ns, ne, _) = best_run(scores);
        if (ns, ne) == (s, e) {
            break;
        }
        (s, e) = (ns, ne);
    }
    // the first record has no record before it: it is judged by the columns of the bytes
    if s > 0 {
        counts.fill(0);
        for r in m[s * k..e * k].chunks_exact(k) {
            for (c, &b) in r.iter().enumerate() {
                counts[c * 256 + b as usize] += 1;
            }
        }
        let lp = kt::column_log2(&counts, e - s);
        let r = &m[(s - 1) * k..s * k];
        if r.iter().enumerate().map(|(c, &b)| (lp[c * 256 + b as usize] - bg[b as usize]).max(kt::CLIP)).sum::<f64>()
            > 0.0
        {
            s -= 1;
        }
    }
    (lo + s * k, lo + e * k)
}

/// Where the records of a region start: its byte-wise edge, down to where records are aligned
/// (to the largest power of 2 up to 8 that divides k). A record's first bytes (zeros, say) may
/// fit the model of another column, so the edge may be off by a field; the fields of the
/// records stay whole in either phase (8-byte fields of a 24-byte record do in three), which
/// cost about the same.
fn phase(s: usize, k: usize) -> usize {
    let a = gcd(k, 8);
    s / a * a
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Regions of fixed-size records: (start, k, records), sorted, possibly overlapping (zstd
/// settles which to take).
///
/// Big windows (a few, k up to MAX_K) find big tables; small windows over the whole file (k
/// up to FINE_K) find small ones, each grown only within FINE_SPAN, and skipped where a region
/// of the same k already holds them. The same table found from several windows is one.
pub fn find(data: &[u8], threads: usize) -> Vec<(usize, usize, usize)> {
    struct Found {
        gain: f64,
        s: usize,
        e: usize,
        k: usize,
        wo: usize,
        wlen: usize,
    }
    let n = data.len();
    let wlen = WINDOW.get().min(n);
    let max_k = MAX_K.get();
    if wlen == 0 {
        return Vec::new();
    }
    // the windows: coarse, then fine
    let mut windows: Vec<(usize, usize, usize, usize)> = linspace(n - wlen, (n / WINDOW_EVERY).clamp(1, MAX_WINDOWS))
        .into_iter()
        .map(|wo| (wo, wlen, max_k, SPAN))
        .collect();
    if n >= 2 * FINE_WINDOW {
        windows.extend(
            linspace(n - FINE_WINDOW, MAX_FINE_WINDOWS.min(n / FINE_WINDOW))
                .into_iter()
                .map(|wo| (wo, FINE_WINDOW, FINE_K, FINE_SPAN)),
        );
    }
    // The windows scanned at once, on `threads`; then their regions grown, in order, but where a
    // region found from a window before covers it (of the same k): a batch of as many windows
    // as threads at a time, each window's region grown unless one found before the batch covers
    // it, then taken in order (one covered by another of the batch grown for nothing).
    let scanned = aqr_common::pool::par_map(windows.len(), threads, |i| {
        let (wo, wlen, max_k, _) = windows[i];
        let (k, gain, h0) = scan_window(&data[wo..wo + wlen], max_k, &mut Vec::new());
        (k != 1 && gain >= 0.05 && h0 <= 7.8).then_some(k)
    });
    let covered = |found: &[Found], wo: usize, wlen: usize, k: usize| {
        found.iter().any(|f| f.s <= wo && wo + wlen <= f.e && f.k == k)
    };
    let mut found: Vec<Found> = Vec::new();
    let todo: Vec<usize> = (0..windows.len()).filter(|&i| scanned[i].is_some()).collect();
    for batch in todo.chunks(threads.max(1)) {
        let batch: Vec<usize> = batch
            .iter()
            .copied()
            .filter(|&i| !covered(&found, windows[i].0, windows[i].1, scanned[i].unwrap()))
            .collect();
        let grown = aqr_common::pool::par_map(batch.len(), threads, |j| {
            let (wo, wlen, _, span) = windows[batch[j]];
            grow_region(data, scanned[batch[j]].unwrap(), wo, wlen, span)
        });
        for (&i, (s, e, gain)) in batch.iter().zip(grown) {
            let (wo, wlen, ..) = windows[i];
            let k = scanned[i].unwrap();
            if covered(&found, wo, wlen, k) {
                continue;
            }
            if (e - s) / k >= MIN_RECORDS.get() {
                found.push(Found { gain, s, e, k, wo, wlen });
            }
        }
    }
    found.sort_unstable_by(|a, b| {
        (b.gain, b.s, b.e, b.k, b.wo, b.wlen).partial_cmp(&(a.gain, a.s, a.e, a.k, a.wo, a.wlen)).unwrap()
    });
    let mut seeds: Vec<&Found> = Vec::new();
    for f in &found {
        let dup = seeds
            .iter()
            .any(|x| f.k == x.k && f.e.min(x.e) as i64 - f.s.max(x.s) as i64 > ((f.e - f.s).max(x.e - x.s) / 2) as i64);
        if !dup {
            seeds.push(f);
        }
    }
    let mut regions = Vec::new();
    let bg = kt::order0_log2(data);
    let seeds = &seeds[..seeds.len().min(MAX_REGIONS.get())];
    let spans = aqr_common::pool::par_map(seeds.len(), threads, |i| {
        let f = seeds[i];
        let s = if f.k <= FINE_K { phase(f.s, f.k) } else { f.s };
        let mut spans = vec![(s, f.e)];
        if f.k <= FINE_K {
            spans.push(grow_fields(data, &bg, f.k, s, (f.wo, f.wo + f.wlen), FINE_SPAN));
        }
        spans
    });
    for (f, spans) in seeds.iter().zip(spans) {
        for (s, e) in spans {
            if e > s && (e - s) / f.k >= MIN_RECORDS.get() {
                regions.push((s, f.k, (e - s) / f.k));
            }
        }
    }
    regions.sort_unstable();
    // regions of the same k over nearly the same bytes (one by its columns, the other by its
    // fields, or from two seeds) are one
    let mut kept: Vec<(usize, usize, usize)> = Vec::new();
    for r in regions {
        let (s, e) = (r.0, r.0 + r.1 * r.2);
        let same = kept.iter().any(|x| {
            let (xs, xe) = (x.0, x.0 + x.1 * x.2);
            x.1 == r.1 && 20 * e.min(xe).saturating_sub(s.max(xs)) >= 19 * (e - s).max(xe - xs)
        });
        if !same {
            kept.push(r);
        }
    }
    kept
}
