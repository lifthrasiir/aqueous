//! The check of Electron's asar archives ([`asar`]).

use super::*;

/// Electron's asar archives: of the same length and header (all before the data); the bytes that
/// the files take the same (by a reader of the header's JSON of its own); every other byte the
/// same or zero.
pub(in crate::lossy) fn asar(x: &[u8], r: &[u8]) -> Result<(), String> {
    let u32le = |p: usize| x.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let (start, len) = (8 + u32le(4).ok_or("cut")?, u32le(12).ok_or("cut")?);
    if x.len() != r.len() || start > x.len() || 16 + len > start || x[..start] != r[..start] {
        return Err("of another length or header".into());
    }
    let mut live = Vec::new();
    asar_files(&x[16..16 + len], &mut 0, start, x.len(), &mut live, 0)?;
    kept_or_zero(x, r, live)
}

/// The spans of the files of the JSON object at `*p` of `t` (an entry of `files`, or the root),
/// skipping what it does not need, to `out`.
pub(super) fn asar_files(
    t: &[u8],
    p: &mut usize,
    start: usize,
    len: usize,
    out: &mut Vec<std::ops::Range<usize>>,
    depth: usize,
) -> Result<(), String> {
    let bad = || "a header not read".to_string();
    if depth > 1000 {
        return Err(bad());
    }
    let ws = |p: &mut usize| {
        while t.get(*p).is_some_and(|b| b.is_ascii_whitespace()) {
            *p += 1;
        }
    };
    let string = |p: &mut usize| -> Option<Vec<u8>> {
        if t.get(*p) != Some(&b'"') {
            return None;
        }
        let mut s = Vec::new();
        *p += 1;
        loop {
            match *t.get(*p)? {
                b'"' => break,
                b'\\' => {
                    s.push(*t.get(*p + 1)?);
                    *p += 2;
                }
                b => {
                    s.push(b);
                    *p += 1;
                }
            }
        }
        *p += 1;
        Some(s)
    };
    // (the next `"key":` of the object, None at its end)
    let next_key = |p: &mut usize| -> Result<Option<Vec<u8>>, String> {
        loop {
            ws(p);
            match t.get(*p) {
                Some(b'}') => {
                    *p += 1;
                    return Ok(None);
                }
                Some(b',') => {
                    *p += 1;
                    continue;
                }
                _ => {}
            }
            let key = string(p).ok_or_else(bad)?;
            ws(p);
            if t.get(*p) != Some(&b':') {
                return Err(bad());
            }
            *p += 1;
            ws(p);
            return Ok(Some(key));
        }
    };
    // (any value skipped)
    fn skip(t: &[u8], p: &mut usize, depth: usize) -> Option<()> {
        if depth > 1000 {
            return None;
        }
        while t.get(*p).is_some_and(|b| b.is_ascii_whitespace()) {
            *p += 1;
        }
        match *t.get(*p)? {
            b'"' => {
                *p += 1;
                while *t.get(*p)? != b'"' {
                    *p += if t[*p] == b'\\' { 2 } else { 1 };
                }
                *p += 1;
            }
            open @ (b'{' | b'[') => {
                let close = if open == b'{' { b'}' } else { b']' };
                *p += 1;
                loop {
                    while t.get(*p).is_some_and(|b| b.is_ascii_whitespace() || *b == b',' || *b == b':') {
                        *p += 1;
                    }
                    if *t.get(*p)? == close {
                        *p += 1;
                        break;
                    }
                    skip(t, p, depth + 1)?;
                }
            }
            _ => {
                while t.get(*p).is_some_and(|b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace()) {
                    *p += 1;
                }
            }
        }
        Some(())
    }
    ws(p);
    if t.get(*p) != Some(&b'{') {
        return Err(bad());
    }
    *p += 1;
    let (mut size, mut offset, mut unpacked, mut link, mut dir) = (None, None, false, false, false);
    while let Some(key) = next_key(p)? {
        match &key[..] {
            b"files" => {
                dir = true;
                ws(p);
                if t.get(*p) != Some(&b'{') {
                    return Err(bad());
                }
                *p += 1;
                while next_key(p)?.is_some() {
                    asar_files(t, p, start, len, out, depth + 1)?;
                }
            }
            b"size" => {
                let from = *p;
                skip(t, p, depth).ok_or_else(bad)?;
                size = std::str::from_utf8(&t[from..*p]).ok().and_then(|s| s.trim().parse::<usize>().ok());
            }
            b"offset" => offset = string(p).and_then(|s| String::from_utf8(s).ok()?.parse::<usize>().ok()),
            b"unpacked" => {
                unpacked = t[*p..].starts_with(b"true");
                skip(t, p, depth).ok_or_else(bad)?;
            }
            b"link" => {
                link = true;
                skip(t, p, depth).ok_or_else(bad)?;
            }
            _ => skip(t, p, depth).ok_or_else(bad)?,
        }
    }
    if depth > 0 && !dir && !link && !unpacked {
        let (size, offset) = (size.ok_or_else(bad)?, offset.ok_or_else(bad)?);
        let at = start.checked_add(offset).filter(|a| a.checked_add(size).is_some_and(|e| e <= len)).ok_or_else(bad)?;
        out.push(at..at + size);
    }
    Ok(())
}
