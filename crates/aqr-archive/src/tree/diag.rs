use super::*;

/// The name of member `k` of an entry extra (spec, "Extensible metadata").
pub fn entry_key_name(k: i128) -> Option<&'static str> {
    Some(match k {
        CRTIME => "crtime",
        CTIME => "ctime",
        MTIME => "mtime",
        ATIME => "atime",
        ARCTIME => "arctime",
        COMMENT => "comment",
        LINK_GROUP => "link-group",
        REMAINING_SIZE => "remaining-size",
        XATTRS => "xattrs",
        FORKS => "forks",
        WIN_LINK_TYPE => "win-link-type",
        WIN_ATTRS => "win-attrs",
        UNIX_MODE => "unix-mode",
        UNIX_UID => "unix-uid",
        UNIX_GID => "unix-gid",
        UNIX_UNAME => "unix-uname",
        UNIX_GNAME => "unix-gname",
        MAC_FLAGS => "mac-flags",
        ZIP_EXTRAS => "zip-extras",
        _ => return None,
    })
}

/// The name of member `k` of the top-level map of the extensible metadata.
pub fn archive_key_name(k: i128) -> Option<&'static str> {
    match k {
        ARCHIVE_COMMENT => Some("archive-comment"),
        ENTRY_EXTRAS => Some("entry-extras"),
        SEGMENT_STATUS => Some("segment-status"),
        JOURNAL => Some("journal"),
        ARCHIVE_LABEL => Some("archive-label"),
        _ => None,
    }
}

/// Well-formed CBOR data item `d` in diagnostic notation: indefinite lengths as `_`, strings in
/// chunks as `(_ ...)`, byte strings in hexadecimal; strings over `cut` bytes cut there (`...`
/// and how many bytes there are in all).
pub fn diagnostic(d: &[u8], cut: Option<usize>) -> String {
    let mut out = String::new();
    let mut at = 0;
    if diag_item(d, &mut at, cut, &mut out, 0).is_err() || at != d.len() {
        out += " <bad CBOR>";
    }
    out
}

fn diag_item(d: &[u8], at: &mut usize, cut: Option<usize>, out: &mut String, depth: usize) -> Decoded<()> {
    use std::fmt::Write;
    if depth > CBOR_DEPTH {
        return crate::resource("CBOR nested too deep");
    }
    let (major, ai, arg) = head_of(d, at)?;
    let string = |b: &[u8], out: &mut String| {
        let (shown, more) = match cut {
            Some(c) if b.len() > c => (&b[..c], true),
            _ => (b, false),
        };
        if major == 2 {
            out.push_str("h'");
            shown.iter().for_each(|x| _ = write!(out, "{x:02x}"));
            out.push('\'');
        } else {
            let t = String::from_utf8_lossy(shown);
            _ = write!(out, "{t:?}");
        }
        if more {
            _ = write!(out, "...<{} bytes>", b.len());
        }
    };
    match (major, arg) {
        (0, Some(v)) => _ = write!(out, "{v}"),
        (1, Some(v)) => _ = write!(out, "{}", -1 - v as i128),
        (2 | 3, Some(n)) => {
            let n =
                usize::try_from(n).ok().filter(|&n| n <= d.len() - *at).ok_or(crate::Failure::Invalid("".into()))?;
            string(&d[*at..*at + n], out);
            *at += n;
        }
        (2 | 3, None) => {
            out.push_str("(_ ");
            let mut first = true;
            while d.get(*at) != Some(&0xff) {
                if !std::mem::take(&mut first) {
                    out.push_str(", ");
                }
                diag_item(d, at, cut, out, depth + 1)?;
            }
            *at += 1;
            out.push(')');
        }
        (4 | 5, arg) => {
            let n = count(d, *at, arg)?;
            out.push(if major == 4 { '[' } else { '{' });
            if n.is_none() {
                out.push_str("_ ");
            }
            let mut k = 0;
            while !ended(d, at, n, k) {
                if k > 0 {
                    out.push_str(", ");
                }
                diag_item(d, at, cut, out, depth + 1)?;
                if major == 5 {
                    out.push_str(": ");
                    diag_item(d, at, cut, out, depth + 1)?;
                }
                k += 1;
            }
            out.push(if major == 4 { ']' } else { '}' });
        }
        (6, Some(tag)) => {
            _ = write!(out, "{tag}(");
            diag_item(d, at, cut, out, depth + 1)?;
            out.push(')');
        }
        (7, Some(v)) => match ai {
            20 => out.push_str("false"),
            21 => out.push_str("true"),
            22 => out.push_str("null"),
            23 => out.push_str("undefined"),
            0..=24 => _ = write!(out, "simple({v})"),
            25..28 => _ = write!(out, "{}_{}", float_text(ai, v), ai - 24),
            _ => return invalid(""),
        },
        _ => return invalid(""),
    }
    Ok(())
}

/// The text of the float of additional information `ai` (25 to 27: half, single or double
/// precision) and bits `v`: Rust's, but for the names of a NaN and the infinities.
pub(crate) fn float_text(ai: u8, v: u64) -> String {
    let f = match ai {
        25 => half(v as u16),
        26 => f32::from_bits(v as u32) as f64,
        _ => f64::from_bits(v),
    };
    match f {
        f if f.is_nan() => "NaN".into(),
        f if f.is_infinite() => if f > 0.0 { "Infinity" } else { "-Infinity" }.into(),
        f => format!("{f:?}"),
    }
}

/// An IEEE 754 half-precision float's value.
pub(crate) fn half(h: u16) -> f64 {
    let (sign, exp, frac) = (if h >> 15 != 0 { -1.0 } else { 1.0 }, (h >> 10) & 0x1f, (h & 0x3ff) as f64);
    sign * match exp {
        0 => frac * 2f64.powi(-24),
        31 if frac == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        e => (1.0 + frac / 1024.0) * 2f64.powi(e as i32 - 15),
    }
}
