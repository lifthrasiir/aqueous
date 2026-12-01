//! Records: parsing them, and coding them by columns.
//!
//! A group (the records of one b-tree) is coded into its own streams: per record a code in
//! `rec` (0: raw payload, 1: predicted from a table, see `index`; n + 2: n columns), the
//! rowids of a table (deltas) or the ranks of predicted index entries (deltas against the
//! previous one plus one) in `rowid`, raw payloads in `rawpay`, and per column a tag per
//! value, integers, reals, text/blob lengths and bytes. A group decodes on its own (or with
//! its table), before any page is rebuilt.

use crate::index::{Keys, ROWID};
use crate::varint::{Rd, get_sqlite, put_sqlite, put_sv, put_uv, sqlite_len, uv_len, zz};
use crate::{Result, corrupt};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use xxhash_rust::xxh3::xxh3_64;

/// The streams of a group: record, rowid, rawpay, tag, int, real, len, bytes.
pub const GROUP_STREAMS: usize = 8;

/// Integer content size by serial type 0..=9.
pub const INT_SIZE: [usize; 10] = [0, 1, 2, 3, 4, 6, 8, 8, 0, 0];

/// The serial type SQLite picks for an integer.
#[inline]
pub fn canon_st(v: i64, fmt4: bool) -> u64 {
    if fmt4 && (v == 0 || v == 1) {
        return 8 + v as u64;
    }
    let u = if v < 0 { !v } else { v } as u64;
    if u <= 0x7f {
        1
    } else if u <= 0x7fff {
        2
    } else if u <= 0x7f_ffff {
        3
    } else if u <= 0x7fff_ffff {
        4
    } else if u <= 0x7fff_ffff_ffff {
        5
    } else {
        6
    }
}

#[inline]
pub fn st_size(st: u64) -> usize {
    if st >= 12 { ((st - 12) / 2) as usize } else { INT_SIZE[st as usize] }
}

#[inline]
pub fn is_int(st: u64) -> bool {
    matches!(st, 1..=6 | 8 | 9)
}

/// Header length of a record whose serial types take `s` bytes.
#[inline]
pub fn header_len(s: u64) -> u64 {
    let k = sqlite_len(s + 1) as u64;
    if sqlite_len(s + k) as u64 != k { s + k + 1 } else { s + k }
}

/// Value of an integer column (serial type 1-6, 8, 9) whose content is `b`.
#[inline]
pub fn int_value(st: u64, b: &[u8]) -> i64 {
    match st {
        8 => 0,
        9 => 1,
        _ => {
            let mut v = (b[0] as i8) as i64;
            for &x in &b[1..] {
                v = (v << 8) | x as i64;
            }
            v
        }
    }
}

/// Parses a record as SQLite would write it: minimal varints, the header length it picks,
/// contents that add up to the payload. `cols` receives (serial type, content offset) per
/// column.
pub fn parse(pay: &[u8], cols: &mut Vec<(u64, u32)>) -> bool {
    cols.clear();
    let Some((hl, n)) = get_sqlite(pay) else { return false };
    if n != sqlite_len(hl) || hl > pay.len() as u64 {
        return false;
    }
    let hl = hl as usize;
    let mut q = n;
    let mut b = hl;
    while q < hl {
        let Some((st, n)) = get_sqlite(&pay[q..hl]) else { return false };
        if n != sqlite_len(st) || st == 10 || st == 11 || st > u32::MAX as u64 {
            return false;
        }
        q += n;
        cols.push((st, b as u32));
        b += st_size(st);
        if b > pay.len() {
            return false;
        }
    }
    hl >= n && header_len((hl - n) as u64) == hl as u64 && b == pay.len()
}

/// Appends the index entry SQLite builds from row `r` of a table: its indexed columns
/// (`keys` has them), then the rowid.
pub fn predict(keys: &Keys, r: usize, fmt4: bool, out: &mut Vec<u8>) {
    let rowid = keys.rowids[r];
    let rst = canon_st(rowid, fmt4);
    let m = keys.map.len();
    let st_of = |j: usize| if keys.map[j] == ROWID { rst } else { keys.value(r, j).0 };
    let mut s = sqlite_len(rst) as u64;
    for j in 0..m {
        s += sqlite_len(st_of(j)) as u64;
    }
    let mut vb = [0u8; 9];
    let n = put_sqlite(&mut vb, header_len(s));
    out.extend_from_slice(&vb[..n]);
    for j in 0..m {
        let n = put_sqlite(&mut vb, st_of(j));
        out.extend_from_slice(&vb[..n]);
    }
    let n = put_sqlite(&mut vb, rst);
    out.extend_from_slice(&vb[..n]);
    let rb = rowid.to_be_bytes();
    for j in 0..m {
        if keys.map[j] == ROWID {
            out.extend_from_slice(&rb[8 - INT_SIZE[rst as usize]..]);
        } else {
            out.extend_from_slice(keys.value(r, j).1);
        }
    }
    out.extend_from_slice(&rb[8 - INT_SIZE[rst as usize]..]);
}

// Value tags.
const T_NULL: u8 = 0;
const T_INT: u8 = 1;
const T_REAL: u8 = 2;
pub(crate) const T_TEXT: u8 = 3;
pub(crate) const T_BLOB: u8 = 4;
/// A real that is a float exactly (4 bytes in `real`).
const T_F32: u8 = 5;
/// Text or blob equal to an earlier one of the column (its id in `len`).
pub(crate) const T_TEXT_REP: u8 = 6;
pub(crate) const T_BLOB_REP: u8 = 7;
/// 16 + serial type: an integer with a serial type SQLite would not pick.
const T_ODD_INT: u8 = 16;
/// 32 + e: a real that is m / 10^e (m in the integers).
const T_DEC: u8 = 32;
const MAX_E: usize = 22;

const P10I: [i64; 19] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
];

const P10: [f64; MAX_E + 1] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20,
    1e21, 1e22,
];

/// A real as m / 10^e with the smallest e, if there is one (m below 2^53, so the division
/// is exact up to its one rounding).
#[inline]
fn decimal(bits: u64) -> Option<(i64, u8)> {
    let v = f64::from_bits(bits);
    if !v.is_finite() {
        return None;
    }
    for (e, &p) in P10.iter().enumerate() {
        let m = (v * p).round();
        if m.abs() >= 9007199254740992.0 {
            return None;
        }
        // Checked as the decoder computes it (an integer m loses the sign of -0.0).
        if ((m as i64) as f64 / p).to_bits() == bits {
            return Some((m as i64, e as u8));
        }
    }
    None
}

// Record codes.
pub(crate) const R_RAW: u64 = 0;
const R_REF: u64 = 1;
const R_COLS: u64 = 2;

#[derive(Default)]
pub struct ColEnc {
    pub tag: Vec<u8>,
    /// The integers (zigzag LEB128, as they are): smaller than i64 until coded.
    pub ints: Vec<u8>,
    pub nints: usize,
    /// The integers against the one before each in its record (the previous column's,
    /// unscaled), coded as they come.
    hres: Vec<u8>,
    /// The decimal exponent of each (0 for integers; empty until the first decimal): a
    /// column's decimals and integers are scaled to its largest exponent, so that deltas
    /// compare like with like.
    iexp: Vec<u8>,
    pub real: Vec<u8>,
    pub len: Vec<u8>,
    pub bytes: Vec<u8>,
    /// Distinct text/blob values so far: hash -> id, and (offset in `bytes`, length).
    seen: HashMap<u64, u32, BuildHasherDefault<IdHasher>>,
    distinct: Vec<(u32, u32)>,
}

/// For keys that are hashes already.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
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

/// Text and blob values this long or longer that appeared before in their column are
/// coded as the id of the earlier value.
pub(crate) const MIN_REP: usize = 2;

#[derive(Default)]
pub struct GroupEnc {
    pub rec: Vec<u8>,
    pub rowid: Vec<u8>,
    pub rawpay: Vec<u8>,
    pub cols: Vec<ColEnc>,
    prev_rowid: i64,
    prev_rank: i64,
}

impl GroupEnc {
    pub fn rowid(&mut self, r: i64) {
        put_sv(&mut self.rowid, r.wrapping_sub(self.prev_rowid));
        self.prev_rowid = r;
    }

    /// A record predicted from the row at `rank` in the table's index order.
    pub fn reference(&mut self, rank: i64) {
        put_uv(&mut self.rec, R_REF);
        put_sv(&mut self.rowid, rank - (self.prev_rank + 1));
        self.prev_rank = rank;
    }

    /// Codes a record by columns, or as raw payload if it is not one SQLite would write.
    pub fn record(&mut self, pay: &[u8], fmt4: bool, cols: &mut Vec<(u64, u32)>) {
        if !parse(pay, cols) {
            put_uv(&mut self.rec, R_RAW);
            put_uv(&mut self.rec, pay.len() as u64);
            self.rawpay.extend_from_slice(pay);
            return;
        }
        put_uv(&mut self.rec, cols.len() as u64 + R_COLS);
        if self.cols.len() < cols.len() {
            self.cols.resize_with(cols.len(), Default::default);
        }
        let mut last = 0i64;
        for (c, &(st, off)) in self.cols.iter_mut().zip(cols.iter()) {
            let b = &pay[off as usize..off as usize + st_size(st)];
            match st {
                0 => c.tag.push(T_NULL),
                7 => {
                    let bits = u64::from_be_bytes(b.try_into().unwrap());
                    let f = f64::from_bits(bits) as f32;
                    if let Some((m, e)) = decimal(bits) {
                        c.tag.push(T_DEC + e);
                        put_sv(&mut c.ints, m);
                        c.nints += 1;
                        if c.iexp.is_empty() {
                            c.iexp.resize(c.nints - 1, 0);
                        }
                        c.iexp.push(e);
                        put_sv(&mut c.hres, m.wrapping_sub(last));
                        last = m;
                    } else if !f.is_nan() && (f as f64).to_bits() == bits {
                        // (NaN payloads need not survive the decoder's f32 -> f64 in Wasm.)
                        c.tag.push(T_F32);
                        c.real.extend_from_slice(&f.to_bits().to_be_bytes());
                    } else {
                        c.tag.push(T_REAL);
                        c.real.extend_from_slice(b);
                    }
                }
                1..=9 => {
                    let v = int_value(st, b);
                    c.tag.push(if canon_st(v, fmt4) == st { T_INT } else { T_ODD_INT + st as u8 });
                    put_sv(&mut c.ints, v);
                    c.nints += 1;
                    if !c.iexp.is_empty() {
                        c.iexp.push(0);
                    }
                    put_sv(&mut c.hres, v.wrapping_sub(last));
                    last = v;
                }
                _ => {
                    let text = st & 1 == 1;
                    if b.len() >= MIN_REP && b.len() <= u32::MAX as usize {
                        let h = xxh3_64(b);
                        match c.seen.get(&h) {
                            Some(&id)
                                if {
                                    let (o, l) = c.distinct[id as usize];
                                    &c.bytes[o as usize..(o + l) as usize] == b
                                } =>
                            {
                                c.tag.push(if text { T_TEXT_REP } else { T_BLOB_REP });
                                put_uv(&mut c.len, (c.distinct.len() - 1 - id as usize) as u64);
                                continue;
                            }
                            _ => {
                                c.seen.insert(h, c.distinct.len() as u32);
                                c.distinct.push((c.bytes.len() as u32, b.len() as u32));
                            }
                        }
                    }
                    c.tag.push(if text { T_TEXT } else { T_BLOB });
                    put_uv(&mut c.len, b.len() as u64);
                    c.bytes.extend_from_slice(b);
                }
            }
        }
    }

    /// Per-column statistics (research aid).
    pub fn stats(&self) -> String {
        let mut o = format!("refs={}", self.rec.iter().filter(|&&c| c == R_REF as u8).count());
        for (j, c) in self.cols.iter().enumerate() {
            let mut h = [0usize; 32];
            for &t in &c.tag {
                h[t as usize & 31] += 1;
            }
            o += &format!(
                " | c{j} n{} i{} r{} t{} b{} int={} real={} len={} bytes={}",
                h[0],
                h[1] + h[17..26].iter().sum::<usize>(),
                h[2],
                h[3],
                h[4],
                c.nints * 8,
                c.real.len(),
                c.len.len(),
                c.bytes.len()
            );
        }
        o
    }

    /// Hands the group's streams over as pieces (moved, not copied), and writes its
    /// directory entry.
    pub fn finish(self, dir: &mut Vec<u8>, s: &mut [Vec<Vec<u8>>; GROUP_STREAMS]) {
        let [rec, rowid, rawpay, tag, int, real, len, bytes] = s;
        let give = |to: &mut Vec<Vec<u8>>, v: Vec<u8>| {
            if !v.is_empty() {
                to.push(v);
            }
        };
        put_uv(dir, self.rec.len() as u64);
        put_uv(dir, self.rowid.len() as u64);
        put_uv(dir, self.rawpay.len() as u64);
        put_uv(dir, self.cols.len() as u64);
        give(rec, self.rec);
        give(rowid, self.rowid);
        give(rawpay, self.rawpay);
        for c in self.cols {
            // The integers with their exponents, decoded as needed (not held as i64s).
            let each = |f: &mut dyn FnMut(i64, u8)| {
                let mut r = Rd::new(&c.ints);
                for k in 0..c.nints {
                    f(r.sv().unwrap(), c.iexp.get(k).copied().unwrap_or(0));
                }
            };
            // Scale to the largest exponent if nothing overflows.
            let top = c.iexp.iter().copied().max().unwrap_or(0);
            let scale = |v: i64, e: u8| P10I.get((top - e) as usize).and_then(|&p| v.checked_mul(p));
            let mut fits = top > 0;
            if fits {
                each(&mut |v, e| fits &= scale(v, e).is_some());
            }
            // Integers as they are or against the column's previous one (scaled or not), or
            // against the previous integer of the record: whichever takes the fewest bytes
            // (the cost is the coded length).
            let cost = |scaled: bool| {
                let mut cost = [0usize; 2];
                let mut prev = 0i64;
                each(&mut |v, e| {
                    let v = if scaled { scale(v, e).unwrap() } else { v };
                    cost[0] += uv_len(zz(v));
                    cost[1] += uv_len(zz(v.wrapping_sub(prev)));
                    prev = v;
                });
                (0..2).map(|m| (cost[m], m)).min().unwrap()
            };
            let mut best = cost(false);
            let mut scaled = false;
            if fits {
                let k = cost(true);
                if k.0 < best.0 {
                    best = k;
                    scaled = true;
                }
            }
            if c.hres.len() < best.0 {
                best = (c.hres.len(), 2);
                scaled = false;
            }
            let mode = best.1;
            put_uv(dir, c.tag.len() as u64);
            put_uv(dir, mode as u64 + 3 * if scaled { top as u64 + 1 } else { 0 });
            put_uv(dir, best.0 as u64);
            let ints = if mode == 2 {
                c.hres
            } else {
                let mut out = Vec::with_capacity(best.0);
                let mut prev = 0i64;
                each(&mut |v, e| {
                    let v = if scaled { scale(v, e).unwrap() } else { v };
                    put_sv(&mut out, v.wrapping_sub([0, prev][mode]));
                    prev = v;
                });
                out
            };
            give(int, ints);
            put_uv(dir, c.real.len() as u64);
            put_uv(dir, c.len.len() as u64);
            put_uv(dir, c.bytes.len() as u64);
            give(tag, c.tag);
            give(real, c.real);
            give(len, c.len);
            give(bytes, c.bytes);
        }
    }
}

#[derive(Clone)]
pub struct ColDec<'a> {
    tag: Rd<'a>,
    int: Rd<'a>,
    mode: u8,
    /// The column's largest decimal exponent if scaled, else 0.
    scale: u8,
    prev: i64,
    real: Rd<'a>,
    len: Rd<'a>,
    bytes: Rd<'a>,
    distinct: Vec<(u32, u32)>,
}

/// The records of codes of records `rec` (read on a copy).
fn count_records(mut rec: Rd) -> Result<usize> {
    let mut n = 0;
    while !rec.at_end() {
        if rec.uv()? == R_RAW {
            rec.usize()?;
        }
        n += 1;
    }
    Ok(n)
}

/// The values a column's decoder keeps to repeat, as its tags and lengths tell (read on copies):
/// a text or blob of [`MIN_REP`] bytes or more each. (Over the bytes, the tags but those of texts
/// and blobs passed by: a pass over every value.)
fn distinct_of(tag: Rd, len: Rd) -> usize {
    let (d, mut at) = (len.d, len.p);
    // (the next length, or None past the end)
    let mut next = || -> Option<u64> {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let &b = d.get(at)?;
            at += 1;
            v |= ((b & 0x7f) as u64).checked_shl(shift).unwrap_or(0);
            if b < 0x80 {
                return Some(v);
            }
            shift += 7;
        }
    };
    let mut n = 0;
    for &t in tag.rest() {
        match t {
            T_TEXT | T_BLOB => match next() {
                Some(k) => n += (k >= MIN_REP as u64 && k <= u32::MAX as u64) as usize,
                None => break,
            },
            T_TEXT_REP | T_BLOB_REP if next().is_none() => break,
            _ => {}
        }
    }
    n
}

impl<'a> ColDec<'a> {
    /// The column's decoder of no values to repeat.
    fn clone_bare(&self) -> Self {
        let (tag, int, real, len, bytes) = (self.tag, self.int, self.real, self.len, self.bytes);
        ColDec { tag, int, mode: self.mode, scale: self.scale, prev: self.prev, real, len, bytes, distinct: Vec::new() }
    }

    #[inline]
    fn next_int(&mut self, last: i64, e: u8) -> Result<i64> {
        let d = self.int.sv()?;
        let v = d.wrapping_add(match self.mode {
            0 => 0,
            1 => self.prev,
            _ => last,
        });
        self.prev = v;
        if self.scale == 0 {
            return Ok(v);
        }
        let p = *self.scale.checked_sub(e).and_then(|k| P10I.get(k as usize)).ok_or_else(corrupt)?;
        if v % p != 0 {
            return Err(corrupt());
        }
        Ok(v / p)
    }
}

#[derive(Clone)]
pub struct GroupDec<'a> {
    rec: Rd<'a>,
    rowid: Rd<'a>,
    rawpay: Rd<'a>,
    cols: Vec<ColDec<'a>>,
    prev_rowid: i64,
    prev_rank: i64,
    vals: Vec<(u64, i64)>,
    /// Its records, as its codes of records tell.
    records: usize,
}

/// (Freed in the reverse of the order taken, so that a stack takes each off as it goes: a
/// column's values to repeat each a block, more than the stack keeps out of order.)
impl Drop for GroupDec<'_> {
    fn drop(&mut self) {
        drop(std::mem::take(&mut self.vals));
        while self.cols.pop().is_some() {}
    }
}

/// What a group's predicted records come from: the indexed columns of its table's rows,
/// and their order in the index.
pub struct RefCtx {
    pub keys: Keys<'static>,
    pub perm: Vec<u32>,
}

// SAFETY: its keys and its vector
unsafe impl aqr_api::region::Region for RefCtx {
    fn indirect(&self, r: &mut aqr_api::region::Regions) {
        self.keys.indirect(r);
        r.of(&self.perm);
    }
}

impl<'a> GroupDec<'a> {
    /// Takes the group's directory entry and streams from the cursors.
    pub fn new(dir: &mut Rd<'a>, s: &mut [Rd<'a>; GROUP_STREAMS]) -> Result<Self> {
        let [rec, rowid, rawpay, tag, int, real, len, bytes] = s;
        let rec = rec.sub(dir.usize()?)?;
        let rowid = rowid.sub(dir.usize()?)?;
        let rawpay = rawpay.sub(dir.usize()?)?;
        let nc = dir.usize()?;
        let mut cols = Vec::with_capacity(nc.min(1 << 16));
        for _ in 0..nc {
            let tag = tag.sub(dir.usize()?)?;
            let mode = dir.uv()?;
            if mode >= 3 * 24 {
                return Err(corrupt());
            }
            let scale = (mode / 3).saturating_sub(1) as u8;
            let mode = (mode % 3) as u8;
            let int = int.sub(dir.usize()?)?;
            let real = real.sub(dir.usize()?)?;
            let len = len.sub(dir.usize()?)?;
            let bytes = bytes.sub(dir.usize()?)?;
            let distinct = Vec::with_capacity(distinct_of(tag, len));
            cols.push(ColDec { tag, int, mode, scale, prev: 0, real, len, bytes, distinct });
        }
        let vals = Vec::with_capacity(nc);
        let records = count_records(rec)?;
        Ok(GroupDec { rec, rowid, rawpay, cols, prev_rowid: 0, prev_rank: 0, vals, records })
    }

    /// A copy of the decoder as it is, of the same room (its columns' values to repeat, its
    /// values of a record): what decoding all of its records takes, as `new` reserved it.
    pub fn clone_reserved(&self) -> Self {
        let mut cols = Vec::with_capacity(self.cols.capacity());
        for c in &self.cols {
            let mut distinct = Vec::with_capacity(c.distinct.capacity());
            distinct.extend_from_slice(&c.distinct);
            cols.push(ColDec { distinct, ..c.clone_bare() });
        }
        let mut vals = Vec::with_capacity(self.vals.capacity());
        vals.extend_from_slice(&self.vals);
        let (rec, rowid, rawpay) = (self.rec, self.rowid, self.rawpay);
        let (prev_rowid, prev_rank) = (self.prev_rowid, self.prev_rank);
        GroupDec { rec, rowid, rawpay, cols, prev_rowid, prev_rank, vals, records: self.records }
    }

    /// The group's records (as its codes of records tell).
    pub fn records(&self) -> usize {
        self.records
    }

    /// The room the decoder takes: of its columns, of each column's values to repeat, and of
    /// a record's values.
    pub fn room(&self) -> (usize, impl Iterator<Item = usize> + '_, usize) {
        (self.cols.capacity(), self.cols.iter().map(|c| c.distinct.capacity()), self.vals.capacity())
    }

    pub fn at_end(&self) -> bool {
        self.rec.at_end()
    }

    /// Whether all its parts are used up (once every record is decoded).
    pub fn finished(&self) -> bool {
        [&self.rec, &self.rowid, &self.rawpay].iter().all(|r| r.at_end())
            && self.cols.iter().all(|c| [&c.tag, &c.int, &c.real, &c.len, &c.bytes].iter().all(|r| r.at_end()))
    }

    /// Appends the next record to `out`, returns its rowid (if `table`).
    pub fn next(&mut self, table: bool, fmt4: bool, rc: Option<&RefCtx>, out: &mut Vec<u8>) -> Result<i64> {
        if table {
            self.prev_rowid = self.prev_rowid.wrapping_add(self.rowid.sv()?);
        }
        let code = self.rec.uv()?;
        match code {
            R_RAW => {
                let n = self.rec.usize()?;
                out.extend_from_slice(self.rawpay.bytes(n)?);
            }
            R_REF => {
                let rc = rc.ok_or_else(corrupt)?;
                let rank = self.prev_rank.wrapping_add(1).wrapping_add(self.rowid.sv()?);
                self.prev_rank = rank;
                let row = *usize::try_from(rank).ok().and_then(|i| rc.perm.get(i)).ok_or_else(corrupt)? as usize;
                if !rc.keys.ok[row] {
                    return Err(corrupt());
                }
                predict(&rc.keys, row, fmt4, out);
            }
            _ => {
                let mut vals = std::mem::take(&mut self.vals);
                let res = self.columns(usize::try_from(code - R_COLS).map_err(|_| corrupt())?, fmt4, &mut vals, out);
                self.vals = vals;
                res?
            }
        }
        Ok(self.prev_rowid)
    }

    fn columns(&mut self, nc: usize, fmt4: bool, vals: &mut Vec<(u64, i64)>, out: &mut Vec<u8>) -> Result<()> {
        let cols = self.cols.get_mut(..nc).ok_or_else(corrupt)?;
        vals.clear();
        let mut s = 0u64;
        let mut last = 0i64;
        for c in cols.iter_mut() {
            let t = c.tag.u8()?;
            let (st, v) = match t {
                T_NULL => (0, 0),
                T_INT => {
                    let v = c.next_int(last, 0)?;
                    last = v;
                    (canon_st(v, fmt4), v)
                }
                T_REAL => (7, i64::from_be_bytes(c.real.bytes(8)?.try_into().unwrap())),
                T_F32 => {
                    let f = f32::from_bits(u32::from_be_bytes(c.real.bytes(4)?.try_into().unwrap()));
                    (7, (f as f64).to_bits() as i64)
                }
                T_DEC..=54 => {
                    let m = c.next_int(last, t - T_DEC)?;
                    last = m;
                    (7, (m as f64 / P10[(t - T_DEC) as usize]).to_bits() as i64)
                }
                T_TEXT | T_BLOB => {
                    let n = c.len.uv()?;
                    if n > u32::MAX as u64 {
                        return Err(corrupt());
                    }
                    (12 + 2 * n + (t == T_TEXT) as u64, -1)
                }
                T_TEXT_REP | T_BLOB_REP => {
                    let d = c.len.usize()?;
                    let id = c.distinct.len().checked_sub(d + 1).ok_or_else(corrupt)?;
                    let &(_, n) = c.distinct.get(id).ok_or_else(corrupt)?;
                    (12 + 2 * n as u64 + (t == T_TEXT_REP) as u64, id as i64)
                }
                // Serial types 1-6, 8, 9 (7 is a real).
                17..=22 | 24 | 25 => {
                    let v = c.next_int(last, 0)?;
                    last = v;
                    ((t - T_ODD_INT) as u64, v)
                }
                _ => return Err(corrupt()),
            };
            s += sqlite_len(st) as u64;
            if vals.len() == vals.capacity() {
                return Err(corrupt());
            }
            vals.push((st, v));
        }
        let mut b = [0u8; 9];
        let n = put_sqlite(&mut b, header_len(s));
        out.extend_from_slice(&b[..n]);
        for &(st, _) in vals.iter() {
            let n = put_sqlite(&mut b, st);
            out.extend_from_slice(&b[..n]);
        }
        for (c, &(st, v)) in cols.iter_mut().zip(vals.iter()) {
            match st {
                0 | 8 | 9 => {}
                1..=6 => out.extend_from_slice(&v.to_be_bytes()[8 - INT_SIZE[st as usize]..]),
                7 => out.extend_from_slice(&v.to_be_bytes()),
                _ if v >= 0 => {
                    let (o, n) = c.distinct[v as usize];
                    out.extend_from_slice(&c.bytes.d[o as usize..(o + n) as usize]);
                }
                _ => {
                    let n = st_size(st);
                    if n >= MIN_REP && n <= u32::MAX as usize {
                        if c.distinct.len() == c.distinct.capacity() {
                            return Err(corrupt());
                        }
                        c.distinct.push((c.bytes.p as u32, n as u32));
                    }
                    out.extend_from_slice(c.bytes.bytes(n)?);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals() {
        for v in [0.1, 0.125, 12.99, -3.5, 1e-7, 123456.789, 0.30000000000000004, 1.0 / 3.0, 1e300, -0.0] {
            let bits = f64::to_bits(v);
            if let Some((m, e)) = decimal(bits) {
                assert_eq!((m as f64 / P10[e as usize]).to_bits(), bits, "{v}");
            }
        }
        assert_eq!(decimal(12.99f64.to_bits()), Some((1299, 2)));
        assert_eq!(decimal((-0.0f64).to_bits()), None);
    }

    #[test]
    fn records() {
        let mut cols = vec![];
        let mut out = vec![];
        // 3 columns: int 300, text "ab", NULL.
        let rec = [4u8, 2, 17, 0, 1, 44, b'a', b'b'];
        assert!(parse(&rec, &mut cols));
        assert_eq!(cols, vec![(2, 4), (17, 6), (0, 8)]);
        // Non-minimal header length, wrong total length.
        assert!(!parse(&[0x80, 4, 2, 17, 0, 1, 44, b'a', b'b'], &mut cols));
        assert!(!parse(&rec[..7], &mut cols));
        let mut keys = Keys::new(&[1, 0]);
        assert!(keys.push(&rec, 5, &mut cols));
        predict(&keys, 0, true, &mut out);
        assert_eq!(out, [4u8, 17, 2, 1, b'a', b'b', 1, 44, 5]);
    }

    #[test]
    fn nan_reals_stay_doubles() {
        // A NaN that survives f64 -> f32 -> f64 natively, but whose payload a Wasm decoder
        // need not keep (the deterministic profile canonicalises it): it must not go as f32.
        for bits in [0x7ff8_0000_2000_0000u64, 0xfff8_0000_0000_0000, 0x7ff8_0000_0000_0000] {
            let mut pay = vec![2u8, 7];
            pay.extend_from_slice(&bits.to_be_bytes());
            let mut g = GroupEnc::default();
            g.record(&pay, true, &mut vec![]);
            assert_eq!(&g.cols[0].tag[..], [T_REAL], "{bits:#x}");
        }
    }
}
