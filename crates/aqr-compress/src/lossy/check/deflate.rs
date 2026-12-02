//! The checks of the formats whose data is DEFLATE: gzip files ([`gzip`]) and ZIP archives ([`zip`]).

use super::*;

/// Bytes of the header of the gzip member at the start of `d` (RFC 1952), where it is one.
pub(super) fn gzip_header(d: &[u8]) -> Option<usize> {
    if d.len() < 10 || d[..3] != [0x1f, 0x8b, 8] || d[3] & 0xe0 != 0 {
        return None;
    }
    let flg = d[3];
    let mut p = 10;
    if flg & 4 != 0 {
        p += 2 + u16::from_le_bytes([*d.get(p)?, *d.get(p + 1)?]) as usize;
    }
    for bit in [8, 16] {
        if flg & bit != 0 {
            p += d.get(p..)?.iter().position(|&b| b == 0)? + 1;
        }
    }
    if flg & 2 != 0 {
        p += 2;
    }
    (p <= d.len()).then_some(p)
}

/// gzip files: of the same members, each of the same header and trailer, and of the same data,
/// its CRC-32 and size those of the trailer.
pub(in crate::lossy) fn gzip(x: &[u8], r: &[u8]) -> Result<(), String> {
    let (mut p, mut q) = (0, 0);
    let mut member = 0;
    while p < x.len() || q < r.len() {
        let h = gzip_header(&x[p..]).ok_or(format!("member {member} of the original not a gzip member"))?;
        if r.get(q..q + h) != Some(&x[p..p + h]) {
            return Err(format!("member {member} of another header"));
        }
        let (same, a, b) = same_deflate(&x[p + h..], &r[q + h..])?;
        if !same {
            return Err(format!("member {member} of other data"));
        }
        let (tx, tr) = (p + h + a, q + h + b);
        let trailer = x.get(tx..tx + 8).ok_or(format!("member {member} cut short"))?;
        if r.get(tr..tr + 8) != Some(trailer) {
            return Err(format!("member {member} of another trailer"));
        }
        // (the trailer of the data as it inflates)
        let (sum, amount) = inflated_crc(&r[q + h..tr])?;
        if sum.to_le_bytes() != trailer[..4] || amount.to_le_bytes() != trailer[4..] {
            return Err(format!("member {member} of a trailer not of its data"));
        }
        (p, q, member) = (tx + 8, tr + 8, member + 1);
    }
    Ok(())
}

/// A little-endian integer of `n` bytes at `p` of `d`.
pub(super) fn le(d: &[u8], p: usize, n: usize) -> Result<u64, String> {
    let b = d.get(p..p.checked_add(n).ok_or("a field past the end")?).ok_or("a field past the end")?;
    Ok(b.iter().rev().fold(0u64, |v, &b| v << 8 | b as u64))
}

/// The 32-bit fields of a header at the offsets `fields` of `d`, resolved by the zip64 slots of
/// its extra field `extra` (APPNOTE 4.5.3: each field of all ones takes the next 8 bytes, in the
/// order given): each field's value and the slot's offset where it has one.
pub(super) fn resolve(
    d: &[u8],
    fields: &[usize],
    extra: std::ops::Range<usize>,
) -> Result<Vec<(u64, Option<usize>)>, String> {
    let (mut p, mut z) = (extra.start, None);
    while p + 4 <= extra.end {
        let (id, size) = (le(d, p, 2)?, le(d, p + 2, 2)? as usize);
        if p + 4 + size > extra.end {
            break;
        }
        if id == 1 {
            z = Some(p + 4..p + 4 + size);
            break;
        }
        p += 4 + size;
    }
    let mut at = 0;
    fields
        .iter()
        .map(|&f| {
            let v = le(d, f, 4)?;
            match &z {
                Some(z) if v == 0xffff_ffff && z.start + at + 8 <= z.end => {
                    at += 8;
                    Ok((le(d, z.start + at - 8, 8)?, Some(z.start + at - 8)))
                }
                _ => Ok((v, None)),
            }
        })
        .collect()
}

/// The bytes `range` of `d` with the 32-bit fields `fields` (offset, zip64 slot) zeroed.
pub(super) fn masked(d: &[u8], range: std::ops::Range<usize>, fields: &[(usize, Option<usize>)]) -> Vec<u8> {
    let mut v = d[range.clone()].to_vec();
    for &(f, slot) in fields {
        v[f - range.start..f - range.start + 4].fill(0);
        if let Some(s) = slot {
            v[s - range.start..s - range.start + 8].fill(0);
        }
    }
    v
}

/// A ZIP entry as the central directory tells it, and where its local entry is in a plain layout.
pub(super) struct Entry {
    /// The central header, and where its offset and compressed size fields are (with slots).
    pub(super) central: std::ops::Range<usize>,
    pub(super) cfields: [(usize, Option<usize>); 2],
    pub(super) flags: u16,
    pub(super) method: u16,
    pub(super) crc: u32,
    pub(super) usize: u64,
    pub(super) csize: u64,
    /// The local header's offset; the header (its compressed size field with its slot), body and descriptor.
    pub(super) offset: usize,
    pub(super) header: std::ops::Range<usize>,
    pub(super) lfield: (usize, Option<usize>),
    pub(super) body: std::ops::Range<usize>,
    pub(super) desc: std::ops::Range<usize>,
}

/// A ZIP archive laid out plainly: local entries one after another from the start, the central
/// directory, the zip64 records if any, the end record; each byte in one of them.
pub(super) struct Zip {
    pub(super) entries: Vec<Entry>,
    /// The zip64 end record and locator, the end record with its comment.
    pub(super) end64: Option<std::ops::Range<usize>>,
    pub(super) locator: Option<std::ops::Range<usize>>,
    pub(super) end: std::ops::Range<usize>,
}

impl Zip {
    pub(super) fn parse(d: &[u8]) -> Result<Zip, String> {
        // the end record from the end, its comment ending with the file
        let last = d.len().checked_sub(22).ok_or("shorter than an end record")?;
        let q = (last.saturating_sub(0xffff)..=last)
            .rev()
            .find(|&q| d[q..q + 4] == *b"PK\x05\x06" && q + 22 + le(d, q + 20, 2).unwrap_or(0) as usize == d.len())
            .ok_or("no end record")?;
        let end = q..d.len();
        let (mut count, mut size, mut off) = (le(d, q + 10, 2)?, le(d, q + 12, 4)?, le(d, q + 16, 4)?);
        let (mut end64, mut locator) = (None, None);
        let mut cd_end = q;
        if q >= 20 && d[q - 20..q - 16] == *b"PK\x06\x07" {
            let e = usize::try_from(le(d, q - 12, 8)?).map_err(|_| "a zip64 end record too far")?;
            if d.get(e..e + 4) != Some(b"PK\x06\x06") || e + 12 + le(d, e + 4, 8)? as usize != q - 20 || q - 20 < e + 56
            {
                return Err("a zip64 end record not just before its locator".into());
            }
            let end_off = le(d, q + 16, 4)?;
            (count, size, off) = (le(d, e + 32, 8)?, le(d, e + 40, 8)?, le(d, e + 48, 8)?);
            if end_off != 0xffff_ffff && end_off != off {
                return Err("the end record's offset not where the directory is".into());
            }
            (end64, locator, cd_end) = (Some(e..q - 20), Some(q - 20..q), e);
        }
        let (off, size) = (usize::try_from(off).map_err(|_| "offset")?, usize::try_from(size).map_err(|_| "size")?);
        if off.checked_add(size) != Some(cd_end) {
            return Err("the central directory not just before the end records".into());
        }
        let mut entries = Vec::new();
        let mut p = off;
        while p < cd_end {
            if d.get(p..p + 4) != Some(b"PK\x01\x02") {
                return Err("not a central header".into());
            }
            let (n, m, k) = (le(d, p + 28, 2)? as usize, le(d, p + 30, 2)? as usize, le(d, p + 32, 2)? as usize);
            let central = p..p + 46 + n + m + k;
            let clen = central.len();
            if central.end > cd_end {
                return Err("a central header past the directory".into());
            }
            let extra = p + 46 + n..p + 46 + n + m;
            // (usize at 24, csize at 20, offset at 42)
            let f = resolve(d, &[p + 24, p + 20, p + 42], extra)?;
            entries.push(Entry {
                central,
                cfields: [(p + 42, f[2].1), (p + 20, f[1].1)],
                flags: le(d, p + 8, 2)? as u16,
                method: le(d, p + 10, 2)? as u16,
                crc: le(d, p + 16, 4)? as u32,
                usize: f[0].0,
                csize: f[1].0,
                offset: usize::try_from(f[2].0).map_err(|_| "an offset too far")?,
                header: 0..0,
                lfield: (0, None),
                body: 0..0,
                desc: 0..0,
            });
            p += clen;
        }
        if entries.len() as u64 != count {
            return Err("entries not as many as the end record says".into());
        }
        // the local entries tile the start of the file up to the directory
        let mut order: Vec<usize> = (0..entries.len()).collect();
        order.sort_by_key(|&i| entries[i].offset);
        let starts: Vec<usize> = order.iter().map(|&i| entries[i].offset).chain([off]).collect();
        let mut p = 0;
        for (k, &i) in order.iter().enumerate() {
            let e = &mut entries[i];
            if e.offset != p || d.get(p..p + 4) != Some(b"PK\x03\x04") {
                return Err("the local entries not one after another from the start".into());
            }
            let (n, m) = (le(d, p + 26, 2)? as usize, le(d, p + 28, 2)? as usize);
            let hend = p + 30 + n + m;
            // (usize at 22, csize at 18)
            let f = resolve(d, &[p + 22, p + 18], p + 30 + n..hend)?;
            let bend = usize::try_from(e.csize)
                .ok()
                .and_then(|c| hend.checked_add(c))
                .filter(|&b| b <= starts[k + 1])
                .ok_or("a body past its entry")?;
            let flags = le(d, p + 6, 2)? as u16;
            if f[1].0 != e.csize && !(f[1].0 == 0 && flags & 8 != 0) {
                return Err("a local header not of its body's size".into());
            }
            // (a descriptor of 12 to 24 bytes, only where the flags say)
            let dl = starts[k + 1] - bend;
            if dl != 0 && !(flags & 8 != 0 && [12, 16, 20, 24].contains(&dl)) {
                return Err("bytes in no record after a body".into());
            }
            if matches!(dl, 16 | 24) && d[bend..bend + 4] != *b"PK\x07\x08" {
                return Err("a descriptor of no form".into());
            }
            e.header = p..hend;
            e.lfield = (p + 18, f[1].1);
            e.body = hend..bend;
            e.desc = bend..starts[k + 1];
            p = starts[k + 1];
        }
        if p != off && !entries.is_empty() {
            return Err("the local entries not up to the directory".into());
        }
        Ok(Zip { entries, end64, locator, end })
    }

    /// The width of the compressed size field of the data descriptor at `desc`, and where it is.
    pub(super) fn desc_csize(desc: &std::ops::Range<usize>) -> Option<(usize, usize)> {
        let sig = matches!(desc.len(), 16 | 24);
        let at = desc.start + if sig { 4 } else { 0 } + 4;
        match desc.len() {
            12 | 16 => Some((at, 4)),
            20 | 24 => Some((at, 8)),
            _ => None,
        }
    }
}

/// The data `body` inflates to: its CRC-32 and length.
pub(super) fn inflated_crc(body: &[u8]) -> Result<(u32, u32), String> {
    let mut crc = flate2::Crc::new();
    let mut dec = flate2::bufread::DeflateDecoder::new(body);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match fill(&mut dec, &mut buf).map_err(|e| e.to_string())? {
            0 => break,
            n => crc.update(&buf[..n]),
        }
    }
    Ok((crc.sum(), crc.amount()))
}

/// ZIP archives: of the same entries in the same order, their headers the same but for the
/// compressed sizes and offsets, their data (inflated) and stored bodies the same, the end
/// records the same but for the offsets of the directory; every size and offset of R true, each
/// entry's CRC-32 that of its data, and R laid out plainly.
pub(in crate::lossy) fn zip(x: &[u8], r: &[u8]) -> Result<(), String> {
    let a = Zip::parse(x).map_err(|e| format!("the original: {e}"))?;
    let b = Zip::parse(r).map_err(|e| format!("the file rewritten: {e}"))?;
    if a.entries.len() != b.entries.len() {
        return Err("another number of entries".into());
    }
    for (i, (p, q)) in a.entries.iter().zip(&b.entries).enumerate() {
        let what = |s: &str| format!("entry {i}: {s}");
        if masked(x, p.central.clone(), &p.cfields) != masked(r, q.central.clone(), &q.cfields) {
            return Err(what("another central header"));
        }
        if masked(x, p.header.clone(), &[p.lfield]) != masked(r, q.header.clone(), &[q.lfield]) {
            return Err(what("another local header"));
        }
        if q.method != 0 && q.method != 8 || q.method != p.method || q.flags != p.flags {
            return Err(what("another method or flags"));
        }
        let (xb, rb) = (&x[p.body.clone()], &r[q.body.clone()]);
        let (crc, len) = if q.method == 0 {
            if xb != rb {
                return Err(what("another stored body"));
            }
            let mut c = flate2::Crc::new();
            c.update(rb);
            (c.sum(), c.amount())
        } else {
            let (same, a, b) = same_deflate(xb, rb).map_err(|e| what(&e))?;
            if !same {
                return Err(what("other data"));
            }
            if a != xb.len() || b != rb.len() {
                return Err(what("a stream not of its entry's size"));
            }
            inflated_crc(rb).map_err(|e| what(&e))?
        };
        if crc != q.crc || len != q.usize as u32 {
            return Err(what("a CRC-32 or size not of its data"));
        }
        // the descriptors: the same but for the compressed size, which is the body's
        let (xd, rd) = (p.desc.clone(), q.desc.clone());
        if xd.len() != rd.len() {
            return Err(what("descriptors of other forms"));
        }
        if !rd.is_empty() {
            let (at, w) = Zip::desc_csize(&rd).ok_or(what("a descriptor of no form"))?;
            let (xat, _) = Zip::desc_csize(&xd).ok_or(what("a descriptor of no form"))?;
            if le(r, at, w)? != rb.len() as u64 {
                return Err(what("a descriptor not of its body's size"));
            }
            let mut u = x[xd.clone()].to_vec();
            let mut v = r[rd.clone()].to_vec();
            u[xat - xd.start..xat - xd.start + w].fill(0);
            v[at - rd.start..at - rd.start + w].fill(0);
            if u != v {
                return Err(what("another descriptor"));
            }
        }
    }
    // the end records
    match (&a.end64, &b.end64) {
        (None, None) => {}
        (Some(p), Some(q)) => {
            let off = [(48usize, None)];
            let (u, v) = (masked_at(x, p, &off), masked_at(r, q, &off));
            if u != v {
                return Err("another zip64 end record".into());
            }
            let (l, m) = (a.locator.clone().unwrap(), b.locator.clone().unwrap());
            if masked_8(x, &l) != masked_8(r, &m) {
                return Err("another zip64 locator".into());
            }
        }
        _ => return Err("zip64 records in only one".into()),
    }
    let mut u = x[a.end.clone()].to_vec();
    let mut v = r[b.end.clone()].to_vec();
    u[16..20].fill(0);
    v[16..20].fill(0);
    if u != v {
        return Err("another end record or comment".into());
    }
    Ok(())
}

/// The record `range` of `d` with the 8-byte fields at `fields` zeroed.
pub(super) fn masked_at(d: &[u8], range: &std::ops::Range<usize>, fields: &[(usize, Option<usize>)]) -> Vec<u8> {
    let mut v = d[range.clone()].to_vec();
    for &(f, _) in fields {
        v[f..f + 8].fill(0);
    }
    v
}

/// The zip64 locator `range` of `d` with its offset zeroed.
pub(super) fn masked_8(d: &[u8], range: &std::ops::Range<usize>) -> Vec<u8> {
    masked_at(d, range, &[(8, None)])
}
