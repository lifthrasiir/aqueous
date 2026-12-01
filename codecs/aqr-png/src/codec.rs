//! The parts of a PNG file the formula module works on: the skeleton and the records of
//! the images, and the rebuilding of the file from them.
//!
//! A PNG file's pixel data comes in *images*: the run of IDAT chunks (the default image),
//! and in an APNG every run of fdAT chunks (a frame, whose size its fcTL gives; each fdAT
//! starts with a sequence number). An image's *payload* is the concatenation of its chunks'
//! data (past the sequence numbers): one or more zlib streams (several in Apple's iDOT
//! files). Every image is coded on its own, or against the image of the same index and
//! geometry of a similar file (the *reference*, see [`model::Reference`]), or kept as it is
//! if coding does not make it smaller.
//!
//! See FORMAT.md for the full specification.
//!
//! ```text
//! skeleton: varint chunk count, per chunk: kind, varint length, class (bit 7: CRC follows),
//!   data (plain) or sequence number (fdAT); varint trailer length + trailer
//! record:
//!   0, payload                       -- kept as it is
//!   1, varint length + layout        -- streams, blocks, exceptions, model kind
//!      varint length + headers       -- dynamic Huffman headers (aqr-flate's header coder)
//!      model payload                 -- see model::Recorder::finish
//!   2, as 1                          -- coded against the reference's image
//! ```

use crate::Result;
use crate::model::{self, Geometry, Kind, Span};
use crate::png::{self, Ihdr};
use crate::rans::BitR;
#[cfg(feature = "encode")]
use crate::{Error, rans::BitW};
use aqr_common::varint;
use aqr_flate::bits::BitReader;
#[cfg(feature = "encode")]
use aqr_flate::bits::BitWriter;
use aqr_flate::deflate::{Block, Body, Token};
use aqr_flate::header;

pub fn get_varint(src: &[u8], at: &mut usize) -> Result<u64> {
    varint::get(src, at).map_err(|_| crate::corrupt())
}

pub(crate) fn get_bytes<'a>(src: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8]> {
    aqr_common::cursor::take(src, at, n).map_err(|_| crate::corrupt())
}

/// A record cut where its model payload's two streams start: its *head* (the mode, the layout,
/// the headers, the lengths and the tables: all of a record of mode 0), then the rANS stream,
/// then the raw bits.
#[derive(Clone, Copy)]
pub(crate) struct Rec<'a> {
    pub head: &'a [u8],
    pub st: &'a [u8],
    pub raw: &'a [u8],
}

impl<'a> Rec<'a> {
    /// The record `rec` cut ([`split_record`]).
    pub(crate) fn of(rec: &'a [u8]) -> Result<Rec<'a>> {
        let (head, st, raw) = split_record(rec)?;
        Ok(Rec { head, st, raw })
    }
}

/// The parts of a record of mode 0, 1 or 2 ([`Rec`]).
pub(crate) fn split_record(rec: &[u8]) -> Result<(&[u8], &[u8], &[u8])> {
    match rec.first() {
        Some(0) => return Ok((rec, &[], &[])),
        Some(1 | 2) => {}
        _ => return Err(crate::corrupt()),
    }
    let mut at = 1;
    for _ in 0..2 {
        let n = get_varint(rec, &mut at)? as usize;
        get_bytes(rec, &mut at, n)?;
    }
    let mut lens = [0usize; 3];
    for l in &mut lens {
        *l = get_varint(rec, &mut at)? as usize;
    }
    get_bytes(rec, &mut at, lens[0])?;
    let head = at;
    let st = get_bytes(rec, &mut at, lens[1])?;
    let raw = get_bytes(rec, &mut at, lens[2])?;
    if at != rec.len() {
        return Err(crate::corrupt());
    }
    Ok((&rec[..head], st, raw))
}

/// The inputs of the part module for the records of a file's images: the index of the heads'
/// lengths, the heads, the rANS streams and the raw bits (each image's after the one before).
#[cfg(feature = "encode")]
pub(crate) fn split_records(records: &[Vec<u8>]) -> Result<[Vec<u8>; 4]> {
    let [mut index, mut heads, mut sts, mut raws] = [vec![], vec![], vec![], vec![]];
    for r in records {
        let (head, st, raw) = split_record(r)?;
        varint::put(&mut index, head.len() as u64);
        heads.extend_from_slice(head);
        sts.extend_from_slice(st);
        raws.extend_from_slice(raw);
    }
    Ok([index, heads, sts, raws])
}

/// The index and the records of the whole decoder (index of their lengths, each record in one
/// piece) of the inputs of the part module: [`split_records`] undone.
#[cfg(feature = "encode")]
pub(crate) fn join_records(index: &[u8], heads: &[u8], sts: &[u8], raws: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let (mut at, mut h, mut s, mut r) = (0, 0, 0, 0);
    let (mut index_out, mut records) = (vec![], Vec::with_capacity(heads.len() + sts.len() + raws.len()));
    while at < index.len() {
        let n = get_varint(index, &mut at)? as usize;
        let head = get_bytes(heads, &mut h, n)?;
        records.extend_from_slice(head);
        let mut lens = [0usize; 3];
        if head.first() != Some(&0) {
            let mut k = 1;
            for _ in 0..2 {
                let n = get_varint(head, &mut k)? as usize;
                get_bytes(head, &mut k, n)?;
            }
            for l in &mut lens {
                *l = get_varint(head, &mut k)? as usize;
            }
        }
        records.extend_from_slice(get_bytes(sts, &mut s, lens[1])?);
        records.extend_from_slice(get_bytes(raws, &mut r, lens[2])?);
        varint::put(&mut index_out, (head.len() + lens[1] + lens[2]) as u64);
    }
    if h != heads.len() || s != sts.len() || r != raws.len() {
        return Err(crate::corrupt());
    }
    Ok((index_out, records))
}

fn chunk_crc(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut h = aqr_common::crc32::Hasher::new();
    h.update(kind);
    h.update(data);
    h.finalize()
}

/// How a chunk's data is kept in the skeleton.
pub(crate) const PLAIN: u8 = 0;
/// IDAT: all of the data is image payload.
pub(crate) const IDAT: u8 = 1;
/// fdAT: a sequence number (in the skeleton), then image payload.
pub(crate) const FDAT: u8 = 2;

/// The images of a chunk list: runs of chunks of the same image class, with the geometry
/// their payload has (the IHDR's, or the frame's from the last fcTL), if valid.
pub(crate) fn images<'a>(
    classes: &[u8],
    data: impl Fn(usize) -> &'a [u8],
    kinds: impl Fn(usize) -> [u8; 4],
) -> Vec<(std::ops::Range<usize>, Option<Ihdr>)> {
    let ihdr = if classes.first() == Some(&PLAIN) && &kinds(0) == b"IHDR" { Ihdr::parse(data(0)) } else { None };
    let mut frame: Option<Ihdr> = None;
    // (as many as runs of image chunks)
    let runs = classes.iter().enumerate().filter(|&(i, &c)| c != PLAIN && (i == 0 || classes[i - 1] != c)).count();
    let mut out = Vec::with_capacity(runs);
    let mut i = 0;
    while i < classes.len() {
        let c = classes[i];
        if c == PLAIN {
            if &kinds(i) == b"fcTL" {
                let d = data(i);
                frame = match (ihdr, d.len()) {
                    (Some(h), 26) => Some(Ihdr {
                        width: u32::from_be_bytes(d[4..8].try_into().unwrap()),
                        height: u32::from_be_bytes(d[8..12].try_into().unwrap()),
                        ..h
                    }),
                    _ => None,
                };
            }
            i += 1;
            continue;
        }
        let start = i;
        while i < classes.len() && classes[i] == c {
            i += 1;
        }
        out.push((start..i, if c == IDAT { ihdr } else { frame }));
    }
    out
}

/// A PNG file in parts: the skeleton and the records of the
/// images, in order (each record's first byte being 0, 1 or 2, see FORMAT.md).
#[cfg(feature = "encode")]
pub(crate) struct Parts {
    pub skeleton: Vec<u8>,
    pub records: Vec<Vec<u8>>,
}

/// The classes of chunks.
pub(crate) fn classes(chunks: &[png::Chunk]) -> Vec<u8> {
    chunks
        .iter()
        .map(|c| match &c.kind {
            b"IDAT" => IDAT,
            b"fdAT" if c.data.len() >= 4 => FDAT,
            _ => PLAIN,
        })
        .collect()
}

/// The payload of the image of `chunks` (of class `class`).
pub(crate) fn payload_of(chunks: &[png::Chunk], class: u8) -> Vec<u8> {
    let skip = if class == FDAT { 4 } else { 0 };
    let mut payload = Vec::with_capacity(chunks.iter().map(|c| c.data.len()).sum());
    for c in chunks {
        payload.extend_from_slice(&c.data[skip..]);
    }
    payload
}

/// The images of a reference file (none if it is not a PNG file), in order: their headers, and
/// their references where their payloads parse.
pub(crate) type References = Vec<(Option<Ihdr>, Option<model::Reference>)>;

/// The [`References`] of `file`.
///
/// Its memory: the chunks, their classes and images, the code tables, each image's tokens
/// counted (its payload made and given back at once), the references (each image's made of room
/// for its tokens, its payload made again above it and given back).
pub(crate) fn references(file: &[u8]) -> References {
    let Some((chunks, _)) = png::chunks(file) else { return vec![] };
    let classes = classes(&chunks);
    let imgs = images(&classes, |i| chunks[i].data, |i| chunks[i].kind);
    let mut codes = aqr_flate::inflate::Codes::new();
    let payload = |range: &std::ops::Range<usize>| payload_of(&chunks[range.clone()], classes[range.start]);
    let counts: Vec<Option<usize>> = (imgs.iter())
        .map(|(range, ih)| ih.and_then(|_| model::Reference::count(&payload(range), &mut codes).ok()))
        .collect();
    let mut out = Vec::with_capacity(imgs.len());
    for ((range, ih), n) in imgs.iter().zip(counts) {
        let r = n.and_then(|n| {
            let mut r = model::Reference::with_capacity(n);
            r.fill(&payload(range), &mut codes).ok()?;
            Some(r)
        });
        out.push((*ih, r));
    }
    out
}

/// The reference of an image of header `ih` in a reference's image (`img`, of
/// [`References`]), if both have a header of the same geometry and the reference's payload
/// parses.
fn reference_of<'r>(
    ih: &Option<Ihdr>,
    img: Option<&'r (Option<Ihdr>, Option<model::Reference>)>,
) -> Option<&'r model::Reference> {
    let (Some(a), Some((Some(b), r))) = (ih, img) else { return None };
    let geometry = |h: &Ihdr| (h.width, h.height, h.depth, h.color, h.interlace);
    (geometry(a) == geometry(b)).then_some(r.as_ref()).flatten()
}

/// The parts of `file`, as a PNG file with its images coded where that makes them smaller,
/// against those of `refs` (a reference file's) where that makes them smaller still. With
/// `alone`, the records of the images coded alone, which are not coded again; without, the
/// images coded against a reference are coded alone too only `also_alone` (else only where
/// they cannot be coded against it).
#[cfg(feature = "encode")]
fn parts(
    file: &[u8],
    threads: usize,
    refs: Option<&References>,
    alone: Option<&[&[u8]]>,
    also_alone: bool,
) -> Result<Parts> {
    let (chunks, trailer) = png::chunks(file).ok_or(Error::Unsupported("not a PNG file"))?;
    let classes = classes(&chunks);

    // Skeleton: everything but the image payloads.
    let mut sk = vec![];
    varint::put(&mut sk, chunks.len() as u64);
    for (c, &class) in chunks.iter().zip(&classes) {
        sk.extend_from_slice(&c.kind);
        varint::put(&mut sk, c.data.len() as u64);
        if chunk_crc(&c.kind, c.data) == c.crc {
            sk.push(class);
        } else {
            sk.push(class | 0x80);
            sk.extend_from_slice(&c.crc.to_be_bytes());
        }
        match class {
            PLAIN => sk.extend_from_slice(c.data),
            FDAT => sk.extend_from_slice(&c.data[..4]),
            _ => {}
        }
    }
    varint::put(&mut sk, trailer.len() as u64);
    sk.extend_from_slice(trailer);

    let imgs = images(&classes, |i| chunks[i].data, |i| chunks[i].kind);
    if alone.is_some_and(|a| a.len() != imgs.len()) {
        return Err(Error::Unsupported("records alone of other images"));
    }
    let image = |i: usize, threads: usize| {
        let (range, ih) = &imgs[i];
        let r = reference_of(ih, refs.and_then(|r| r.get(i)));
        image_rec(&chunks[range.clone()], classes[range.start], ih, threads, r, alone.map(|a| a[i]), also_alone)
    };
    // Below this size there is nothing worth a thread to overlap.
    let records = if threads > 1 && file.len() >= PAR_MIN.get() {
        // The images (each into a record of its own) in parallel.
        let workers = threads.min(imgs.len()).max(1);
        // Threads left over from the images go to each image's own parallel steps.
        let inner = (threads / workers).max(1);
        aqr_common::pool::par_map(imgs.len(), workers, |i| image(i, inner))
    } else {
        (0..imgs.len()).map(|i| image(i, 1)).collect()
    };
    Ok(Parts { skeleton: sk, records })
}

/// The record of the image of `chunks` (of class `class`): coded if it has a header and
/// coding makes it smaller (against `reference` if given and smaller still), else the
/// payload as it is. `alone` is the record coded alone, if known; else, against a reference,
/// it is coded alone too only `also_alone`, or where it cannot be coded against it.
#[cfg(feature = "encode")]
fn image_rec(
    chunks: &[png::Chunk],
    class: u8,
    ih: &Option<Ihdr>,
    threads: usize,
    reference: Option<&model::Reference>,
    alone: Option<&[u8]>,
    also_alone: bool,
) -> Vec<u8> {
    let payload = payload_of(chunks, class);
    let code_alone = |rec: &mut Vec<u8>| {
        ih.as_ref().is_some_and(|ih| image_record(ih, &payload, threads, None, rec).is_ok())
            && rec.len() <= payload.len()
    };
    let later = alone.is_none() && !also_alone && ih.is_some() && reference.is_some();
    let mut rec = vec![];
    let mut coded = match alone {
        Some(a) => {
            rec = a.to_vec();
            a.first() == Some(&1)
        }
        None if later => false,
        None => code_alone(&mut rec),
    };
    if let (Some(ih), Some(r)) = (ih, reference) {
        let mut against = vec![];
        if image_record(ih, &payload, threads, Some(r), &mut against).is_ok()
            && against.len() <= payload.len()
            && (!coded || against.len() < rec.len())
        {
            (rec, coded) = (against, true);
        }
    }
    if !coded && later {
        rec.clear();
        coded = code_alone(&mut rec);
    }
    if !coded {
        rec.clear();
        rec.push(0);
        rec.extend_from_slice(&payload);
    }
    if crate::DEBUG.get() {
        eprintln!(
            "image {class} payload {} -> record {} ({})",
            payload.len(),
            rec.len(),
            if coded { "coded" } else { "kept" }
        );
    }
    rec
}

/// The parts of `file` for a formula, if it is a PNG file and any image is coded (see
/// [`crate::formula`]), against `refs` if given, with the records coded `alone` if known
/// (else coded alone `also_alone`, as [`parts`]).
#[cfg(feature = "encode")]
pub(crate) fn formula_parts(
    file: &[u8],
    threads: usize,
    refs: Option<&References>,
    alone: Option<&[&[u8]]>,
    also_alone: bool,
) -> Option<Parts> {
    let parts = parts(file, threads, refs, alone, also_alone).ok()?;
    parts.records.iter().any(|r| r[0] != 0).then_some(parts)
}

aqr_common::zopt! {
    /// Files smaller than this are handled on one thread whatever the thread count.
    static PAR_MIN: Opt<usize> = Opt::size("png:par-min", 1 << 16, "files smaller are handled on one thread");
}

/// The layout codes the data length in 32 bits.
#[cfg(feature = "encode")]
fn check_data_len(len: usize) -> Result<()> {
    if len as u64 > u64::from(u32::MAX) {
        return Err(Error::Unsupported("image data of 4 GiB or more"));
    }
    Ok(())
}

/// Appends the record of a coded image to `rec`, against `reference` if given.
#[cfg(feature = "encode")]
fn image_record(
    ih: &Ihdr,
    payload: &[u8],
    threads: usize,
    reference: Option<&model::Reference>,
    rec: &mut Vec<u8>,
) -> Result<()> {
    let g = Geometry::new(ih).ok_or(Error::Unsupported("bad image header"))?;
    let kind = if ih.depth == 8 && matches!(ih.color, 0 | 2 | 4 | 6) { Kind::Image } else { Kind::Bytes };
    let enc = model::encode_threads(kind, &g, payload, threads, reference)?;
    check_data_len(enc.len)?;
    if crate::DEBUG.get() {
        eprintln!("  {} zlib streams, {} bytes of data", enc.streams.len(), enc.len);
    }
    write_record(kind, enc, threads, rec);
    Ok(())
}

/// Appends the coded record of `enc` to `rec` (of kind 2 if it has the tables of coding
/// against a reference, else 1).
#[cfg(feature = "encode")]
fn write_record(kind: Kind, enc: model::Encoded, threads: usize, rec: &mut Vec<u8>) {
    // Layout.
    let mut lw = BitW::default();
    lw.bits(1, (kind == Kind::Bytes) as u32);
    lw.gamma(enc.len as u32);
    lw.gamma(enc.streams.len() as u32 - 1);
    for c in &enc.streams {
        lw.bits(8, c.zhdr[0] as u32);
        lw.bits(8, c.zhdr[1] as u32);
        let blocks = &c.stream.blocks;
        lw.gamma(blocks.len() as u32);
        let std_last = blocks.iter().enumerate().all(|(i, b)| b.last == (i + 1 == blocks.len()));
        lw.bits(1, std_last as u32);
        let mut prev_count = 0usize;
        for (i, b) in blocks.iter().enumerate() {
            if !std_last {
                lw.bits(1, b.last as u32);
            }
            lw.bits(2, b.body.btype() as u32);
            match b.body {
                Body::Stored { pad, len } => {
                    lw.bits(8, pad as u32);
                    lw.bits(16, len as u32);
                }
                _ => {
                    let count = c.starts[i + 1] - c.starts[i];
                    // The same count as the previous block is common (encoders' buffers).
                    if count == prev_count {
                        lw.bits(1, 1);
                    } else {
                        lw.bits(1, 0);
                        lw.gamma(count as u32);
                    }
                    prev_count = count;
                }
            }
        }
        lw.bits(8, c.stream.tail_pad as u32);
        lw.gamma(c.stream.trailing.len() as u32);
        for &b in &c.stream.trailing {
            lw.bits(8, b as u32);
        }
    }
    // Matches of length 258 sent as 284 + 31.
    lw.gamma(enc.alts.len() as u32);
    let mut last = 0;
    for &i in &enc.alts {
        lw.gamma((i - last) as u32);
        last = i;
    }

    // Headers.
    let mut hw = BitWriter::new();
    let mut recipe = header::Recipe::default();
    for c in &enc.streams {
        for (b, (lf, df)) in c.stream.blocks.iter().zip(&c.freqs) {
            if let Body::Dynamic { header: h, .. } = &b.body {
                header::write(&mut hw, lf, df, h, &mut recipe);
            }
        }
    }
    let pad = hw.pad_len();
    hw.bits(pad, 0);
    let headers = hw.finish();
    let layout = lw.finish();

    rec.push(if enc.rec.tables == model::TABLES_REF { 2 } else { 1 });
    for part in [&layout, &headers] {
        varint::put(rec, part.len() as u64);
        rec.extend_from_slice(part);
    }
    enc.rec.finish_threads(rec, threads);
}

/// The chunks of a file without its image payloads, as the skeleton gives them.
pub(crate) struct Skeleton<'a> {
    pub(crate) chunks: Vec<SkChunk<'a>>,
    pub(crate) classes: Vec<u8>,
    pub(crate) trailer: &'a [u8],
    /// The images, as in [`images`].
    pub images: Vec<(std::ops::Range<usize>, Option<Ihdr>)>,
}

pub(crate) struct SkChunk<'a> {
    pub(crate) kind: [u8; 4],
    pub(crate) len: usize,
    pub(crate) crc: Option<u32>,
    /// The whole data (plain chunks) or the sequence number (fdAT).
    pub(crate) data: &'a [u8],
}

impl<'a> Skeleton<'a> {
    /// The length of the file: the signature, the chunks with their lengths, kinds and CRCs, and the trailer.
    ///
    /// None where it does not fit 64 bits (the sums of damaged lengths would wrap, and pass for a
    /// length they are not).
    pub(crate) fn file_len(&self) -> Option<u64> {
        let chunks = self.chunks.iter().try_fold(0u64, |a, c| a.checked_add(c.len as u64)?.checked_add(12))?;
        chunks.checked_add(8 + self.trailer.len() as u64)
    }

    pub(crate) fn parse(sk: &'a [u8]) -> Result<Skeleton<'a>> {
        let mut k = 0;
        let nchunks = get_varint(sk, &mut k)? as usize;
        // (exactly as many: a chunk takes 6 bytes at least)
        if nchunks > sk.len() / 6 {
            return Err(crate::corrupt());
        }
        let mut chunks = Vec::with_capacity(nchunks);
        let mut classes = Vec::with_capacity(nchunks);
        for _ in 0..nchunks {
            let kind: [u8; 4] = get_bytes(sk, &mut k, 4)?.try_into().unwrap();
            let len = get_varint(sk, &mut k)? as usize;
            let flags = *sk.get(k).ok_or_else(crate::corrupt)?;
            k += 1;
            let crc = if flags & 0x80 != 0 {
                Some(u32::from_be_bytes(get_bytes(sk, &mut k, 4)?.try_into().unwrap()))
            } else {
                None
            };
            let class = flags & 0x7f;
            let data = match class {
                PLAIN => get_bytes(sk, &mut k, len)?,
                FDAT if len >= 4 => get_bytes(sk, &mut k, 4)?,
                IDAT => &[][..],
                _ => return Err(crate::corrupt()),
            };
            chunks.push(SkChunk { kind, len, crc, data });
            classes.push(class);
        }
        let tlen = get_varint(sk, &mut k)? as usize;
        let trailer = get_bytes(sk, &mut k, tlen)?;
        if k != sk.len() {
            return Err(crate::corrupt());
        }
        let images = images(&classes, |i| chunks[i].data, |i| chunks[i].kind);
        Ok(Skeleton { chunks, classes, trailer, images })
    }

    /// The file, given the records of its images in order and the reference file's images if
    /// any; and, if `keep`, its own as a reference file (as [`references`] of the file).
    #[cfg(test)]
    pub(crate) fn rebuild(
        &self,
        recs: &[Rec],
        threads: usize,
        refs: Option<&References>,
        keep: bool,
    ) -> Result<(Vec<u8>, Option<References>)> {
        self.rebuild_with(recs, threads, refs, keep, false)
    }

    /// [`Skeleton::rebuild`], the file of room for a byte after it where `tail` (as a task gives
    /// it).
    pub(crate) fn rebuild_with(
        &self,
        recs: &[Rec],
        threads: usize,
        refs: Option<&References>,
        keep: bool,
        tail: bool,
    ) -> Result<(Vec<u8>, Option<References>)> {
        let (cs, classes, imgs) = (&self.chunks, &self.classes, &self.images);
        if recs.len() != imgs.len() {
            return Err(crate::corrupt());
        }
        // (the sums of the chunks' lengths are made once they are known not to wrap)
        let total = usize::try_from(self.file_len().ok_or_else(crate::corrupt)?).map_err(|_| crate::corrupt())?;
        let img_len = |range: &std::ops::Range<usize>| {
            let skip = if classes[range.start] == FDAT { 4 } else { 0 };
            cs[range.clone()].iter().map(|c| c.len - skip).sum::<usize>()
        };
        let lens: Vec<usize> = imgs.iter().map(|i| img_len(&i.0)).collect();
        let q = Payloads { recs, lens: &lens, imgs, refs, keep, inner: 1 };
        // each image's payload, and its own reference
        let mut payloads: Vec<Vec<u8>> = Vec::with_capacity(imgs.len());
        let mut own: Option<References> = keep.then(|| Vec::with_capacity(imgs.len()));
        if threads > 1 && imgs.len() > 1 {
            let workers = threads.min(imgs.len());
            let inner = (threads / workers).max(1);
            // (as tasks on WebAssembly: each the payload, its reference's positions and tokens
            // (in the payload's room), and a 0; or a 1; of what the images' records, lengths and
            // references hold alone)
            let q = Payloads { inner, ..q };
            aqr_common::pool::par_each_apart_with(
                imgs.len(),
                workers,
                2,
                &q,
                Payloads::task,
                || {},
                |i, mut b| {
                    let n = img_len(&imgs[i].0);
                    if b.last() != Some(&0) || b.len() < 1 + n || (b.len() - 1 - n) % 9 != 0 {
                        return Err(crate::corrupt());
                    }
                    if let Some(own) = &mut own {
                        let r = model::Reference::get_fixed(&b[n..b.len() - 1]);
                        own.push((imgs[i].1, imgs[i].1.and(Some(r))));
                    }
                    b.truncate(n);
                    payloads.push(b);
                    Ok(())
                },
            )?;
        } else {
            for (i, img) in imgs.iter().enumerate() {
                let (p, r) = q.payload(i, threads)?;
                if let Some(own) = &mut own {
                    own.push((img.1, r));
                }
                payloads.push(p);
            }
        }

        // Reassemble the file.
        let mut out = Vec::with_capacity(total + tail as usize);
        out.extend_from_slice(&png::SIGNATURE);
        let mut img = 0;
        let mut pa = 0;
        for (i, c) in cs.iter().enumerate() {
            out.extend_from_slice(&(c.len as u32).to_be_bytes());
            out.extend_from_slice(&c.kind);
            let start = out.len();
            match classes[i] {
                PLAIN => out.extend_from_slice(c.data),
                class => {
                    while img < imgs.len() && imgs[img].0.end <= i {
                        img += 1;
                        pa = 0;
                    }
                    if class == FDAT {
                        out.extend_from_slice(c.data);
                    }
                    let n = c.len - if class == FDAT { 4 } else { 0 };
                    let p = payloads.get(img).ok_or_else(crate::corrupt)?;
                    out.extend_from_slice(p.get(pa..pa + n).ok_or_else(crate::corrupt)?);
                    pa += n;
                }
            }
            let crc = c.crc.unwrap_or_else(|| chunk_crc(&c.kind, &out[start..]));
            out.extend_from_slice(&crc.to_be_bytes());
        }
        out.extend_from_slice(self.trailer);
        Ok((out, own))
    }
}

/// What the task of an image reads ([`Skeleton::rebuild_with`]): the images' records, payload
/// lengths and headers, the reference file's images, and how to run.
#[derive(Clone, Copy)]
struct Payloads<'a> {
    recs: &'a [Rec<'a>],
    lens: &'a [usize],
    imgs: &'a [(std::ops::Range<usize>, Option<Ihdr>)],
    refs: Option<&'a References>,
    keep: bool,
    /// The threads of each image's own work.
    inner: usize,
}

impl Payloads<'_> {
    /// The payload of image `i`, and its own reference if kept.
    fn payload(&self, i: usize, threads: usize) -> Result<(Vec<u8>, Option<model::Reference>)> {
        let ih = &self.imgs[i].1;
        let rec = self.recs[i];
        let r = if rec.head.first() == Some(&2) { reference_of(ih, self.refs.and_then(|r| r.get(i))) } else { None };
        image_payload(rec, self.lens[i], ih, threads, r, self.keep)
    }

    /// Image `i`'s payload as a task gives it: its reference's positions and tokens in its
    /// room, and a 0; or a 1.
    fn task(&self, i: usize) -> Vec<u8> {
        match self.payload(i, self.inner) {
            Ok((mut p, r)) => {
                if let Some(r) = r {
                    r.put_fixed(&mut p);
                }
                p.push(0);
                p
            }
            Err(_) => vec![1],
        }
    }
}

// SAFETY: the records' slices, and the vectors of the references
unsafe impl aqr_api::region::Region for Payloads<'_> {
    fn indirect(&self, r: &mut aqr_api::region::Regions) {
        r.of(self.recs);
        r.of(self.lens);
        r.of(self.imgs);
        self.refs.indirect(r);
    }
}

// SAFETY: its slices
unsafe impl aqr_api::region::Region for Rec<'_> {
    fn indirect(&self, r: &mut aqr_api::region::Regions) {
        r.of(self.head);
        r.of(self.st);
        r.of(self.raw);
    }
}

/// The payload (of `len` bytes) an image's record gives (`reference`: the reference of the
/// image, for a record coded against it); and, if `keep`, the image's own as a reference (as
/// [`references`] makes it).
fn image_payload(
    rec: Rec,
    len: usize,
    ih: &Option<Ihdr>,
    threads: usize,
    reference: Option<&model::Reference>,
    keep: bool,
) -> Result<(Vec<u8>, Option<model::Reference>)> {
    let (payload, own) = match rec.head.first() {
        Some(0) if rec.head.len() == len + 1 => {
            // (and room for a byte after it, as a task gives it; where kept as a reference, of
            // its tokens counted first, the reference and its room in the payload made of them)
            if keep && ih.is_some() {
                let mut codes = aqr_flate::inflate::Codes::new();
                let k = model::Reference::count(&rec.head[1..], &mut codes).ok();
                let mut p = Vec::with_capacity(len + 1 + 9 * k.unwrap_or(0));
                p.extend_from_slice(&rec.head[1..]);
                let r = k.and_then(|k| model::Reference::parse_in(&p, &mut codes, k).ok());
                return Ok((p, r));
            }
            let mut p = Vec::with_capacity(len + 1);
            p.extend_from_slice(&rec.head[1..]);
            (p, None)
        }
        Some(&k @ (1 | 2)) => {
            let ih = ih.as_ref().ok_or_else(crate::corrupt)?;
            let g = Geometry::new(ih).ok_or_else(crate::corrupt)?;
            let reference = if k == 2 { Some(reference.ok_or_else(crate::corrupt)?) } else { None };
            rebuild(&g, &rec.head[1..], rec.st, rec.raw, len, threads, reference, keep)?
        }
        _ => return Err(crate::corrupt()),
    };
    if payload.len() != len {
        return Err(crate::corrupt());
    }
    // (that of a payload kept as it is parsed, as of a reference file)
    let own = match own {
        Some(r) => Some(r),
        None if keep && ih.is_some() => model::Reference::parse(&payload).ok(),
        None => None,
    };
    Ok((payload, own))
}

/// One stream's structure as the layout gives it.
pub(crate) struct StreamLayout {
    zhdr: [u8; 2],
    blocks: Vec<Block>,
    tail_pad: u8,
    trailing: Vec<u8>,
}

/// An image's layout as the record gives it: its model's kind and the bytes of data it covers,
/// each stream's blocks, the spans the model codes (blocks of tokens, or of stored bytes), and
/// the tokens (by index) of the matches of length 258 sent as 284 + 31.
pub(crate) struct Layout {
    pub kind: Kind,
    pub n: usize,
    pub streams: Vec<StreamLayout>,
    pub spans: Vec<Span>,
    pub alts: Vec<usize>,
}

/// The layout the bytes `layout` of a record hold (read twice: the blocks counted, then the
/// streams and spans made of exactly as many).
pub(crate) fn parse_layout(layout: &[u8]) -> Result<Layout> {
    let (mut streams, mut spans) = (Vec::new(), Vec::new());
    let mut r = BitR::new(layout);
    let (mut kind, mut n) = (Kind::Image, 0);
    for fill in [false, true] {
        r = BitR::new(layout);
        kind = if r.bits(1) == 1 { Kind::Bytes } else { Kind::Image };
        n = r.gamma()? as usize;
        let nstreams = r.gamma()? as usize + 1;
        if nstreams > layout.len() {
            return Err(crate::corrupt());
        }
        if fill {
            streams.reserve_exact(nstreams);
        }
        let mut total = 0usize;
        for _ in 0..nstreams {
            let zhdr = [r.bits(8) as u8, r.bits(8) as u8];
            let nblocks = r.gamma()? as usize;
            if nblocks > layout.len() * 8 {
                return Err(crate::corrupt());
            }
            total += nblocks;
            let std_last = r.bits(1) == 1;
            let mut blocks = Vec::with_capacity(if fill { nblocks } else { 0 });
            let mut prev_count = 0usize;
            for i in 0..nblocks {
                let last = if std_last { i + 1 == nblocks } else { r.bits(1) == 1 };
                let (body, span) = match r.bits(2) {
                    0 => {
                        let pad = r.bits(8) as u8;
                        let len = r.bits(16) as u16;
                        (Body::Stored { pad, len }, Span::Stored(len as usize))
                    }
                    t @ (1 | 2) => {
                        let count = if r.bits(1) == 1 { prev_count } else { r.gamma()? as usize };
                        prev_count = count;
                        match t {
                            1 => (Body::Fixed { tokens: vec![] }, Span::Tokens(count)),
                            _ => (Body::Dynamic { header: Default::default(), tokens: vec![] }, Span::Tokens(count)),
                        }
                    }
                    _ => return Err(crate::corrupt()),
                };
                if fill {
                    blocks.push(Block { last, body });
                    spans.push(span);
                }
                if r.overrun() {
                    return Err(crate::corrupt());
                }
            }
            let tail_pad = r.bits(8) as u8;
            let ntrail = r.gamma()? as usize;
            if ntrail > layout.len() * 8 {
                return Err(crate::corrupt());
            }
            if fill {
                let trailing: Vec<u8> = (0..ntrail).map(|_| r.bits(8) as u8).collect();
                streams.push(StreamLayout { zhdr, blocks, tail_pad, trailing });
            } else {
                for _ in 0..ntrail {
                    r.bits(8);
                }
            }
        }
        if !fill {
            spans.reserve_exact(total);
        }
    }
    let nalts = r.gamma()? as usize;
    if nalts > layout.len() * 8 {
        return Err(crate::corrupt());
    }
    let mut alts = Vec::with_capacity(nalts);
    let mut last = 0usize;
    for _ in 0..nalts {
        last += r.gamma()? as usize;
        alts.push(last);
    }
    if r.overrun() {
        return Err(crate::corrupt());
    }

    Ok(Layout { kind, n, streams, spans, alts })
}

/// Rebuilds a coded image's payload (of `len` bytes, if the record is right) from its record
/// (past the mode byte), against `reference` if it is coded against one; and, if `keep`, the
/// image's own reference (that [`model::Reference::parse`] gives of the payload).
#[allow(clippy::too_many_arguments)]
fn rebuild(
    g: &Geometry,
    rec: &[u8],
    st: &[u8],
    raw: &[u8],
    len: usize,
    threads: usize,
    reference: Option<&model::Reference>,
    keep: bool,
) -> Result<(Vec<u8>, Option<model::Reference>)> {
    let mut at = 0;
    let part = |at: &mut usize| -> Result<&[u8]> {
        let n = get_varint(rec, at)? as usize;
        get_bytes(rec, at, n)
    };
    let layout = part(&mut at)?;
    let headers = part(&mut at)?;
    let Layout { kind, n, streams, spans, alts } = parse_layout(layout)?;
    // (a deflate stream is 1032 times its length at most)
    if n as u64 > 1032 * len as u64 + 4096 {
        return Err(crate::corrupt());
    }
    if !g.reachable(len) {
        return Err(crate::corrupt());
    }

    let ntok: usize = spans.iter().map(|s| if let Span::Tokens(c) = s { *c } else { 0 }).sum();
    if ntok > n {
        return Err(crate::corrupt());
    }
    // (and a token takes a bit of the stream at least)
    if ntok as u64 > 8 * len as u64 {
        return Err(crate::corrupt());
    }
    let tables = if reference.is_some() { model::TABLES_REF } else { model::TABLES };
    let player = model::Player::from_head(rec, &mut at, st, raw, tables)?;
    if at != rec.len() {
        return Err(crate::corrupt());
    }

    // The streams are written block by block as the model gives them: on this thread, or
    // on another one as this one decodes. (The writer reserves room for the longest codes
    // of a block's tokens ahead.)
    let most = spans.iter().map(|s| if let Span::Tokens(c) = *s { c } else { 0 }).max().unwrap_or(0);
    // (and room for the reference kept, 9 bytes a token, as a task gives it with the payload)
    let mut emit = Payload::new(streams, alts, headers, payload_room(len, most, keep.then_some(ntok)))?;
    // (positions as the reference's are 32-bit)
    let mut own = (keep && n <= u32::MAX as usize).then(|| model::Reference::with_capacity(ntok));
    // (the writer on a worker of the pool, if one is free)
    let writer = (threads > 1 && n >= PAR_MIN.get()).then(|| aqr_common::pool::reserve(1)).filter(|w| !w.is_empty());
    if let Some(writer) = writer {
        /// A block's tokens and frequencies, and the bytes of a stored block.
        type Msg = (Vec<Token>, model::Freqs, Vec<u8>);
        let (tx, rx) = std::sync::mpsc::sync_channel::<Msg>(PIPE_DEPTH);
        let (back, spare) = std::sync::mpsc::channel::<Vec<Token>>();
        let (dec, written) = aqr_common::pool::scope_in(writer, |sc| {
            let writer = sc.spawn(move || {
                for (toks, freqs, bytes) in rx {
                    let (mut toks, mut freqs) = (toks, freqs);
                    emit.block(&mut toks, &mut freqs, &bytes)?;
                    // The decoder may be done already.
                    let _ = back.send(toks);
                }
                emit.finish()
            });
            // Where the span starts.
            let mut p = 0usize;
            let mut send = |toks: &mut [Token], freqs: &mut model::Freqs, data: &[u8], from: usize| {
                if let Some(r) = &mut own {
                    r.span(toks, from + data.len());
                }
                let mut v = spare.try_recv().unwrap_or_default();
                v.clear();
                v.extend_from_slice(toks);
                // Only a stored block's bytes are wanted (and they are all the new ones).
                let bytes = if toks.is_empty() {
                    p.checked_sub(from).and_then(|i| data.get(i..)).ok_or_else(crate::corrupt)?.to_vec()
                } else {
                    vec![]
                };
                p = from + data.len();
                tx.send((v, *freqs, bytes)).map_err(|_| crate::corrupt())
            };
            let dec = model::decode(&player, kind, g, &spans, n, reference, &mut send);
            drop(tx);
            (dec, writer.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
        });
        // The writer's error first: the decoder's may only be that it stopped.
        let (out, pos) = written?;
        dec?;
        if pos != n {
            return Err(crate::corrupt());
        }
        Ok((out, own))
    } else {
        model::decode(&player, kind, g, &spans, n, reference, &mut |toks, freqs, data, from| {
            if let Some(r) = &mut own {
                r.span(toks, from + data.len());
            }
            // The data from where the block starts (none needed but a stored block's).
            let rest = emit.at().checked_sub(from).and_then(|i| data.get(i..)).unwrap_or_default();
            emit.block(toks, freqs, rest)
        })?;
        let (out, pos) = emit.finish()?;
        if pos != n {
            return Err(crate::corrupt());
        }
        Ok((out, own))
    }
}

/// Bytes of the payload of an image of `len` bytes, of blocks of `most` tokens at most: what
/// writing reserves past it, and a reference of `kept` tokens and a byte after it.
pub(crate) fn payload_room(len: usize, most: usize, kept: Option<usize>) -> usize {
    len + 6 * most + 64 + kept.map_or(0, |k| 9 * k)
}

/// Blocks in flight between the model and the writer.
const PIPE_DEPTH: usize = 4;

/// Where a payload's bytes go as they are written, instead of being kept: each piece in order.
pub(crate) trait Drain {
    fn put(&mut self, d: &[u8]) -> Result<()>;
}

/// No drain: the payload is kept (and the payload is `Send`).
pub(crate) struct Kept;

impl Drain for Kept {
    fn put(&mut self, _: &[u8]) -> Result<()> {
        unreachable!("a payload that is kept")
    }
}

/// Writes an image's streams block by block, as the model decodes them.
pub(crate) struct Payload<'a, D = Kept> {
    streams: Vec<StreamLayout>,
    /// The stream being written, its next block, and its writer (appending to the payload).
    si: usize,
    bi: usize,
    w: Option<aqr_flate::write::Writer>,
    out: Vec<u8>,
    /// Data bytes of the streams written.
    done: usize,
    /// Tokens of the blocks written, and the next of `alts` (token indices of matches of
    /// length 258 sent as 284 + 31).
    t0: usize,
    alts: Vec<usize>,
    ai: usize,
    hr: BitReader<'a>,
    recipe: header::Recipe,
    /// Where the bytes go as they are written (else they are kept in `out`), and the room
    /// that a block takes there.
    drain: Option<(D, usize)>,
}

impl<'a> Payload<'a, Kept> {
    /// `cap`: room for the payload, if the data is right.
    fn new(streams: Vec<StreamLayout>, alts: Vec<usize>, headers: &'a [u8], cap: usize) -> Result<Payload<'a>> {
        Self::with(streams, alts, headers, cap, None)
    }
}

impl<'a, D: Drain> Payload<'a, D> {
    /// A payload whose bytes go to `drain` as they are written, a block's at a time, of room
    /// for a block of `block` bytes at most.
    pub(crate) fn draining(
        streams: Vec<StreamLayout>,
        alts: Vec<usize>,
        headers: &'a [u8],
        block: usize,
        drain: D,
    ) -> Result<Payload<'a, D>> {
        Self::with(streams, alts, headers, 0, Some((drain, block)))
    }

    fn with(
        streams: Vec<StreamLayout>,
        alts: Vec<usize>,
        headers: &'a [u8],
        cap: usize,
        drain: Option<(D, usize)>,
    ) -> Result<Payload<'a, D>> {
        let mut e = Payload {
            streams,
            si: 0,
            bi: 0,
            w: None,
            out: Vec::with_capacity(cap),
            done: 0,
            t0: 0,
            alts,
            ai: 0,
            hr: BitReader::new(headers),
            recipe: header::Recipe::default(),
            drain,
        };
        e.advance()?;
        Ok(e)
    }

    /// Where the next block's data starts.
    pub(crate) fn at(&self) -> usize {
        self.done + self.w.as_ref().map_or(0, |w| w.pos())
    }

    /// Writes the next block: its tokens `toks` and frequencies `freqs` (both corrected for
    /// matches sent as 284 + 31), given the data from [`Payload::at`] on.
    pub(crate) fn block(&mut self, toks: &mut [Token], freqs: &mut model::Freqs, rest: &[u8]) -> Result<()> {
        let t1 = self.t0 + toks.len();
        while let Some(&i) = self.alts.get(self.ai).filter(|&&i| i < t1) {
            match toks.get_mut(i.wrapping_sub(self.t0)) {
                // Listed once only.
                Some(Token::Match { len: 258, alt258: alt258 @ false, .. }) => *alt258 = true,
                _ => return Err(crate::corrupt()),
            }
            // Symbol 284 rather than 285.
            freqs.0[285] -= 1;
            freqs.0[284] += 1;
            self.ai += 1;
        }
        self.t0 = t1;
        let (Some(w), Some(b)) = (&mut self.w, self.streams.get_mut(self.si).and_then(|s| s.blocks.get_mut(self.bi)))
        else {
            return Err(crate::corrupt());
        };
        if let Body::Dynamic { header: h, .. } = &mut b.body {
            *h = header::read_freqs(&mut self.hr, &freqs.0, &freqs.1, &mut self.recipe)?;
        }
        w.block_of(b, toks, rest)?;
        if let Some((drain, _)) = &mut self.drain {
            drain.put(w.written())?;
            w.forget_written();
        }
        self.bi += 1;
        self.advance()
    }

    /// Finishes the streams whose blocks are all written, and starts the next one.
    fn advance(&mut self) -> Result<()> {
        while let Some(s) = self.streams.get(self.si) {
            if self.w.is_none() {
                self.w = Some(match &mut self.drain {
                    Some((drain, block)) => {
                        drain.put(&s.zhdr)?;
                        aqr_flate::write::Writer::new(*block)
                    }
                    None => {
                        self.out.extend_from_slice(&s.zhdr);
                        aqr_flate::write::Writer::append_to(std::mem::take(&mut self.out))
                    }
                });
            }
            if self.bi < s.blocks.len() {
                break;
            }
            let w = self.w.take().unwrap();
            self.done += w.pos();
            let rest = w.finish(s.tail_pad, &s.trailing)?;
            match &mut self.drain {
                Some((drain, _)) => drain.put(&rest)?,
                None => self.out = rest,
            }
            (self.si, self.bi) = (self.si + 1, 0);
        }
        Ok(())
    }

    /// The payload (empty where it was drained) and the data bytes its streams cover.
    pub(crate) fn finish(self) -> Result<(Vec<u8>, usize)> {
        if self.si != self.streams.len() || self.ai != self.alts.len() {
            return Err(crate::corrupt());
        }
        Ok((self.out, self.done))
    }
}

/// The helpers of the integration tests (for [`crate::formula`]'s tests too).
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
pub(crate) mod common;

#[cfg(test)]
mod tests {
    use super::*;

    /// The data length of a record is 32 bits: 4 GiB - 1 is the most, a byte more is refused.
    #[cfg(feature = "encode")]
    #[test]
    fn data_len_limit() {
        assert!(check_data_len(0).is_ok());
        assert!(check_data_len(u32::MAX as usize).is_ok());
        #[cfg(target_pointer_width = "64")]
        {
            let e = check_data_len(u32::MAX as usize + 1).unwrap_err();
            assert!(matches!(e, Error::Unsupported(_)), "{e}");
            assert!(check_data_len(usize::MAX).is_err());
        }
    }

    /// The references a file's rebuild keeps are those parsed of it: of images coded (frames
    /// among them, also on threads) and kept as they are.
    #[test]
    fn kept_references() {
        use super::common::*;
        let mut noise = vec![];
        let mut x = 1u32;
        for _ in 0..40 {
            noise.push(0);
            noise.extend((0..60).map(|_| {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                (x >> 16) as u8
            }));
        }
        let big = image_data(400, 300, 8, 6, false, 9);
        let files = [
            apng(&[(64, 48), (32, 20), (64, 48)], 3),
            png(&[(b"IHDR", ihdr(60, 40, 8, 0, 0)), (b"IDAT", zlib(&zlib6(), &noise)), (b"IEND", vec![])]),
            png(&[(b"IHDR", ihdr(400, 300, 8, 6, 0)), (b"IDAT", zlib(&zlib6(), &big)), (b"IEND", vec![])]),
        ];
        for (k, file) in files.iter().enumerate() {
            let parts = parts(file, 1, None, None, true).unwrap();
            let recs: Vec<Rec> = parts.records.iter().map(|r| Rec::of(r).unwrap()).collect();
            for threads in [1, 4] {
                let (out, own) = Skeleton::parse(&parts.skeleton).unwrap().rebuild(&recs, threads, None, true).unwrap();
                assert!(out == *file);
                assert!(own.unwrap() == references(file), "file {k}, {threads} threads");
            }
        }
    }

    /// A token index listed twice among the matches sent as 284 + 31 is corrupt data,
    /// not a counter underflow.
    #[test]
    fn duplicate_alt258() {
        use aqr_flate::deflate::{Stream, Token};
        let ih = Ihdr { width: 300, height: 1, depth: 8, color: 0, compression: 0, filter: 0, interlace: 0 };
        let mut data = vec![0u8, 5];
        data.resize(260, 5);
        data.extend((0..41).map(|i| i as u8));
        let mut tokens = vec![Token::Lit(0), Token::Lit(5), Token::Match { len: 258, dist: 1, alt258: true }];
        tokens.extend(data[260..].iter().map(|&b| Token::Lit(b)));
        let stream = Stream { blocks: vec![Block { last: true, body: Body::Fixed { tokens } }], ..Default::default() };
        let mut payload = vec![0x78, 0x9c];
        payload.extend(aqr_flate::deflate::write(&stream, &data).unwrap());
        payload.extend([0; 4]);
        let g = Geometry::new(&ih).unwrap();
        let rec_of = |dup: bool| {
            let mut enc = model::encode(Kind::Image, &g, &payload).unwrap();
            assert_eq!(enc.alts, [2]);
            if dup {
                enc.alts.push(2);
            }
            let mut rec = vec![];
            write_record(Kind::Image, enc, 1, &mut rec);
            rec
        };
        let run = |dup: bool| {
            let r = rec_of(dup);
            let rec = Rec::of(&r).unwrap();
            rebuild(&g, &rec.head[1..], rec.st, rec.raw, payload.len(), 1, None, false)
        };
        assert!(run(false).unwrap().0 == payload);
        assert!(matches!(run(true), Err(Error::Corrupt)));
    }

    /// Chunk lengths whose sum wraps are not a length that the sum passes for.
    #[test]
    fn file_len_does_not_wrap() {
        let chunk = |kind: &[u8; 4], len: usize| SkChunk { kind: *kind, len, crc: None, data: &[] };
        let skel = |lens: &[usize]| Skeleton {
            chunks: lens.iter().map(|&l| chunk(b"IDAT", l)).collect(),
            classes: vec![IDAT; lens.len()],
            trailer: &[],
            images: vec![],
        };
        assert_eq!(skel(&[5, 7]).file_len(), Some(8 + 17 + 19));
        // (2 x 2^63 + 24 + 8 is 32 modulo 2^64)
        let wrapped = skel(&[1 << 63, 1 << 63]);
        assert_eq!(wrapped.file_len(), None);
        assert!(matches!(wrapped.rebuild_with(&[], 1, None, false, false), Err(Error::Corrupt)));
    }
}

// (what the plan counts them, `plan::wasm`)
#[cfg(target_family = "wasm")]
const _: () = {
    use crate::plan::wasm;
    assert!(size_of::<SkChunk>() == wasm::CHUNK as usize);
    assert!(size_of::<(std::ops::Range<usize>, Option<Ihdr>)>() == wasm::IMAGE as usize);
    assert!(size_of::<StreamLayout>() == wasm::STREAM as usize);
    assert!(size_of::<Block>() == wasm::BLOCK as usize);
    assert!(size_of::<Span>() == wasm::SPAN as usize);
    assert!(size_of::<model::Pass>() == wasm::PASS as usize);
    assert!(size_of::<(Option<Ihdr>, Option<model::Reference>)>() == wasm::REFERENCES as usize);
    assert!(size_of::<png::Chunk>() == wasm::PNG_CHUNK as usize);
};
