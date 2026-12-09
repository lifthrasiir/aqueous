//! The hash streams of the global and public symbols (GSI, PSI) derived from the symbol records
//! they index (FORMAT.md, `pdb-globals`): the hash tables' records, buckets and the public
//! symbols' address map follow from the records' names and addresses.

use std::cmp::Ordering;

use aqr_common::bytes::try_le16 as u16le;
use aqr_common::bytes::try_le32 as u32le;
use aqr_common::varint;

use crate::{Result, corrupt};

/// The buckets of a hash table.
const BUCKETS: u32 = 4096;
/// Bytes of the bitmap of the buckets in use (4097 bits, rounded up to `u32`s).
const BITMAP: usize = 516;
/// The hash table's header: its signature and version.
const SIGNATURE: u32 = 0xffff_ffff;
const VERSION: u32 = 0xeffe_0000 + 19990810;
/// The kind of a public symbol (`S_PUB32`).
const PUBLIC: u16 = 0x110e;
/// Bytes of the PSI stream's header.
const PSI_HEADER: usize = 28;

/// The name of symbol record `rec` (with its length), without its NUL; `None` for a kind not
/// indexed or a record of no name.
fn name(rec: &[u8]) -> Option<&[u8]> {
    let at = match u16le(rec, 2)? {
        // public, data, thread storage, references
        0x110e | 0x110c | 0x110d | 0x1112 | 0x1113 | 0x1125..=0x1128 => 14,
        // user-defined type
        0x1108 => 8,
        // constant: a type, then a numeric leaf
        0x1107 => {
            let code = u16le(rec, 8)?;
            10 + crate::types::leaf_size(code, rec.get(10..)?)?
        }
        _ => return None,
    };
    let s = rec.get(at..)?;
    Some(&s[..s.iter().position(|&c| c == 0)?])
}

/// The records of `sym`: each one's offset, kind and bytes (with its length).
fn records(sym: &[u8]) -> impl Iterator<Item = Result<(u32, u16, &[u8])>> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at >= sym.len() {
            return None;
        }
        let r = (|| {
            let l = u16le(sym, at)? as usize;
            let rec = sym.get(at..at + 2 + l).filter(|_| l >= 2)?;
            Some((at as u32, u16le(rec, 2)?, rec))
        })();
        let Some(r) = r else {
            at = sym.len();
            return Some(Err(corrupt()));
        };
        at += r.2.len();
        Some(Ok(r))
    })
}

/// The record at `off` of `sym`, and its name.
fn named(sym: &[u8], off: u32) -> (&[u8], &[u8]) {
    let at = off as usize;
    let rec = &sym[at..at + 2 + u16le(sym, at).unwrap() as usize];
    (rec, name(rec).unwrap())
}

/// A record's key in a hash table, `(bucket, the length of its name)` in that order, and its
/// offset.
type Key = (u64, u32);

/// The hash key of record `rec` at `off`.
fn hash_key(name: &[u8], off: u32) -> Key {
    let bucket = crate::types::hash_string(name) % BUCKETS;
    ((bucket as u64) << 32 | name.len() as u64, off)
}

/// The address key of public record `rec` at `off`: its section and offset (signed).
fn address_key(rec: &[u8], off: u32) -> Key {
    let (section, at) = (u16le(rec, 12).unwrap() as u64, u32le(rec, 8).unwrap() as i32);
    (section << 32 | (at as i64 + (1 << 31)) as u64, off)
}

/// The order of a hash table's records: by key (the bucket, the length of the name), the name
/// compared without case (ASCII), then the offset.
fn hash_order(sym: &[u8], a: &Key, b: &Key) -> Ordering {
    a.0.cmp(&b.0).then_with(|| {
        let (na, nb) = (named(sym, a.1).1, named(sym, b.1).1);
        na.iter().map(u8::to_ascii_lowercase).cmp(nb.iter().map(u8::to_ascii_lowercase)).then(a.1.cmp(&b.1))
    })
}

/// The order of the address map: by key (section, offset), name, then the record's offset.
fn address_order(sym: &[u8], a: &Key, b: &Key) -> Ordering {
    a.0.cmp(&b.0).then_with(|| named(sym, a.1).1.cmp(named(sym, b.1).1)).then(a.1.cmp(&b.1))
}

/// The reference counts of the hash tables' records, in order (the GSI's then the PSI's): 1 but
/// where `crefs` says, a varint of the records of 1 before each exception and its count.
struct Crefs<'a> {
    d: &'a [u8],
    at: usize,
    /// The records left before the next exception (`u64::MAX` where there is none), and its count.
    next: (u64, u32),
}

impl Crefs<'_> {
    fn new(d: &[u8]) -> Result<Crefs<'_>> {
        let mut c = Crefs { d, at: 0, next: (0, 0) };
        c.read()?;
        Ok(c)
    }

    fn read(&mut self) -> Result<()> {
        if self.at == self.d.len() {
            self.next = (u64::MAX, 1);
            return Ok(());
        }
        let gap = varint::get(self.d, &mut self.at).map_err(|_| corrupt())?;
        let cref = varint::get(self.d, &mut self.at).ok().and_then(|c| u32::try_from(c).ok()).ok_or_else(corrupt)?;
        self.next = (gap, cref);
        Ok(())
    }

    /// The count of the next record.
    fn take(&mut self) -> Result<u32> {
        if self.next.0 == u64::MAX {
            return Ok(1);
        }
        if self.next.0 > 0 {
            self.next.0 -= 1;
            return Ok(1);
        }
        let c = self.next.1;
        self.read()?;
        Ok(c)
    }
}

/// The hash table of the records of `sym` of `keys` ([`hash_key`]), sorted, put to `out`, their
/// counts taken from `crefs`.
fn table(out: &mut Vec<u8>, sym: &[u8], keys: &mut [Key], crefs: &mut Crefs) -> Result<()> {
    keys.sort_unstable_by(|a, b| hash_order(sym, a, b));
    let bucket = |k: usize| (keys[k].0 >> 32) as u32;
    let used = (0..keys.len()).filter(|&k| k == 0 || bucket(k - 1) != bucket(k)).count();
    for v in [SIGNATURE, VERSION, 8 * keys.len() as u32, (BITMAP + 4 * used) as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &(_, off) in keys.iter() {
        out.extend_from_slice(&(off + 1).to_le_bytes());
        out.extend_from_slice(&crefs.take()?.to_le_bytes());
    }
    let bitmap = out.len();
    out.resize(bitmap + BITMAP, 0);
    for k in 0..keys.len() {
        let b = bucket(k);
        if k == 0 || bucket(k - 1) != b {
            out[bitmap + b as usize / 8] |= 1 << (b % 8);
            out.extend_from_slice(&(12 * k as u32).to_le_bytes());
        }
    }
    Ok(())
}

/// The params: the global records, the public ones, the PSI header's last five `u32`s, and the
/// bytes after the address map (the thunks' and the sections' maps).
pub struct Params<'a> {
    pub globals: u32,
    pub publics: u32,
    pub head: [u32; 5],
    pub tail: &'a [u8],
}

impl<'a> Params<'a> {
    pub fn put(&self, out: &mut Vec<u8>) {
        for v in [self.globals, self.publics].iter().chain(&self.head) {
            varint::put(out, *v as u64);
        }
        out.extend_from_slice(self.tail);
    }

    pub fn get(p: &'a [u8]) -> Result<Params<'a>> {
        let mut at = 0;
        let mut v = [0u32; 7];
        for x in &mut v {
            *x = varint::get(p, &mut at).ok().and_then(|x| u32::try_from(x).ok()).ok_or_else(corrupt)?;
        }
        Ok(Params { globals: v[0], publics: v[1], head: [v[2], v[3], v[4], v[5], v[6]], tail: &p[at..] })
    }
}

/// Bytes of a [`Key`] on WebAssembly.
const KEY_BYTES: u64 = 16;

/// The memory plan of [`decode`] ([`aqr_api::stack`]): what it takes beyond its initial memory
/// at most, of `params`, inputs of `inputs` bytes and `len` bytes of output: what
/// `aqr_api::whole` copies, the output, and the larger of the sort keys of either table and the
/// address map. `None` for params it does not take.
pub fn plan(params: &[u8], inputs: &[u64], len: u64) -> Option<u64> {
    use aqr_api::stack::{block, whole};
    let p = Params::get(params).ok()?;
    let most = p.globals.max(p.publics) as u64;
    Some(whole(params.len() as u64, &[], inputs) + block(len) + block(KEY_BYTES * most))
}

/// The GSI stream then the PSI stream, `len` bytes in all, from `params`, the symbol records
/// `sym` and the reference counts `crefs` ([`Crefs`]).
pub fn decode(params: &[u8], sym: &[u8], crefs: &[u8], len: u64) -> Result<Vec<u8>> {
    let p = Params::get(params)?;
    let mut crefs = Crefs::new(crefs)?;
    let len = usize::try_from(len).ok().filter(|&l| l <= u32::MAX as usize).ok_or_else(corrupt)?;
    if sym.len() > u32::MAX as usize - 1 {
        return Err(corrupt());
    }
    // (each table is at least its header and bitmap; a record of each is 8 bytes)
    let least = |n: u32| (16 + BITMAP) as u64 + 8 * n as u64;
    if least(p.globals) + least(p.publics) + 4 * p.publics as u64 + PSI_HEADER as u64 > len as u64 {
        return Err(corrupt());
    }
    let mut out = Vec::with_capacity(len);
    // the records of either table, with their buckets; the publics' second
    let keys = |public: bool, n: u32| -> Result<Vec<Key>> {
        let mut keys = Vec::with_capacity(n as usize);
        for r in records(sym) {
            let (off, kind, rec) = r?;
            if (kind == PUBLIC) != public {
                continue;
            }
            let name = name(rec).ok_or_else(corrupt)?;
            if keys.len() == n as usize {
                return Err(corrupt());
            }
            keys.push(hash_key(name, off));
        }
        if keys.len() != n as usize {
            return Err(corrupt());
        }
        Ok(keys)
    };
    let mut k = keys(false, p.globals)?;
    table(&mut out, sym, &mut k, &mut crefs)?;
    drop(k);
    let psi = out.len();
    out.resize(psi + PSI_HEADER, 0);
    let mut k = keys(true, p.publics)?;
    table(&mut out, sym, &mut k, &mut crefs)?;
    if crefs.next.0 != u64::MAX {
        return Err(corrupt());
    }
    // the address map, of the same records (the keys reused)
    let hash = out.len() - psi - PSI_HEADER;
    for e in &mut k {
        *e = address_key(named(sym, e.1).0, e.1);
    }
    k.sort_unstable_by(|a, b| address_order(sym, a, b));
    for &(_, o) in &k {
        out.extend_from_slice(&o.to_le_bytes());
    }
    drop(k);
    let head = [hash as u32, 4 * p.publics].into_iter().chain(p.head);
    for (k, v) in head.enumerate() {
        out[psi + 4 * k..psi + 4 * k + 4].copy_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(p.tail);
    if out.len() != len {
        return Err(corrupt());
    }
    Ok(out)
}

/// The reference counts of hash table `t` (its records' second `u32`s) put to `out` as [`Crefs`]
/// reads them, `gap` the records of 1 since the last exception.
fn crefs_of(t: &[u8], out: &mut Vec<u8>, gap: &mut u64) -> Option<()> {
    for k in 0..u32le(t, 8)? as usize / 8 {
        match u32le(t, 16 + 8 * k + 4)? {
            1 => *gap += 1,
            c => {
                varint::put(out, *gap);
                varint::put(out, c as u64);
                *gap = 0;
            }
        }
    }
    Some(())
}

/// The params and the reference counts ([`Crefs`]) of the GSI stream `gsi` and the PSI stream
/// `psi` of the symbol records `sym`, where they are as [`decode`] makes them.
pub fn encode(sym: &[u8], gsi: &[u8], psi: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (hash, addr) = (u32le(psi, 0)? as usize, u32le(psi, 4)? as usize);
    let tail = psi.get(PSI_HEADER.checked_add(hash)?.checked_add(addr)?..)?;
    let head = std::array::from_fn(|k| u32le(psi, 8 + 4 * k).unwrap_or(0));
    let (mut globals, mut publics) = (0u32, 0u32);
    for r in records(sym) {
        let (_, kind, _) = r.ok()?;
        *(if kind == PUBLIC { &mut publics } else { &mut globals }) += 1;
    }
    let mut params = Vec::new();
    Params { globals, publics, head, tail }.put(&mut params);
    let len = (gsi.len() + psi.len()) as u64;
    let (mut crefs, mut gap) = (Vec::new(), 0);
    crefs_of(gsi, &mut crefs, &mut gap)?;
    crefs_of(psi.get(PSI_HEADER..)?, &mut crefs, &mut gap)?;
    let back = decode(&params, sym, &crefs, len).ok()?;
    (back[..gsi.len()] == *gsi && back[gsi.len()..] == *psi).then_some((params, crefs))
}

/// The params and the GSI and PSI streams that [`decode`] makes of the symbol records `sym` with
/// counts of 1 and nothing after the address map (for tests); `None` where it makes none.
pub fn derived(sym: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (mut n, mut used) = ([0u32; 2], [[false; BUCKETS as usize]; 2]);
    for r in records(sym) {
        let (_, kind, rec) = r.ok()?;
        let public = (kind == PUBLIC) as usize;
        n[public] += 1;
        used[public][(crate::types::hash_string(name(rec)?) % BUCKETS) as usize] = true;
    }
    let mut params = Vec::new();
    Params { globals: n[0], publics: n[1], head: [0; 5], tail: &[] }.put(&mut params);
    let used = |k: usize| used[k].iter().filter(|&&u| u).count() as u64;
    let len = 2 * (16 + BITMAP as u64) + 8 * (n[0] + n[1]) as u64 + 4 * (used(0) + used(1)) + 28 + 4 * n[1] as u64;
    let out = decode(&params, sym, &[], len).ok()?;
    Some((params, out))
}
