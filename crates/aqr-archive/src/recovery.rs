//! Recovery sets (spec, recovery.bs, "Recovery sets"): parity of a Reed–Solomon code over
//! GF(2^16) protecting a range of an archive's bytes, cut into slices of a grid aligned to the
//! start of its header magic; and index blocks of the slices' hashes, which tell the damaged ones.
//!
//! The code is the high-rate code of `reed-solomon-simd` (`rate::HighRateEncoder`), the data
//! shards of a group of `m` (the parity shards rounded up to a power of two) at the points `m(g+1)`
//! on: parity is made as the range is written ([`Encoder`]), a group at a time through the
//! crate's engine (an IFFT of each group summed, an FFT of the sum), in `2·m·S` bytes of memory
//! however long the range; the tests hold it to the crate's encoder and to the spec's formula.
//! Erased shards are restored by the crate's decoder ([`restore`]).

use std::ops::Range;

use aqr_common::varint;
use reed_solomon_simd::engine::{DefaultEngine, Engine, ShardsRefMut};
use reed_solomon_simd::rate::{HighRateDecoder, RateDecoder};
use xxhash_rust::xxh64::{Xxh64, xxh64};

use super::HEADER_MAGIC;

pub const RECOVERY_MAGIC: [u8; 8] = [0x69, 0x0a, 0xd1, 0x79, 0xcd, 0x15, 0x7a, 0xb6];
pub const OVERLAY_RECOVERY_MAGIC: [u8; 8] = [0x45, 0xe7, 0x34, 0x55, 0xea, 0xf2, 0xe1, 0x0d];

/// The block types of a parity block (of a size field of 2 and 4 bytes) and of an index block (of
/// 1, 2 and 4 bytes; spec, R24).
const PARITY: [u64; 2] = [0xc1, 0xc2];
const INDEX: [u64; 3] = [0xc4, 0xc5, 0xc6];

/// The least and the most `lg_slice_size` (spec, R26).
pub const LG_SLICE: Range<u8> = 12..28;

/// The points of the field: data shards and the group of the parity shards (spec, R36).
pub const POINTS: usize = 1 << 16;

/// Bytes of a chunk of the chunk checksums (spec, "chunk checksums").
const SUMMED: usize = 256;

/// The parameters of a recovery set, which tell it apart (spec, R32), and its parity shards
/// entirely: its range (offsets in the archive from its header magic, where the slice grid has
/// its origin), its slice size and its count of parity shards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Set {
    pub start: u64,
    pub len: u64,
    pub lg_slice: u8,
    pub parity: usize,
}

impl Set {
    pub fn end(&self) -> u64 {
        self.start + self.len
    }

    /// The slice size.
    pub fn slice(&self) -> usize {
        1 << self.lg_slice
    }

    /// The first slice of the range.
    fn first(&self) -> u64 {
        self.start >> self.lg_slice
    }

    /// The data shards (spec, R35).
    pub fn shards(&self) -> usize {
        (self.end().div_ceil(self.slice() as u64) - self.first()) as usize
    }

    /// The data shards in a group: the parity shards rounded up to a power of two.
    pub fn group(&self) -> usize {
        self.parity.max(1).next_power_of_two()
    }

    /// Of data shard `i`, its bytes within the range: where they are in the archive, and where
    /// in the shard.
    pub fn within(&self, i: usize) -> (Range<u64>, usize) {
        let s = self.slice() as u64;
        let from = (self.first() + i as u64) * s;
        let (a, b) = (from.max(self.start), (from + s).min(self.end()));
        (a..b, (a - from) as usize)
    }

    /// Whether the set is as the spec requires of its parameters (R25, R26, R36).
    fn holds(&self) -> bool {
        self.len >= 1
            && LG_SLICE.contains(&self.lg_slice)
            && (self.parity == 0 || self.shards() + self.group() <= POINTS)
    }
}

/// The engine of the crate, its working shards of 64-byte units.
fn engine() -> DefaultEngine {
    DefaultEngine::new()
}

/// The parity shards of a set, summed group by group as its data shards come: each group taken
/// to the coefficients of its polynomial (an IFFT at its points) and added; their sum taken to
/// its values at the points of the parity shards (an FFT) as it ends.
struct Groups {
    m: usize,
    units: usize,
    /// The group being filled, and the sum.
    group: Vec<[u8; 64]>,
    sum: Vec<[u8; 64]>,
    /// The groups summed, and the shards of the one being filled.
    done: usize,
    filled: usize,
    engine: DefaultEngine,
}

impl Groups {
    fn new(m: usize, slice: usize) -> Groups {
        let units = slice / 64;
        Groups {
            m,
            units,
            group: vec![[0; 64]; m * units],
            sum: vec![[0; 64]; m * units],
            done: 0,
            filled: 0,
            engine: engine(),
        }
    }

    /// The bytes of the shard being filled.
    fn shard(&mut self) -> &mut [u8] {
        self.group[self.filled * self.units..(self.filled + 1) * self.units].as_flattened_mut()
    }

    /// Takes the shard filled.
    fn next(&mut self) {
        self.filled += 1;
        if self.filled == self.m {
            self.add();
        }
    }

    /// Adds the group (its shards not filled zero).
    fn add(&mut self) {
        self.group[self.filled * self.units..].fill([0; 64]);
        let mut g = ShardsRefMut::new(self.m, self.units, &mut self.group);
        self.engine.ifft(&mut g, 0, self.m, self.m, (self.done + 1) * self.m);
        for (s, d) in self.sum.iter_mut().zip(&self.group) {
            s.iter_mut().zip(d).for_each(|(s, d)| *s ^= d);
        }
        (self.done, self.filled) = (self.done + 1, 0);
    }

    /// The first `p` parity shards.
    fn finish(mut self, p: usize) -> Vec<Vec<u8>> {
        if self.filled > 0 {
            self.add();
        }
        let mut s = ShardsRefMut::new(self.m, self.units, &mut self.sum);
        self.engine.fft(&mut s, 0, self.m, self.m, 0);
        (0..p).map(|j| self.sum[j * self.units..(j + 1) * self.units].as_flattened().to_vec()).collect()
    }
}

/// The parity shards and the hashes of the data shards of a range as its bytes are written
/// ([`Encoder::write`]), of a slice size and a count of parity shards given; ended where its
/// bytes are ([`Encoder::finish`]), at most as many as its shards take ([`Encoder::room`]).
pub struct Encoder {
    start: u64,
    lg_slice: u8,
    parity: usize,
    /// Bytes of the range written.
    len: u64,
    groups: Option<Groups>,
    hashes: Vec<u64>,
    hash: Xxh64,
}

impl Encoder {
    /// A range from `start` (from the archive's header magic) of slices of `2^lg_slice` bytes and
    /// `parity` parity shards (none: an index alone).
    pub fn new(start: u64, lg_slice: u8, parity: usize) -> Encoder {
        assert!(LG_SLICE.contains(&lg_slice));
        let set = Set { start, len: 1, lg_slice, parity };
        let mut groups = (parity > 0).then(|| Groups::new(set.group(), set.slice()));
        // (the bytes of the first shard before the range: zeros)
        if let Some(g) = &mut groups {
            g.shard().fill(0);
        }
        Encoder { start, lg_slice, parity, len: 0, groups, hashes: Vec::new(), hash: Xxh64::new(0) }
    }

    fn set(&self) -> Set {
        Set { start: self.start, len: self.len, lg_slice: self.lg_slice, parity: self.parity }
    }

    /// Bytes of the range written.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The data shards of the range written.
    pub fn shards(&self) -> usize {
        self.set().shards()
    }

    /// The bytes that the range may take more (its data shards and its group within the points).
    pub fn room(&self) -> u64 {
        let s = 1u64 << self.lg_slice;
        let first = self.start >> self.lg_slice;
        let most = (POINTS - if self.parity == 0 { 0 } else { self.set().group() }) as u64;
        ((first + most) * s).saturating_sub(self.start + self.len)
    }

    /// Takes `d`, the next bytes of the range (as many as [`Encoder::room`] at most).
    pub fn write(&mut self, mut d: &[u8]) {
        assert!(d.len() as u64 <= self.room(), "a range past its data shards");
        let s = 1usize << self.lg_slice;
        while !d.is_empty() {
            let at = ((self.start + self.len) % s as u64) as usize;
            let n = (s - at).min(d.len());
            self.hash.update(&d[..n]);
            if let Some(g) = &mut self.groups {
                g.shard()[at..at + n].copy_from_slice(&d[..n]);
            }
            self.len += n as u64;
            d = &d[n..];
            if at + n == s {
                self.next();
            }
        }
    }

    /// Takes the shard filled: its hash, and in its group.
    fn next(&mut self) {
        self.hashes.push(std::mem::replace(&mut self.hash, Xxh64::new(0)).digest());
        if let Some(g) = &mut self.groups {
            g.next();
            g.shard().fill(0);
        }
    }

    /// The set of the range written (of a byte at least), its first `parity` parity shards and the
    /// hashes of its data shards.
    pub fn finish(mut self, parity: usize) -> (Set, Vec<Vec<u8>>, Vec<u64>) {
        assert!(self.len > 0 && parity <= self.parity);
        if !(self.start + self.len).is_multiple_of(1 << self.lg_slice) {
            // (the last shard's bytes after the range, zeros as they are)
            self.next();
        }
        let set = self.set();
        let shards = self.groups.take().map_or(Vec::new(), |g| g.finish(parity));
        (set, shards, self.hashes)
    }
}

/// The first `p` parity shards of set `set` whose data shards `d` gives, each of its slice size
/// with the bytes outside the range zero.
pub fn parity_of(set: &Set, d: &dyn Fn(usize) -> Vec<u8>, p: usize) -> Vec<Vec<u8>> {
    let mut g = Groups::new(set.group(), set.slice());
    for i in 0..set.shards() {
        g.shard().copy_from_slice(&d(i));
        g.next();
    }
    g.finish(p)
}

/// The data shards of set `set` that are `erased`, restored from the others (`d`, each of its
/// slice size, the bytes outside the range zero) and parity shards `q` (by index), where exactly
/// one choice of them agrees with all of `q` and the `hashes` where given (spec, R69): none where
/// more are erased than `q` has, or where no choice does.
pub fn restore(
    set: &Set,
    erased: &[usize],
    d: &dyn Fn(usize) -> Vec<u8>,
    q: &[(usize, &[u8])],
    hashes: Option<&[u64]>,
) -> Option<Vec<(usize, Vec<u8>)>> {
    let (n, s) = (set.shards(), set.slice());
    if erased.is_empty() || erased.len() > q.len() || set.parity == 0 {
        return None;
    }
    let mut dec = HighRateDecoder::new(n, set.parity, s, engine(), None).ok()?;
    for i in (0..n).filter(|i| !erased.contains(i)) {
        dec.add_original_shard(i, d(i)).ok()?;
    }
    // (as many parity shards as erased data shards; the others checked after)
    for &(j, shard) in &q[..erased.len()] {
        dec.add_recovery_shard(j, shard).ok()?;
    }
    let got = dec.decode().ok()?;
    let mut restored = Vec::with_capacity(erased.len());
    for &i in erased {
        let mut shard = got.restored_original(i)?.to_vec();
        let (within, at) = set.within(i);
        let w = (within.end - within.start) as usize;
        // (the bytes outside the range zero, its hash as told)
        if shard[..at].iter().chain(&shard[at + w..]).any(|&b| b != 0)
            || hashes.is_some_and(|h| h.get(i) != Some(&xxh64(&shard[at..at + w], 0)))
        {
            return None;
        }
        shard.truncate(s);
        restored.push((i, shard));
    }
    drop(got);
    // (all of `q` as the shards then are)
    let with = |i: usize| restored.iter().find(|r| r.0 == i).map_or_else(|| d(i), |r| r.1.clone());
    let most = q.iter().map(|&(j, _)| j + 1).max().unwrap_or(0);
    let parity = parity_of(set, &with, most);
    q.iter().all(|&(j, shard)| parity[j] == shard).then_some(restored)
}

/// Appends the chunk checksums of `d` (spec): the XXH64 of each [`SUMMED`] bytes, seeded with its
/// index.
fn chunk_sums(out: &mut Vec<u8>, d: &[u8]) {
    for (i, c) in d.chunks(SUMMED).enumerate() {
        out.extend_from_slice(&xxh64(c, i as u64).to_le_bytes());
    }
}

/// What a recovery block holds: parity shard `j`, or the hashes of the data shards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holds {
    Parity(usize),
    Index,
}

/// Appends the recovery block of set `set` holding `holds` (its shard or hashes the `body`), to
/// start at `at` in an archive starting at `archive_start` (after its header magic), an overlay
/// archive's where `overlay`.
pub fn block(out: &mut Vec<u8>, set: &Set, holds: &Holds, body: &[u8], at: u64, archive_start: u64, overlay: bool) {
    let mut head = Vec::new();
    head.extend_from_slice(if overlay { &OVERLAY_RECOVERY_MAGIC } else { &RECOVERY_MAGIC });
    varint::put(&mut head, at - archive_start);
    varint::put(&mut head, at - set.start);
    varint::put(&mut head, set.len);
    head.push(set.lg_slice);
    varint::put(&mut head, set.parity as u64);
    if let Holds::Parity(j) = holds {
        varint::put(&mut head, *j as u64);
    }
    let n = (head.len() + 8 + body.len() + 8 * body.len().div_ceil(SUMMED)) as u64;
    let types: &[u64] = if matches!(holds, Holds::Parity(_)) { &PARITY } else { &INDEX };
    let ty = *types.iter().find(|&&t| n < 1 << (8 << (t % 4))).expect("a recovery block within 4 GiB");
    let start = out.len();
    varint::put(out, ty);
    out.extend_from_slice(&n.to_le_bytes()[..1 << (ty % 4)]);
    out.extend_from_slice(&head);
    let sum = xxh64(&out[start..], 0);
    out.extend_from_slice(&sum.to_le_bytes());
    out.extend_from_slice(body);
    chunk_sums(out, body);
    if (out.len() - start) % 2 == 1 {
        out.push(0);
    }
}

/// The bytes of the hashes of an index block.
pub fn index_body(hashes: &[u64]) -> Vec<u8> {
    hashes.iter().flat_map(|h| h.to_le_bytes()).collect()
}

/// An intact recovery block of an archive (spec, "intact").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where it starts and ends (before its padding), and where it tells the archive starts
    /// (after its header magic).
    pub at: usize,
    pub end: usize,
    pub archive_start: usize,
    /// Its set: its range as offsets from the start of the archive's header magic (the origin of
    /// the slice grid), `archive_start - 6`.
    pub set: Set,
    pub holds: Holds,
    /// Where its shard or hashes are.
    pub body: Range<usize>,
    pub overlay: bool,
}

impl Found {
    /// The hashes of an index block.
    pub fn hashes(&self, a: &[u8]) -> Vec<u64> {
        a[self.body.clone()].chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()
    }
}

/// Whether blocks of type `ty` are recovery blocks.
pub fn is_recovery(ty: u64) -> bool {
    PARITY.contains(&ty) || INDEX.contains(&ty)
}

/// The recovery block in archive `a` starting at `at`, of type `ty` and data `data` (a range of
/// `a`), if intact; the archive starting at `start` (after its header magic) where known. Its
/// range may lie past the end of `a`.
pub fn recovery_at(a: &[u8], at: usize, ty: u64, data: Range<usize>, start: Option<usize>) -> Option<Found> {
    let parity = PARITY.contains(&ty);
    if !parity && !INDEX.contains(&ty) {
        return None;
    }
    let d = &a[data.clone()];
    let overlay = match d.get(..8)? {
        m if m == RECOVERY_MAGIC => false,
        m if m == OVERLAY_RECOVERY_MAGIC => true,
        _ => return None,
    };
    let mut p = 8;
    let mut leb = || varint::get(d, &mut p).ok();
    let (archive_offset, range_offset, len) = (leb()?, leb()?, leb()?);
    let lg_slice = *d.get(p)?;
    p += 1;
    let count = usize::try_from(varint::get(d, &mut p).ok()?).ok()?;
    let j = match parity {
        true => Some(usize::try_from(varint::get(d, &mut p).ok()?).ok()?),
        false => None,
    };
    let sum = u64::from_le_bytes(d.get(p..p + 8)?.try_into().unwrap());
    if !crate::sum_holds(xxh64(&a[at..data.start + p], 0), sum) {
        return None;
    }
    p += 8;
    let archive_start = at.checked_sub(usize::try_from(archive_offset).ok()?)?;
    if start.is_some_and(|s| s != archive_start) || archive_start < HEADER_MAGIC.len() {
        return None;
    }
    // (R31: the block after its range; R30: the range within the archive, as far as `a` tells)
    let range_start = (at as u64).checked_sub(range_offset)?;
    if range_offset < len || range_start < archive_start as u64 {
        return None;
    }
    let origin = (archive_start - HEADER_MAGIC.len()) as u64;
    let set = Set { start: range_start - origin, len, lg_slice, parity: count };
    if !set.holds() || (parity && count == 0) || j.is_some_and(|j| j >= count) {
        return None;
    }
    let m = match parity {
        true => set.slice(),
        false => 8 * set.shards(),
    };
    let body = data.start + p..data.start + p + m;
    let sums = d.get(p + m..)?;
    if sums.len() != 8 * m.div_ceil(SUMMED) {
        return None;
    }
    for (i, (c, s)) in a[body.clone()].chunks(SUMMED).zip(sums.chunks(8)).enumerate() {
        if !crate::sum_holds(xxh64(c, i as u64), u64::from_le_bytes(s.try_into().unwrap())) {
            return None;
        }
    }
    let holds = j.map_or(Holds::Index, Holds::Parity);
    Some(Found { at, end: data.end, archive_start, set, holds, body, overlay })
}

/// The intact recovery blocks of `a` found by their magic, the archive starting at `start` (after
/// its header magic) where known, in the order of where they start.
pub fn scan(a: &[u8], start: Option<usize>) -> Vec<Found> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(i) = a[from..].windows(8).position(|w| w == RECOVERY_MAGIC || w == OVERLAY_RECOVERY_MAGIC) {
        let m = from + i;
        from = m + 1;
        // the size field before it of each width, the type of 2 bytes before that
        for width in [1, 2, 4] {
            let Some(at) = m.checked_sub(width + 2) else { continue };
            let mut p = at;
            let Ok(ty) = varint::get(a, &mut p) else { continue };
            if p != m - width || 1 << (ty % 4) != width {
                continue;
            }
            let size = u64::from_le_bytes(std::array::from_fn(|i| if i < width { a[p + i] } else { 0 }));
            let Some(end) = usize::try_from(size).ok().and_then(|n| m.checked_add(n)).filter(|&e| e <= a.len()) else {
                continue;
            };
            found.extend(recovery_at(a, at, ty, m..end, start));
        }
    }
    found
}

/// What [`recover`] did of an archive's recovery sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovered {
    /// The sets taken (not ignored as overlapping one before), the data shards found erased,
    /// and those of them restored.
    pub sets: usize,
    pub erased: usize,
    pub restored: usize,
}

/// The bytes of an archive restored ([`recover`]), and the ranges of them left untrusted.
pub type Restored = (Vec<u8>, Vec<Range<usize>>);

/// Archive `a` (from its header magic) restored from its recovery sets (spec, "restore from a
/// recovery set"), the intact recovery blocks `found` of it (those of an archive starting where
/// it does), its bytes `untrusted` (sorted, apart): the bytes, and those left untrusted, where any
/// was restored; and what was done. The sets are taken in the order of decreasing ends (of the
/// same end, the greatest start first), one overlapping a set taken before ignored (R62, R92); a
/// data shard is erased where a byte of it is untrusted or past the end of `a`, or its hash is
/// not the first index block's (R67); restored as [`restore`] does from the first parity block
/// of each parity shard (R68, R69), the archive made longer where a range runs past its end.
pub fn recover(a: &[u8], found: &[Found], untrusted: &[Range<usize>]) -> (Option<Restored>, Recovered) {
    let mut sets: Vec<(Set, usize)> = Vec::new();
    for f in found {
        if !sets.contains(&(f.set, f.archive_start)) {
            sets.push((f.set, f.archive_start));
        }
    }
    sets.sort_by_key(|(s, _)| (std::cmp::Reverse(s.end()), std::cmp::Reverse(s.start)));
    let mut done = Recovered::default();
    let mut taken: Vec<Range<u64>> = Vec::new();
    let mut b: Option<Vec<u8>> = None;
    let mut untrusted = untrusted.to_vec();
    for (set, archive_start) in sets {
        let origin = (archive_start - HEADER_MAGIC.len()) as u64;
        let range = origin + set.start..origin + set.end();
        if taken.iter().any(|t| t.start < range.end && range.start < t.end) {
            continue;
        }
        taken.push(range.clone());
        done.sets += 1;
        if set.parity == 0 {
            continue;
        }
        let ours = |f: &&Found| f.set == set && f.archive_start == archive_start;
        // (the blocks found intact in `a`: their bytes as they are there)
        let hashes = found.iter().filter(ours).find(|f| f.holds == Holds::Index).map(|f| f.hashes(a));
        let cur = b.as_deref().unwrap_or(a);
        // (the data shards: each of the slice size, the bytes outside the range zero)
        let shard = |cur: &[u8], i: usize| {
            let (within, at) = set.within(i);
            let mut d = vec![0u8; set.slice()];
            let (x, y) = ((origin + within.start) as usize, (origin + within.end) as usize);
            let have = y.min(cur.len()).max(x);
            d[at..at + have - x].copy_from_slice(&cur[x..have]);
            d
        };
        let erased: Vec<usize> = (0..set.shards())
            .filter(|&i| {
                let (within, at) = set.within(i);
                let r = (origin + within.start) as usize..(origin + within.end) as usize;
                r.end > cur.len()
                    || untrusted.iter().any(|u| u.start < r.end && r.start < u.end)
                    || hashes.as_ref().is_some_and(|h| {
                        let w = r.len();
                        h.get(i) != Some(&xxh64(&shard(cur, i)[at..at + w], 0))
                    })
            })
            .collect();
        if erased.is_empty() {
            continue;
        }
        done.erased += erased.len();
        let mut q: Vec<(usize, &[u8])> = Vec::new();
        for f in found.iter().filter(ours) {
            if let Holds::Parity(j) = f.holds
                && !q.iter().any(|x| x.0 == j)
            {
                q.push((j, &a[f.body.clone()]));
            }
        }
        let Some(got) = restore(&set, &erased, &|i| shard(cur, i), &q, hashes.as_deref()) else { continue };
        let v = b.get_or_insert_with(|| a.to_vec());
        if v.len() < range.end as usize {
            v.resize(range.end as usize, 0);
        }
        for (i, d) in got {
            let (within, at) = set.within(i);
            let r = (origin + within.start) as usize..(origin + within.end) as usize;
            v[r.clone()].copy_from_slice(&d[at..at + r.len()]);
            untrusted = untrusted
                .into_iter()
                .flat_map(|u| [u.start..u.end.min(r.start), u.start.max(r.end)..u.end])
                .filter(|u| !u.is_empty())
                .collect();
            done.restored += 1;
        }
    }
    (b.map(|b| (b, untrusted)), done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reed_solomon_simd::rate::{HighRateEncoder, RateEncoder};

    /// GF(2^16) of the spec (R41): products of polynomials modulo x^16 + x^5 + x^3 + x^2 + 1, a
    /// symbol denoting the sum of the Cantor basis' elements of its bits.
    struct Field {
        /// By symbol, its element; by element, its symbol.
        element: Vec<u16>,
        symbol: Vec<u16>,
    }

    const BASIS: [u16; 16] = [
        0x0001, 0xacca, 0x3c0e, 0x163e, 0xc582, 0xed2e, 0x914c, 0x4012, 0x6c98, 0x10d8, 0x6a72, 0xb900, 0xfdb8, 0xfb34,
        0xff38, 0x991e,
    ];

    impl Field {
        fn new() -> Field {
            let mut element = vec![0u16; 1 << 16];
            let mut symbol = vec![0u16; 1 << 16];
            for (v, el) in element.iter_mut().enumerate() {
                let e = (0..16).filter(|b| v >> b & 1 == 1).fold(0, |e, b| e ^ BASIS[b]);
                *el = e;
                symbol[e as usize] = v as u16;
            }
            Field { element, symbol }
        }

        fn mul(a: u16, b: u16) -> u16 {
            let mut r = 0u32;
            for i in 0..16 {
                if b >> i & 1 == 1 {
                    r ^= (a as u32) << i;
                }
            }
            for i in (16..32).rev() {
                if r >> i & 1 == 1 {
                    r ^= 0x1002d << (i - 16);
                }
            }
            r as u16
        }

        fn inv(a: u16) -> u16 {
            // (a^(2^16 - 2))
            let (mut r, mut x, mut e) = (1u16, a, 0xfffeu32);
            while e > 0 {
                if e & 1 == 1 {
                    r = Field::mul(r, x);
                }
                x = Field::mul(x, x);
                e >>= 1;
            }
            r
        }
    }

    /// Symbol `c` of shard `s` (R40), and setting it.
    fn sym(s: &[u8], c: usize) -> u16 {
        let at = 64 * (c / 32) + c % 32;
        s[at] as u16 | (s[at + 32] as u16) << 8
    }

    fn set_sym(s: &mut [u8], c: usize, v: u16) {
        let at = 64 * (c / 32) + c % 32;
        (s[at], s[at + 32]) = (v as u8, (v >> 8) as u8);
    }

    /// The parity shards of the spec's formula (R42, by Lagrange interpolation in each group).
    fn reference(d: &[Vec<u8>], p: usize, slice: usize) -> Vec<Vec<u8>> {
        let f = Field::new();
        let m = p.next_power_of_two();
        let w = |k: usize| f.element[k];
        let mut out = vec![vec![0u8; slice]; p];
        for (j, shard) in out.iter_mut().enumerate() {
            // (the weight of each data shard)
            let weights: Vec<u16> = (0..d.len())
                .map(|i| {
                    let g = i / m;
                    let me = m + i;
                    let (mut num, mut den) = (1u16, 1u16);
                    for r in 0..m {
                        let k = (g + 1) * m + r;
                        if k != me {
                            num = Field::mul(num, w(j) ^ w(k));
                            den = Field::mul(den, w(me) ^ w(k));
                        }
                    }
                    Field::mul(num, Field::inv(den))
                })
                .collect();
            for c in 0..slice / 2 {
                let v = d.iter().zip(&weights).fold(0, |v, (s, &x)| v ^ Field::mul(w(sym(s, c) as usize), x));
                set_sym(shard, c, f.symbol[v as usize]);
            }
        }
        out
    }

    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    /// The parity shards made as a range is written are the crate's high-rate encoder's of its
    /// data shards, and (where few enough to compute) the spec's formula's; of ranges starting
    /// and ending within slices, the bytes outside them zero, of every count of groups.
    #[test]
    fn parity_as_specified() {
        let lg = 12;
        let s = 1usize << lg;
        for (start, len, p) in [
            (6u64, 5 * 4096 - 100, 3usize),
            (4096 * 3 + 17, 8 * 4096, 4),
            (0, 3 * 4096, 5),
            (100, 70 * 4096, 20),
            (6, 2000, 1),
        ] {
            let bytes = noise(len as usize, start + len);
            let mut e = Encoder::new(start, lg, p);
            for c in bytes.chunks(1000) {
                e.write(c);
            }
            let (set, parity, hashes) = e.finish(p);
            assert_eq!((set.start, set.len), (start, len));
            let n = set.shards();
            let shards: Vec<Vec<u8>> = (0..n)
                .map(|i| {
                    let mut d = vec![0u8; s];
                    let (within, at) = set.within(i);
                    let w = (within.end - within.start) as usize;
                    let from = (within.start - start) as usize;
                    d[at..at + w].copy_from_slice(&bytes[from..from + w]);
                    assert_eq!(hashes[i], xxh64(&d[at..at + w], 0));
                    d
                })
                .collect();
            let mut enc = HighRateEncoder::new(n, p, s, DefaultEngine::new(), None).unwrap();
            shards.iter().for_each(|d| enc.add_original_shard(d).unwrap());
            let theirs: Vec<Vec<u8>> = enc.encode().unwrap().recovery_iter().map(|r| r.to_vec()).collect();
            assert!(parity == theirs, "{start} {len} {p}");
            if n * p <= 40 {
                assert!(parity == reference(&shards, p, s), "{start} {len} {p}");
            }
            assert!(parity_of(&set, &|i| shards[i].clone(), p) == parity);
        }
    }

    /// Erased data shards are restored from as many parity shards, where the others and the
    /// hashes agree; not where fewer parity shards are left, nor where one of them disagrees.
    #[test]
    fn restored() {
        let (start, len, p) = (6u64, 30 * 4096 + 5, 4);
        let bytes = noise(len as usize, 7);
        let mut e = Encoder::new(start, 12, p);
        e.write(&bytes);
        let (set, parity, hashes) = e.finish(p);
        let shard = |i: usize| {
            let mut d = vec![0u8; set.slice()];
            let (within, at) = set.within(i);
            let from = (within.start - start) as usize;
            d[at..at + (within.end - within.start) as usize]
                .copy_from_slice(&bytes[from..from + (within.end - within.start) as usize]);
            d
        };
        let damaged = |i: usize| if [0, 5, 30].contains(&i) { vec![0xaa; set.slice()] } else { shard(i) };
        let q: Vec<(usize, &[u8])> = parity.iter().enumerate().map(|(j, s)| (j, &s[..])).collect();
        let got = restore(&set, &[0, 5, 30], &damaged, &q, Some(&hashes)).unwrap();
        assert!(got.iter().all(|(i, d)| *d == shard(*i)));
        // (of two parity shards: too few)
        assert!(restore(&set, &[0, 5, 30], &damaged, &q[..2], Some(&hashes)).is_none());
        // (a parity shard not agreeing)
        let mut bad = parity[3].clone();
        bad[9] ^= 1;
        let q2: Vec<(usize, &[u8])> = vec![(0, &parity[0]), (1, &parity[1]), (2, &parity[2]), (3, &bad)];
        assert!(restore(&set, &[0, 5, 30], &damaged, &q2, Some(&hashes)).is_none());
        // (without hashes, as well; and not where a shard not taken as erased is damaged)
        let one = |i: usize| if i == 5 { vec![0xaa; set.slice()] } else { shard(i) };
        assert!(restore(&set, &[5], &one, &q, None).unwrap()[0].1 == shard(5));
        assert!(restore(&set, &[5], &damaged, &q, None).is_none());
    }

    /// A recovery block written is found intact where it is, by its type and by its magic, and
    /// not where a byte of it changes.
    #[test]
    fn blocks_found() {
        let set = Set { start: 6, len: 3 * 4096, lg_slice: 12, parity: 2 };
        let mut a = HEADER_MAGIC.to_vec();
        a.resize(6 + 3 * 4096 + 10, 0x11);
        let at = a.len();
        block(&mut a, &set, &Holds::Parity(1), &noise(4096, 1), at as u64, 6, false);
        let at2 = a.len();
        block(&mut a, &set, &Holds::Index, &index_body(&[1, 2, 3, 4]), at2 as u64, 6, false);
        let found = scan(&a, Some(6));
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].at, found[0].set, found[0].holds.clone()), (at, set, Holds::Parity(1)));
        assert_eq!((found[1].at, found[1].hashes(&a)), (at2, vec![1, 2, 3, 4]));
        for k in [at + 3, at + 40, at + 3000, at2 + 20] {
            let mut b = a.clone();
            b[k] ^= 1;
            assert_eq!(scan(&b, Some(6)).len(), 1, "{k}");
        }
    }
}
