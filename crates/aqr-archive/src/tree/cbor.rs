use super::*;

/// A CBOR head of major type `major` and argument `v`, in the shortest encoding.
pub fn head(out: &mut Vec<u8>, major: u8, v: u64) {
    let m = major << 5;
    match v {
        0..24 => out.push(m | v as u8),
        24..0x100 => out.extend_from_slice(&[m | 24, v as u8]),
        0x100..0x1_0000 => {
            out.push(m | 25);
            out.extend_from_slice(&(v as u16).to_be_bytes());
        }
        0x1_0000..0x1_0000_0000 => {
            out.push(m | 26);
            out.extend_from_slice(&(v as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
}

/// A CBOR integer (within 64 bits, positive or negative).
pub fn int(out: &mut Vec<u8>, v: i128) {
    if v >= 0 { head(out, 0, v as u64) } else { head(out, 1, (-1 - v) as u64) }
}

/// A CBOR data item, as far as it is read, without allocating but for strings in chunks: strings
/// borrowed from the data, and arrays, maps and tagged items as the bytes of their contents
/// ([`Items`]), checked as they are read first and read again where looked into.
#[derive(Debug, Clone)]
pub enum Cbor<'a> {
    Int(i128),
    Bytes(Cow<'a, [u8]>),
    Text(Cow<'a, [u8]>),
    Array(Items<'a>),
    /// Its keys and values, one after the other.
    Map(Items<'a>),
    Tag(u64, Items<'a>),
    /// Simple values (null among them), and floats by their bits (as keys are told apart).
    Simple(u8),
    Float(u64),
}

/// The items of an array or a map (keys and values, one after the other) or the item of a tag,
/// checked already: `d`, the bytes of all of them (a break after them where of an indefinite
/// length), and their number (`None`: up to the break), each at `depth`.
#[derive(Debug, Clone, Copy)]
pub struct Items<'a> {
    d: &'a [u8],
    n: Option<usize>,
    depth: usize,
}

impl<'a> Items<'a> {
    pub fn iter(self) -> impl Iterator<Item = Cbor<'a>> {
        let (mut at, mut k) = (0, 0);
        std::iter::from_fn(move || {
            if ended(self.d, &mut at, self.n, k) {
                return None;
            }
            k += 1;
            Some(checked_item(self.d, &mut at, self.depth))
        })
    }

    /// Of a map, its pairs.
    pub fn pairs(self) -> impl Iterator<Item = (Cbor<'a>, Cbor<'a>)> {
        let mut items = self.iter();
        std::iter::from_fn(move || Some((items.next()?, items.next().expect("a map of pairs"))))
    }

    /// Of a tag, its item.
    pub(super) fn first(self) -> Cbor<'a> {
        self.iter().next().expect("a tag of an item")
    }
}

impl PartialEq for Cbor<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.order(other) == Ordering::Equal
    }
}

impl Cbor<'_> {
    /// An order of items, the same as `==` where equal: by kind, then by value (arrays, maps
    /// and tags by their items, in turn).
    fn order(&self, other: &Self) -> Ordering {
        use Cbor::*;
        let rank = |c: &Cbor| match c {
            Int(_) => 0,
            Bytes(_) => 1,
            Text(_) => 2,
            Array(_) => 3,
            Map(_) => 4,
            Tag(..) => 5,
            Simple(_) => 6,
            Float(_) => 7,
        };
        let items = |a: Items, b: Items| {
            let (mut a, mut b) = (a.iter(), b.iter());
            loop {
                match (a.next(), b.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(x), Some(y)) => match x.order(&y) {
                        Ordering::Equal => {}
                        o => return o,
                    },
                }
            }
        };
        match (self, other) {
            (Int(a), Int(b)) => a.cmp(b),
            (Bytes(a), Bytes(b)) | (Text(a), Text(b)) => a.cmp(b),
            (Array(a), Array(b)) | (Map(a), Map(b)) => items(*a, *b),
            (Tag(s, a), Tag(t, b)) => s.cmp(t).then_with(|| items(*a, *b)),
            (Simple(a), Simple(b)) => a.cmp(b),
            (Float(a), Float(b)) => a.cmp(b),
            (a, b) => rank(a).cmp(&rank(b)),
        }
    }
}

/// Keys of a map compared with each before as they are added while there are no more than
/// this, and all sorted once read where there are more.
pub(super) const FEW_KEYS: usize = 16;

/// Adds key `k` to `keys`, the keys of a map read so far: a duplicate of one before is a
/// failure, found here while [`FEW_KEYS`] at most, else by [`no_duplicates`] once all are added.
pub(super) fn add_key<'a>(keys: &mut Vec<Cbor<'a>>, k: Cbor<'a>) -> Decoded<()> {
    if keys.len() < FEW_KEYS && keys.contains(&k) {
        return invalid("duplicate keys in the extensible metadata");
    }
    keys.push(k);
    Ok(())
}

/// Whether `keys` (of a map, all of them, by [`add_key`]) are of no duplicates: sorted where
/// there are many.
pub(super) fn no_duplicates(keys: &mut [Cbor]) -> Decoded<()> {
    if keys.len() > FEW_KEYS {
        keys.sort_unstable_by(|a, b| a.order(b));
        if keys.windows(2).any(|w| w[0] == w[1]) {
            return invalid("duplicate keys in the extensible metadata");
        }
    }
    Ok(())
}

/// Maps and arrays nested deeper than this are not read (a resource failure).
pub(super) const CBOR_DEPTH: usize = 64;

/// The head of a CBOR data item at `*at` of `d`, read: its major type, additional information
/// and argument (`None` for an indefinite length).
pub(crate) fn head_of(d: &[u8], at: &mut usize) -> Decoded<(u8, u8, Option<u64>)> {
    let bad = || invalid("bad CBOR in the extensible metadata");
    let Some(&b) = d.get(*at) else { return bad() };
    *at += 1;
    let (major, ai) = (b >> 5, b & 0x1f);
    let arg = match ai {
        0..24 => Some(ai as u64),
        24..28 => {
            let n = 1 << (ai - 24);
            let Some(bytes) = d.get(*at..*at + n) else { return bad() };
            *at += n;
            Some(bytes.iter().fold(0u64, |v, &x| (v << 8) | x as u64))
        }
        31 if matches!(major, 2..=5) => None,
        _ => return bad(),
    };
    Ok((major, ai, arg))
}

/// The number of items (`None`: up to a break) of an array or map of argument `arg` at `at` of
/// `d`: no more than the bytes left.
pub(crate) fn count(d: &[u8], at: usize, arg: Option<u64>) -> Decoded<Option<usize>> {
    match arg {
        Some(n) => usize::try_from(n)
            .ok()
            .filter(|&n| n <= d.len() - at.min(d.len()))
            .map(Some)
            .ok_or_else(|| crate::Failure::Invalid("bad CBOR length".into())),
        None => Ok(None),
    }
}

/// Whether the array or map of `n` items ([`count`]) at `*at` of `d` ends after `k` of them:
/// at a break (passed) where of an indefinite length.
pub(crate) fn ended(d: &[u8], at: &mut usize, n: Option<usize>, k: usize) -> bool {
    match n {
        Some(n) => k == n,
        None if d.get(*at) == Some(&0xff) => {
            *at += 1;
            true
        }
        None => false,
    }
}

/// Goes over the item at `*at` of `d` at `depth` by its heads alone, as an item not read is
/// (spec, "Partial access"): well-formed as far as they tell, but neither its texts nor a map's
/// keys checked.
pub(crate) fn skip(d: &[u8], at: &mut usize, depth: usize) -> Decoded<()> {
    if depth > CBOR_DEPTH {
        return crate::resource("extensible metadata nested too deep");
    }
    let bad = || invalid("bad CBOR in the extensible metadata");
    let (major, ai, arg) = head_of(d, at)?;
    match (major, arg) {
        (0 | 1, Some(_)) => {}
        (2 | 3, Some(n)) => match count(d, *at, Some(n))? {
            Some(n) => *at += n,
            None => unreachable!("a definite length"),
        },
        // (chunks of the same major type, definite each, up to a break)
        (2 | 3, None) => {
            while d.get(*at) != Some(&0xff) {
                match d.get(*at) {
                    Some(&c) if c >> 5 == major && c & 0x1f != 31 => skip(d, at, depth + 1)?,
                    _ => return bad(),
                }
            }
            *at += 1;
        }
        (4 | 5, arg) => {
            let n = count(d, *at, arg)?;
            let mut k = 0;
            while !ended(d, at, n, k) {
                skip(d, at, depth + 1)?;
                if major == 5 {
                    if n.is_none() && d.get(*at) == Some(&0xff) {
                        return bad();
                    }
                    skip(d, at, depth + 1)?;
                }
                k += 1;
            }
        }
        (6, Some(_)) => skip(d, at, depth + 1)?,
        (7, Some(v)) => match ai {
            0..24 | 25..28 => {}
            24 if v >= 32 => {}
            _ => return bad(),
        },
        _ => return bad(),
    }
    Ok(())
}

/// The CBOR data item that is the whole of `d`, as the extensible metadata's are read (what else
/// is of CBOR reads it so: a self-extracting program's settings, aqr-sfx's `config`).
pub fn whole_item(d: &[u8]) -> Decoded<Cbor<'_>> {
    let mut at = 0;
    let c = item(d, &mut at, 0)?;
    if at != d.len() {
        return invalid("bytes after a CBOR data item");
    }
    Ok(c)
}

/// Reads a CBOR data item at `*at` of `d`.
pub(super) fn item<'a>(d: &'a [u8], at: &mut usize, depth: usize) -> Decoded<Cbor<'a>> {
    if depth > CBOR_DEPTH {
        return crate::resource("extensible metadata nested too deep");
    }
    let bad = || invalid::<Cbor>("bad CBOR in the extensible metadata");
    let (major, ai, arg) = head_of(d, at)?;
    let len = |n: u64, at: usize| usize::try_from(n).ok().filter(|&n| n <= d.len() - at.min(d.len()));
    let string = |b: Cow<'a, [u8]>| if major == 2 { Cbor::Bytes(b) } else { Cbor::Text(b) };
    Ok(match (major, arg) {
        (0, Some(v)) => Cbor::Int(v as i128),
        (1, Some(v)) => Cbor::Int(-1 - v as i128),
        (2 | 3, Some(n)) => {
            let Some(n) = len(n, *at) else { return bad() };
            let b = &d[*at..*at + n];
            if major == 3 && std::str::from_utf8(b).is_err() {
                return bad();
            }
            *at += n;
            string(Cow::Borrowed(b))
        }
        // chunks of the same major type, definite each, up to a break
        (2 | 3, None) => {
            let mut b = Vec::new();
            while d.get(*at) != Some(&0xff) {
                let Some(&c) = d.get(*at) else { return bad() };
                if c >> 5 != major || c & 0x1f == 31 {
                    return bad();
                }
                match item(d, at, depth + 1)? {
                    Cbor::Bytes(c) | Cbor::Text(c) => b.extend_from_slice(&c),
                    _ => unreachable!("a chunk of its major type"),
                }
            }
            *at += 1;
            string(Cow::Owned(b))
        }
        (4 | 5, arg) => {
            let n = count(d, *at, arg)?;
            let start = *at;
            let mut k = 0;
            if major == 4 {
                while !ended(d, at, n, k) {
                    item(d, at, depth + 1)?;
                    k += 1;
                }
            } else {
                // where each of a few keys is, each compared with those before as they are read
                // again (without room made for them); the keys of a map of more, all kept
                let (mut few, mut many) = ([0usize; FEW_KEYS], Vec::new());
                while !ended(d, at, n, k) {
                    let key_at = *at;
                    let (key, _) = pair(d, at, depth, n)?;
                    if k < FEW_KEYS {
                        if few[..k].iter().any(|&q| checked_item(d, &mut { q }, depth + 1) == key) {
                            return invalid("duplicate keys in the extensible metadata");
                        }
                        few[k] = key_at;
                    } else {
                        if many.is_empty() {
                            many.extend(few.iter().map(|&q| checked_item(d, &mut { q }, depth + 1)));
                        }
                        many.push(key);
                    }
                    k += 1;
                }
                no_duplicates(&mut many)?;
            }
            // (the items of a map: its keys and values)
            let n = n.map(|n| if major == 4 { n } else { 2 * n });
            let items = Items { d: &d[start..*at], n, depth: depth + 1 };
            if major == 4 { Cbor::Array(items) } else { Cbor::Map(items) }
        }
        (6, Some(tag)) => {
            let start = *at;
            item(d, at, depth + 1)?;
            Cbor::Tag(tag, Items { d: &d[start..*at], n: Some(1), depth: depth + 1 })
        }
        (7, Some(v)) => match ai {
            0..24 => Cbor::Simple(v as u8),
            // (two-byte simple values below 32 are not well-formed)
            24 if v >= 32 => Cbor::Simple(v as u8),
            25..28 => Cbor::Float(v),
            _ => return bad(),
        },
        _ => return bad(),
    })
}

/// The item at `*at` of `d` at `depth`, read by [`item`] already (checked so): read again without
/// checking it, the ends of its arrays, maps and tags found by [`skip`] alone, so that what is
/// under an item is not read again for each item above it (its items read as they are iterated,
/// [`Items::iter`], and its keys as they are compared: a map's keys maps of keys maps, each read
/// again at each level above, took minutes of a few kilobytes).
fn checked_item<'a>(d: &'a [u8], at: &mut usize, depth: usize) -> Cbor<'a> {
    let (major, ai, arg) = head_of(d, at).expect("an item checked");
    let string = |b: Cow<'a, [u8]>| if major == 2 { Cbor::Bytes(b) } else { Cbor::Text(b) };
    match (major, arg) {
        (0, Some(v)) => Cbor::Int(v as i128),
        (1, Some(v)) => Cbor::Int(-1 - v as i128),
        (2 | 3, Some(n)) => {
            let b = &d[*at..*at + n as usize];
            *at += n as usize;
            string(Cow::Borrowed(b))
        }
        (2 | 3, None) => {
            let mut b = Vec::new();
            while d[*at] != 0xff {
                match checked_item(d, at, depth + 1) {
                    Cbor::Bytes(c) | Cbor::Text(c) => b.extend_from_slice(&c),
                    _ => unreachable!("a chunk of its major type"),
                }
            }
            *at += 1;
            string(Cow::Owned(b))
        }
        (4 | 5, arg) => {
            let start = *at;
            let n = count(d, *at, arg).expect("an item checked");
            *at = start - 1 - head_len(ai);
            skip(d, at, depth).expect("an item checked");
            // (the items of a map: its keys and values)
            let n = n.map(|n| if major == 4 { n } else { 2 * n });
            let items = Items { d: &d[start..*at], n, depth: depth + 1 };
            if major == 4 { Cbor::Array(items) } else { Cbor::Map(items) }
        }
        (6, Some(tag)) => {
            let start = *at;
            skip(d, at, depth + 1).expect("an item checked");
            Cbor::Tag(tag, Items { d: &d[start..*at], n: Some(1), depth: depth + 1 })
        }
        (7, Some(v)) => match ai {
            25..28 => Cbor::Float(v),
            _ => Cbor::Simple(v as u8),
        },
        _ => unreachable!("an item checked"),
    }
}

/// The bytes of a head's argument of additional information `ai` (after its first byte).
fn head_len(ai: u8) -> usize {
    match ai {
        24..28 => 1 << (ai - 24),
        _ => 0,
    }
}

/// Reads a pair of a map at `depth` of `n` pairs ([`count`]) at `*at` of `d`.
fn pair<'a>(d: &'a [u8], at: &mut usize, depth: usize, n: Option<usize>) -> Decoded<(Cbor<'a>, Cbor<'a>)> {
    pair_at(d, at, depth, n).map(|(k, v, _)| (k, v))
}

/// [`pair`], and where its value's bytes are.
#[allow(clippy::type_complexity)]
pub(super) fn pair_at<'a>(
    d: &'a [u8],
    at: &mut usize,
    depth: usize,
    n: Option<usize>,
) -> Decoded<(Cbor<'a>, Cbor<'a>, std::ops::Range<usize>)> {
    let k = item(d, at, depth + 1)?;
    if n.is_none() && d.get(*at) == Some(&0xff) {
        return invalid("bad CBOR in the extensible metadata");
    }
    let start = *at;
    let v = item(d, at, depth + 1)?;
    Ok((k, v, start..*at))
}
