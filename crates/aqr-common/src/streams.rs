//! Streams of data and records one after another, as the records of a parse (aqr-lzo, aqr-azo,
//! aqr-lha, aqr-lzma, aqr-rar) keep them: the data of every stream in one input, their records
//! in another, and an index of the two lengths of each in a third.

use crate::varint;

/// The index of streams of data and records of `lens` bytes: for each, the two lengths as
/// varints; empty for a single stream.
pub fn index(lens: &[(usize, usize)]) -> Vec<u8> {
    let mut out = Vec::new();
    if lens.len() > 1 {
        for &(d, r) in lens {
            varint::put(&mut out, d as u64);
            varint::put(&mut out, r as u64);
        }
    }
    out
}

/// The streams that `index` cuts into ([`cut`]): a varint each of their two lengths, one where
/// it is empty.
pub fn streams(index: &[u8]) -> usize {
    match index.is_empty() {
        true => 1,
        false => count(index) / 2,
    }
}

/// The varints of `index`: its bytes that end one (of the high bit clear).
fn count(index: &[u8]) -> usize {
    index.iter().filter(|&&b| b < 0x80).count()
}

/// The data and records of streams, each its own.
pub type Streams<'a> = Vec<(&'a [u8], &'a [u8])>;

/// The data and records of each stream that `index` cuts `data` and `records` into; the error
/// of `corrupt` where the index does not cut them whole. (Generic over the error, so that each
/// module has it as it had its own: a function of aqr-common's own came to more bytes.)
pub fn cut<'a, E>(data: &'a [u8], records: &'a [u8], index: &[u8], corrupt: impl Fn() -> E) -> Result<Streams<'a>, E> {
    if index.is_empty() {
        return Ok(vec![(data, records)]);
    }
    let (mut at, mut d, mut r) = (0, data, records);
    // (reserved for them all: the varints counted, two a stream)
    let mut out = Vec::with_capacity(count(index) / 2);
    while at < index.len() {
        let mut take = |from: &mut &'a [u8]| {
            let n = varint::get(index, &mut at).map_err(|_| corrupt())?;
            let n = usize::try_from(n).ok().filter(|&n| n <= from.len()).ok_or_else(&corrupt)?;
            let (a, b) = from.split_at(n);
            *from = b;
            Ok(a)
        };
        out.push((take(&mut d)?, take(&mut r)?));
    }
    if !d.is_empty() || !r.is_empty() {
        return Err(corrupt());
    }
    Ok(out)
}

// Streams of three parts: the bytes kept before each, its data and its record.

/// A stream of the output: the bytes kept before it, and the bytes of its data and of its
/// record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub kept: usize,
    pub data: usize,
    pub record: usize,
}

/// The index of `parts`: for each, its three lengths as varints.
pub fn index3(parts: &[Part]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in parts {
        varint::put(&mut out, p.kept as u64);
        varint::put(&mut out, p.data as u64);
        varint::put(&mut out, p.record as u64);
    }
    out
}

/// What [`index3`] cuts the inputs into: for each stream, the bytes kept before it, its data and
/// its record; and the bytes kept after the last.
#[allow(clippy::type_complexity)]
pub fn cut3<'a, E>(
    data: &'a [u8],
    records: &'a [u8],
    kept: &'a [u8],
    index: &[u8],
    corrupt: impl Fn() -> E,
) -> Result<(Vec<(&'a [u8], &'a [u8], &'a [u8])>, &'a [u8]), E> {
    let (lens, _) = cut3_lens(index, [kept.len(), data.len(), records.len()], corrupt)?;
    let (mut k, mut d, mut r) = (kept, data, records);
    let mut out = Vec::with_capacity(lens.len());
    for [nk, nd, nr] in lens {
        let take = |from: &mut &'a [u8], n: usize| {
            let (a, b) = from.split_at(n);
            *from = b;
            a
        };
        out.push((take(&mut k, nk), take(&mut d, nd), take(&mut r, nr)));
    }
    Ok((out, k))
}

/// [`cut3`] by lengths alone: of the inputs `lens` (bytes kept, data, records) long, the lengths
/// of each stream's bytes kept, data and record; and of the bytes kept after the last. A plan
/// takes this, as the data may not be at hand when it is made.
pub fn cut3_lens<E>(index: &[u8], lens: [usize; 3], corrupt: impl Fn() -> E) -> Result<(Vec<[usize; 3]>, usize), E> {
    let (mut at, mut left) = (0, lens);
    let mut out = Vec::new();
    while at < index.len() {
        let mut one = [0; 3];
        // (the order of the index: kept, data, record; of the inputs': kept, data, record)
        for (n, left) in one.iter_mut().zip(&mut left) {
            let v = varint::get(index, &mut at).map_err(|_| corrupt())?;
            *n = usize::try_from(v).ok().filter(|&v| v <= *left).ok_or_else(&corrupt)?;
            *left -= *n;
        }
        out.push(one);
    }
    if left[1] != 0 || left[2] != 0 {
        return Err(corrupt());
    }
    Ok((out, left[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_by_index() {
        let (data, records) = (b"aaabbbbb", b"xyyy");
        let cut = |i: &[u8]| cut(data, records, i, || ());
        assert_eq!(cut(&index(&[(8, 4)])), Ok(vec![(&data[..], &records[..])]));
        let i = index(&[(3, 1), (5, 3)]);
        assert_eq!(cut(&i), Ok(vec![(&b"aaa"[..], &b"x"[..]), (&b"bbbbb"[..], &b"yyy"[..])]));
        assert_eq!(cut(&index(&[(3, 1), (4, 3)])), Err(()), "data left");
        assert_eq!(cut(&index(&[(3, 1), (6, 3)])), Err(()), "past the data");
        assert_eq!(cut(&i[..3]), Err(()), "an index cut short");
    }
}
