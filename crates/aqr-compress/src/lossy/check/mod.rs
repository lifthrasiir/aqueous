//! Whether a file rewritten (R) is what it was (X), for each rewriter of [`super::REWRITERS`]: by
//! code of its own, not the rewriter's (its parsers written again here, DEFLATE inflated by
//! flate2's zlib-rs rather than aqr-flate), so that a bug of one is not passed by the other.
//! Each compares what the format's readers see (its view, docs/lossy-design.md §1), streaming
//! the data of compressed streams rather than holding it.

use std::io::Read;

mod asar;
mod deflate;
mod pdb;
mod sevenz;
mod sqlite;
mod xz;

pub(super) use asar::asar;
pub(super) use deflate::{gzip, zip};
pub(super) use pdb::pdb;
pub(super) use sevenz::sevenz;
pub(super) use sqlite::sqlite;
pub(super) use xz::{lzma, xz};

/// Whether the data of the raw DEFLATE streams at the starts of `x` and `r` is the same, and
/// the bytes of each stream (where it ends in `x` and in `r`); an error where either does not
/// inflate.
pub(super) fn same_deflate(x: &[u8], r: &[u8]) -> Result<(bool, usize, usize), String> {
    let mut a = flate2::bufread::DeflateDecoder::new(x);
    let mut b = flate2::bufread::DeflateDecoder::new(r);
    let same = same_read(&mut a, &mut b)?;
    Ok((same, a.total_in() as usize, b.total_in() as usize))
}

/// Whether `a` and `b` read the same bytes to their ends.
fn same_read(a: &mut dyn Read, b: &mut dyn Read) -> Result<bool, String> {
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = fill(a, &mut x).map_err(|e| format!("the original does not inflate: {e}"))?;
        let m = fill(b, &mut y).map_err(|e| format!("the file rewritten does not inflate: {e}"))?;
        if x[..n] != y[..m] {
            return Ok(false);
        }
        if n < x.len() {
            return Ok(true);
        }
    }
}

/// `buf` filled from `r` as far as it goes: short only at its end.
fn fill(r: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// A region file: of the same length and header, every chunk's bytes (its length, compression
/// type and data, as its location and length tell them) the same, and every other byte the same
/// or zero.
pub(super) fn mca(x: &[u8], r: &[u8]) -> Result<(), String> {
    const SECTOR: usize = 4096;
    if x.len() != r.len() {
        return Err("of another length".into());
    }
    if x.len() < 2 * SECTOR || x[..2 * SECTOR] != r[..2 * SECTOR] {
        return Err("of another header".into());
    }
    let mut live = Vec::new();
    for i in 0..1024 {
        let loc = u32::from_be_bytes(x[4 * i..4 * i + 4].try_into().unwrap());
        let (sector, count) = ((loc >> 8) as usize, (loc & 0xff) as usize);
        if sector < 2 || count == 0 {
            continue;
        }
        let at = sector * SECTOR;
        let len = x.get(at..at + 4).ok_or(format!("chunk {i} past the end"))?;
        let end = at + 4 + u32::from_be_bytes(len.try_into().unwrap()) as usize;
        if end > at + count * SECTOR || end > x.len() {
            return Err(format!("chunk {i} longer than its sectors"));
        }
        live.push(at..end);
    }
    // (the header, and the chunks)
    live.push(0..2 * SECTOR);
    kept_or_zero(x, r, live)
}

/// Whether `r` is `x` (of the same length) with, outside the ranges `kept` (in any order, and
/// they may overlap), some bytes changed to zeros: every byte of a range is the same, and every
/// other byte of `r` is the same or zero. It is no code of a rewriter's, as the whole of this
/// module. A range past the end of `x` is an error (of the caller's reading of `x`).
fn kept_or_zero(x: &[u8], r: &[u8], mut kept: Vec<std::ops::Range<usize>>) -> Result<(), String> {
    debug_assert_eq!(x.len(), r.len());
    kept.sort_unstable_by_key(|k| k.start);
    // (the end as a range of its own, to close the last gap)
    let end = x.len()..x.len();
    let mut p = 0;
    for k in kept.iter().chain([&end]) {
        if k.start > k.end || k.end > x.len() {
            return Err(format!("bytes kept at {}..{} out of the file", k.start, k.end));
        }
        let (from, to) = (p.max(k.start), p.max(k.end));
        if r[from..to] != x[from..to] {
            return Err(format!("bytes kept at {}..{} changed", k.start, k.end));
        }
        if k.start > p && r[p..k.start].iter().zip(&x[p..k.start]).any(|(&a, &b)| a != 0 && a != b) {
            return Err(format!("bytes at {p}..{} changed but to zeros", k.start));
        }
        p = to;
    }
    Ok(())
}

/// Disk images (`disk::slack`): of the same length; the same files as aqr-disk reads them (names,
/// extents; not the deleted ones read from free space) with the same bytes; every byte that is not the same zero in R, and within the free
/// ranges of X's file systems ([`super::disk::free`]), none of which holds a file's.
pub(super) fn disk(x: &[u8], r: &[u8]) -> Result<(), String> {
    if x.len() != r.len() {
        return Err("of another length".into());
    }
    let (a, b) = (super::disk::live_files(x), super::disk::live_files(r));
    if a.len() != b.len() {
        return Err(format!("{} files rather than {}", b.len(), a.len()));
    }
    for (f, g) in a.iter().zip(&b) {
        if f.name != g.name || f.extents != g.extents {
            return Err(format!("{}: not the same file", String::from_utf8_lossy(&f.name)));
        }
        if f.extents.iter().any(|e| x.get(e.clone()) != r.get(e.clone())) {
            return Err(format!("{}: of other bytes", String::from_utf8_lossy(&f.name)));
        }
    }
    let free = super::disk::free(x)?;
    let mut at = 0;
    for f in &free {
        if x[at..f.start] != r[at..f.start] {
            return Err("bytes changed out of the free ones".into());
        }
        if r[f.clone()].iter().any(|&b| b != 0) {
            return Err("free bytes not zeros".into());
        }
        at = f.end;
    }
    if x[at..] != r[at..] {
        return Err("bytes changed out of the free ones".into());
    }
    Ok(())
}
