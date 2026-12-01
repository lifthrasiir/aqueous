//! Coding and decoding of whole FLAC files.
//!
//! Residuals go through [`aqr_raw::audio::residual`] into one rANS stream and two raw bit streams
//! (by channel parity). Everything else (the bytes before the first frame, junk between
//! frames, frame headers, subframe parameters) goes into small byte streams.

use crate::bits;
use crate::flac::{self, ESCAPE, Frame};
use crate::rans::Tables;
use aqr_api::stream::{Pull, Put};
use aqr_raw::audio::par::{self, DecBatch, EncBatch, Item};
use aqr_raw::audio::residual::ResStream;
#[cfg(feature = "encode")]
pub use aqr_raw::audio::residual::freqs_to_bytes;
pub use aqr_raw::audio::residual::{Coded, Error, Rd, put_varint, tables};
use aqr_raw::audio::residual::{LmsEncoder, ResCounter, ResDecoder, ResEncoder, get_subframes, put_subframes};
use aqr_raw::audio::slide::Slide;
use std::sync::mpsc::sync_channel;

/// Byte streams.
pub const S_PREFIX: usize = 0;
pub const S_LAYOUT: usize = 1;
pub const S_JUNK: usize = 2;
pub const S_HDR: usize = 3;
pub const S_SUB: usize = 4;
pub const S_WARM: usize = 5;
pub const N_BYTE_STREAMS: usize = 6;
pub const STREAM_NAMES: [&str; N_BYTE_STREAMS + 3] =
    ["prefix", "layout", "junk", "headers", "subframes", "warmup", "rans", "raw0", "raw1"];

/// The coded number of a header (bytes from offset 4) and its length.
fn coded_number(h: &[u8]) -> (u64, usize) {
    let b = h[4];
    let n = (b.leading_ones() as usize).max(1);
    let mut v = if n == 1 { b as u64 } else { (b & (0x7f >> n)) as u64 };
    for &c in &h[5..4 + n] {
        v = v << 6 | (c & 0x3f) as u64;
    }
    (v, n)
}

fn put_coded_number(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
        return;
    }
    let mut n = 2;
    while n < 7 && v >= 1u64 << (5 * n + 1) {
        n += 1;
    }
    let lead = if n == 7 { 0xfe } else { (0xff00u16 >> n) as u8 };
    out.push(lead | (v >> (6 * (n - 1))) as u8);
    for i in (0..n - 1).rev() {
        out.push(0x80 | ((v >> (6 * i)) & 0x3f) as u8);
    }
}

/// The header expected after `prev` (same fields, next frame / sample number).
fn predict_header(prev: &[u8], prev_block: usize, out: &mut Vec<u8>) {
    out.clear();
    if prev.len() < 5 {
        return;
    }
    let (v, n) = coded_number(prev);
    let step = if prev[1] & 1 != 0 { prev_block as u64 } else { 1 };
    out.extend_from_slice(&prev[..4]);
    put_coded_number(out, v + step);
    out.extend_from_slice(&prev[4 + n..]);
}

/// What the frames of a file take at most: samples a channel, channels, bytes. Decoding holds
/// to it (its frames, and its writers, are of room for it: flac-recons' params).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Room {
    pub block: usize,
    pub channels: usize,
    pub frame: usize,
}

aqr_api::flat!(Room);

impl Room {
    /// What the WebAssembly pipeline (`par::apart`) takes of it: a subframe's partitions are
    /// as many as its samples at most (and 2^15), and a worker's message is a frame's bytes,
    /// the bits of its long codes and two bytes.
    pub fn rooms(&self) -> par::apart::Rooms {
        let (channels, block) = (self.channels, self.block);
        par::apart::Rooms { channels, block, parts: block.min(1 << 15), out: 2 + 8 + self.frame }
    }

    /// Bytes of the writer of a frame of the WebAssembly pipeline: the frame's, and what a
    /// writer reserves past its position (a partition's 8 bytes a sample at most).
    pub fn writer(&self) -> usize {
        self.frame + 8 * self.block + 64
    }

    /// What a frame reads of each byte stream at most ([`pcm::Reads`]): samples of 32 bits at
    /// most, a subframe's partitions as many as its samples (and 2^15).
    ///
    /// [`pcm::Reads`]: aqr_raw::audio::pcm::Reads
    pub fn reads(&self) -> aqr_raw::audio::pcm::Reads {
        aqr_raw::audio::pcm::Reads::of(self.channels, self.block, 32, self.block.min(1 << 15))
    }

    fn check(&self, f: &Frame) -> Result<(), Error> {
        if f.block_size <= self.block && f.channels <= self.channels {
            Ok(())
        } else {
            Err(Error("frame past its room"))
        }
    }
}

/// Cuts a FLAC file into frames and junk: the junk, the frame headers and the subframe
/// parameters go to the byte streams; the frames (with their residuals) are returned.
struct Splitter<'a> {
    input: &'a [u8],
    /// `input` padded (see [`bits::padded`]).
    pd: Vec<u8>,
    bps: u32,
    p: usize,
    /// Frames since the last junk.
    run: u64,
    prev_hdr: Vec<u8>,
    prev_block: usize,
    pred: Vec<u8>,
    room: Room,
}

impl<'a> Splitter<'a> {
    /// `None` if `input` has no FLAC stream; else with the bytes before the first frame
    /// in `s`.
    fn new(input: &'a [u8], s: &mut [Vec<u8>]) -> Option<Self> {
        let (si, start) = flac::parse_metadata(input)?;
        s[S_PREFIX].extend_from_slice(&input[..start]);
        Some(Splitter {
            input,
            pd: bits::padded(input),
            bps: si.bps,
            p: start,
            run: 0,
            prev_hdr: Vec::new(),
            prev_block: 0,
            pred: Vec::new(),
            room: Room::default(),
        })
    }

    /// Parses the next frame into `f`; false at the end of the input.
    #[inline]
    fn next(&mut self, f: &mut Frame, s: &mut [Vec<u8>]) -> bool {
        let input = self.input;
        while self.p < input.len() {
            let p = self.p;
            let Some(e) = flac::parse_frame(&self.pd, p, input.len(), self.bps, f) else {
                // Junk: up to the next position where a frame parses.
                let mut q = p + 1;
                loop {
                    match memchr::memchr(0xff, &input[q.min(input.len())..]) {
                        Some(i) => q += i,
                        None => {
                            q = input.len();
                            break;
                        }
                    }
                    let mut g = Frame::default();
                    if flac::parse_frame(&self.pd, q, input.len(), self.bps, &mut g).is_some() {
                        break;
                    }
                    q += 1;
                }
                put_varint(&mut s[S_LAYOUT], self.run);
                put_varint(&mut s[S_LAYOUT], (q - p) as u64);
                s[S_JUNK].extend_from_slice(&input[p..q]);
                self.run = 0;
                self.p = q;
                continue;
            };
            self.run += 1;
            let r = &mut self.room;
            (r.block, r.channels, r.frame) =
                (r.block.max(f.block_size), r.channels.max(f.channels), r.frame.max(e - p));
            self.p = e;
            // Header.
            predict_header(&self.prev_hdr, self.prev_block, &mut self.pred);
            if self.pred == f.header {
                s[S_HDR].push(0);
            } else {
                s[S_HDR].push(f.header.len() as u8);
                s[S_HDR].extend_from_slice(&f.header);
            }
            self.prev_hdr.clone_from(&f.header);
            self.prev_block = f.block_size;
            let [sub, warm] = s.get_disjoint_mut([S_SUB, S_WARM]).unwrap();
            put_subframes(f, sub, warm, true);
            return true;
        }
        false
    }

    fn finish(self, s: &mut [Vec<u8>]) -> Room {
        put_varint(&mut s[S_LAYOUT], self.run);
        self.room
    }
}

/// Encodes a FLAC file, with what its frames take; `None` if it has no FLAC stream.
pub fn encode(input: &[u8]) -> Option<(Coded<'static>, Room)> {
    let mut s: Vec<Vec<u8>> = vec![Vec::new(); N_BYTE_STREAMS];
    let mut sp = Splitter::new(input, &mut s)?;
    let mut re = ResEncoder::new(input.len());
    let mut f = Frame::default();
    while sp.next(&mut f, &mut s) {
        re.frame(&mut f);
    }
    let room = sp.finish(&mut s);
    let (words, raw) = re.finish();
    Some((Coded::new(s, words, raw), room))
}

/// [`encode`] with `threads` threads: the frames are parsed here, the LMS stage and the
/// coding run on two other threads, frames passed in batches. The same output.
pub fn encode_threads(input: &[u8], threads: usize) -> Option<(Coded<'static>, Room)> {
    if threads <= 1 {
        return encode(input);
    }
    // Three stages, one batch each and one waiting: two on workers of the pool.
    let workers = aqr_common::pool::reserve(2);
    if workers.len() < 2 {
        return encode(input);
    }
    let mut s: Vec<Vec<u8>> = vec![Vec::new(); N_BYTE_STREAMS];
    let mut sp = Splitter::new(input, &mut s)?;
    let nb = 6;
    aqr_common::pool::scope_in(workers, |sc| {
        let (rtx, rrx) = sync_channel::<EncBatch>(nb);
        let (ltx, lrx) = sync_channel::<EncBatch>(nb);
        let (ctx, crx) = sync_channel::<EncBatch>(nb);
        for _ in 0..nb {
            rtx.send(EncBatch::default()).expect("channel");
        }
        sc.spawn(move || {
            let mut le = LmsEncoder::default();
            for mut b in lrx {
                for f in &mut b.frames[..b.n] {
                    le.frame(f);
                }
                if ctx.send(b).is_err() {
                    break;
                }
            }
        });
        let coder = sc.spawn(move || {
            let mut re = ResEncoder::new(input.len());
            for mut b in crx {
                for f in &mut b.frames[..b.n] {
                    re.code(f);
                }
                let _ = rtx.send(b);
            }
            re.finish()
        });
        let mut b = rrx.recv().expect("pipeline");
        let mut samples = 0;
        while sp.next(b.next_frame(), &mut s) {
            let f = &b.frames[b.n];
            samples += f.block_size * f.channels;
            b.n += 1;
            if samples >= par::BATCH_SAMPLES || b.n >= par::BATCH_ITEMS {
                ltx.send(b).expect("pipeline");
                b = rrx.recv().expect("pipeline");
                (b.n, samples) = (0, 0);
            }
        }
        let room = sp.finish(&mut s);
        if b.n > 0 {
            ltx.send(b).expect("pipeline");
        }
        drop(ltx);
        let (words, raw) = coder.join().unwrap_or_else(|p| std::panic::resume_unwind(p));
        Some((Coded::new(s, words, raw), room))
    })
}

/// Header state across frames, for decoding, and the room of the frames.
struct Headers {
    prev_hdr: Vec<u8>,
    prev_block: usize,
    hbuf: Vec<u8>,
    room: Room,
}

impl Headers {
    /// Bytes of the blocks of [`Headers::new`], as `block` rounds them.
    #[cfg(feature = "encode")]
    fn plan(block: impl Fn(u64) -> u64) -> u64 {
        block(par::msg::HEADER as u64) + block(par::msg::HEADER as u64 + 1)
    }

    fn new(room: Room) -> Self {
        let hbuf = Vec::with_capacity(par::msg::HEADER + 1);
        Headers { prev_hdr: Vec::with_capacity(par::msg::HEADER), prev_block: 0, hbuf, room }
    }

    /// Reads the next frame's header and subframe parameters into `f` (residual vectors
    /// sized).
    #[inline]
    fn frame(&mut self, f: &mut Frame, bps: u32, hdr: &mut Rd, sub: &mut Rd, warm: &mut Rd) -> Result<(), Error> {
        let hbuf = &mut self.hbuf;
        let hl = hdr.u8()? as usize;
        if hl > par::msg::HEADER {
            return Err(Error("bad header"));
        } else if hl == 0 {
            predict_header(&self.prev_hdr, self.prev_block, hbuf);
        } else {
            hbuf.clear();
            hbuf.extend_from_slice(hdr.bytes(hl)?);
        }
        hbuf.push(flac::crc8(hbuf));
        let (hlen, block, assign, fbps) = flac::parse_header(hbuf, 0, bps).ok_or(Error("bad header"))?;
        hbuf.pop();
        if hlen != hbuf.len() {
            return Err(Error("bad header"));
        }
        f.header.clone_from(hbuf);
        f.block_size = block;
        f.assign = assign;
        f.channels = if assign < 8 { assign as usize + 1 } else { 2 };
        f.bps = fbps;
        self.prev_hdr.clone_from(hbuf);
        self.prev_block = block;
        self.room.check(f)?;
        get_subframes(f, sub, warm, true)
    }
}

/// Escaped partitions must hold their values.
#[inline(always)]
fn check_escapes(f: &Frame) -> Result<(), Error> {
    let block = f.block_size;
    for ch in 0..f.channels {
        let sf = &f.sub[ch];
        if !sf.has_residual() || !sf.params.iter().any(|&k| k & ESCAPE != 0) {
            continue;
        }
        let ps = block >> sf.porder;
        let mut at = 0;
        for (i, &k) in sf.params.iter().enumerate() {
            let n = ps - if i == 0 { sf.order as usize } else { 0 };
            if k & ESCAPE != 0 {
                let nb = (k & 31) as u32;
                for &v in &f.res[ch][at..at + n] {
                    let ok = if nb == 0 { v == 0 } else { nb >= 32 || (v >> (nb - 1)) == 0 || (v >> (nb - 1)) == -1 };
                    if !ok {
                        return Err(Error("escaped residual range"));
                    }
                }
            }
            at += n;
        }
    }
    Ok(())
}

/// Checks the streams and the prefix; the stream info.
fn decode_start(c: &Coded) -> Result<flac::StreamInfo, Error> {
    if c.streams.len() != N_BYTE_STREAMS {
        return Err(Error("stream count"));
    }
    let prefix = &c.streams[S_PREFIX];
    let (si, start) = flac::parse_metadata(prefix).ok_or(Error("metadata"))?;
    if start != prefix.len() {
        return Err(Error("metadata length"));
    }
    Ok(si)
}

/// Decodes into `out` (appending), frames of `room`.
pub fn decode(c: &Coded, t: &Tables, total_len: usize, out: &mut Vec<u8>, room: Room) -> Result<(), Error> {
    let si = decode_start(c)?;
    out.reserve(total_len);
    out.extend_from_slice(&c.streams[S_PREFIX]);
    let mut layout = Rd::new(&c.streams[S_LAYOUT]);
    let mut junk = Rd::new(&c.streams[S_JUNK]);
    let mut hdr = Rd::new(&c.streams[S_HDR]);
    let mut sub = Rd::new(&c.streams[S_SUB]);
    let mut warm = Rd::new(&c.streams[S_WARM]);
    let raw_buf = [bits::padded(&c.raw[0]), bits::padded(&c.raw[1])];
    let mut rd = ResDecoder::new(t, &c.words, &raw_buf)?;
    let mut f = Frame::default();
    let mut hs = Headers::new(room);
    let mut w = frame_writer(room);
    loop {
        let run = layout.uv()?;
        for _ in 0..run {
            if out.len() > total_len {
                return Err(Error("too long"));
            }
            hs.frame(&mut f, si.bps, &mut hdr, &mut sub, &mut warm)?;
            rd.frame(&mut f)?;
            check_escapes(&f)?;
            let at = out.len();
            let budget = (total_len.saturating_sub(out.len()) as u64).saturating_mul(8);
            if flac::write_frame_with(&f, out, budget, &mut w).is_none() {
                return Err(Error("too long"));
            }
            if out.len() - at > room.frame {
                return Err(Error("frame past its room"));
            }
        }
        if layout.at_end() {
            break;
        }
        let n = layout.uv()? as usize;
        out.extend_from_slice(junk.bytes(n)?);
    }
    rd.finish()
}

/// A writer for the frames of `room`, which [`flac::write_frame_with`] grows for a larger one.
fn frame_writer(room: Room) -> bits::FastWriter {
    bits::FastWriter::with_capacity(room.block * room.channels * 4 + 64)
}

/// The writer of a pool worker, made when it first writes a frame (a clone is a worker's own).
#[derive(Default)]
struct WorkerWriter(Option<bits::FastWriter>);

impl WorkerWriter {
    fn get(&mut self, room: Room) -> &mut bits::FastWriter {
        self.0.get_or_insert_with(|| frame_writer(room))
    }
}

impl Clone for WorkerWriter {
    fn clone(&self) -> Self {
        Self(None)
    }
}

/// Bits of long Rice codes a frame may take when it is written ahead on the pool; one
/// that takes more is written again in order, with the budget of [`decode`].
const AHEAD_BUDGET: u64 = 1 << 20;

/// How a frame was written on the pool.
enum Wrote {
    /// Up to this offset of the batch's bytes, with these bits of long codes.
    Ok(usize, u64),
    /// Over [`AHEAD_BUDGET`]: to write in order.
    Again,
    Err(Error),
}

/// Frames written by the pool.
#[derive(Default)]
struct Written {
    bytes: Vec<u8>,
    wrote: Vec<Wrote>,
}

fn reset_written(w: &mut Written) {
    w.bytes.clear();
    w.wrote.clear();
}

/// The first stage of [`decode_threads`]: frame headers and subframe parameters, junk.
fn front<'a, X>(e: &mut impl par::Sink<'a, X>, c: &'a Coded, bps: u32, room: Room) -> Result<(), par::Stop<'a>> {
    let mut layout = Rd::new(&c.streams[S_LAYOUT]);
    let mut junk = Rd::new(&c.streams[S_JUNK]);
    let mut hdr = Rd::new(&c.streams[S_HDR]);
    let mut sub = Rd::new(&c.streams[S_SUB]);
    let mut warm = Rd::new(&c.streams[S_WARM]);
    let mut hs = Headers::new(room);
    loop {
        let run = layout.uv()?;
        for _ in 0..run {
            let mut f = e.frame();
            if let Err(err) = hs.frame(&mut f, bps, &mut hdr, &mut sub, &mut warm) {
                e.unused(f);
                return Err(par::Stop::Item(Item::FrameErr(err)));
            }
            let n = f.block_size * f.channels;
            e.push(Item::Frame(f), n)?;
        }
        if layout.at_end() {
            return Ok(());
        }
        let n = layout.uv()? as usize;
        e.push(Item::Junk(junk.bytes(n)?), 0)?;
    }
}

/// [`decode`] with `threads` threads: a pipeline of the frame parameters, the error
/// decoding, the LMS stage, and a pool writing the frames (escape checks, Rice coding,
/// CRCs), then the frames are appended here in order. The same output and errors.
pub fn decode_threads(
    c: &Coded,
    t: &Tables,
    total_len: usize,
    out: &mut Vec<u8>,
    room: Room,
    threads: usize,
) -> Result<(), Error> {
    if threads <= 1 {
        return decode(c, t, total_len, out, room);
    }
    // three stages and a pool of one at least, on workers of the pool
    let workers = aqr_common::pool::reserve((threads - 1).max(4));
    if workers.len() < 4 {
        return decode(c, t, total_len, out, room);
    }
    let pool = workers.len() - 3;
    let si = decode_start(c)?;
    out.reserve(total_len);
    out.extend_from_slice(&c.streams[S_PREFIX]);
    let raw_buf = [bits::padded(&c.raw[0]), bits::padded(&c.raw[1])];
    let rd = ResDecoder::new(t, &c.words, &raw_buf)?;
    let nb = par::in_flight(threads);
    type B<'a> = DecBatch<'a, Written>;
    aqr_common::pool::scope_in(workers, |sc| {
        let (rtx, rrx) = sync_channel::<B>(nb);
        let (tx1, rx1) = sync_channel::<B>(nb);
        let (tx2, rx2) = sync_channel::<B>(nb);
        let (tx3, rx3) = sync_channel::<B>(nb);
        let (otx, orx) = sync_channel::<Result<B, par::Panic>>(nb);
        for _ in 0..nb {
            rtx.send(B::default()).expect("channel");
        }
        sc.spawn(move || {
            if let Some(mut e) = par::Front::new(par::Chans { recycle: &rrx, tx: &tx1 }, reset_written) {
                let r = front(&mut e, c, si.bps, room);
                e.finish(r);
            }
        });
        sc.spawn(move || par::errors_stage(rd, rx1, tx2));
        sc.spawn(move || par::lms_stage(rx2, tx3));
        let mut fw = WorkerWriter::default();
        par::pool(sc, pool, rx3, otx, move |mut b: B| {
            let fw = fw.get(room);
            let w = &mut b.x;
            for it in &b.items {
                let Item::Frame(f) = it else { continue };
                if let Err(e) = check_escapes(f) {
                    w.wrote.push(Wrote::Err(e));
                    break;
                }
                let at = w.bytes.len();
                w.wrote.push(match flac::write_frame_with(f, &mut w.bytes, AHEAD_BUDGET, fw) {
                    Some(_) if w.bytes.len() - at > room.frame => Wrote::Err(Error("frame past its room")),
                    Some(left) => Wrote::Ok(w.bytes.len(), AHEAD_BUDGET - left),
                    None => Wrote::Again,
                });
            }
            b
        });
        // Appends the batches in order, with the checks of `decode`.
        let mut ro = par::Reorder::default();
        let mut again = frame_writer(room);
        loop {
            let Ok(b) = orx.recv() else { return Err(Error("pipeline")) };
            let b = par::unwrap(b);
            ro.put(b.idx, b);
            while let Some(b) = ro.pop() {
                let (mut k, mut at) = (0, 0);
                for it in &b.items {
                    match it {
                        Item::Junk(j) => out.extend_from_slice(j),
                        Item::Frame(f) => {
                            if out.len() > total_len {
                                return Err(Error("too long"));
                            }
                            let budget = (total_len.saturating_sub(out.len()) as u64).saturating_mul(8);
                            match &b.x.wrote[k] {
                                Wrote::Ok(end, used) => {
                                    if *used > budget {
                                        return Err(Error("too long"));
                                    }
                                    out.extend_from_slice(&b.x.bytes[at..*end]);
                                    at = *end;
                                }
                                Wrote::Again => {
                                    let at = out.len();
                                    if flac::write_frame_with(f, out, budget, &mut again).is_none() {
                                        return Err(Error("too long"));
                                    }
                                    if out.len() - at > room.frame {
                                        return Err(Error("frame past its room"));
                                    }
                                }
                                Wrote::Err(e) => return Err(Error(e.0)),
                            }
                            k += 1;
                        }
                        Item::FrameErr(e) => {
                            if out.len() > total_len {
                                return Err(Error("too long"));
                            }
                            return Err(Error(e.0));
                        }
                        Item::Err(e) => return Err(Error(e.0)),
                    }
                }
                if b.last {
                    return Ok(());
                }
                let _ = rtx.send(b);
            }
        }
    })
}

/// Adds the (context, token) counts of a file's residuals to `counts` (for training).
pub fn count(input: &[u8], counts: &mut [Vec<u64>]) {
    let Some((si, start)) = flac::parse_metadata(input) else { return };
    let pd = bits::padded(input);
    let mut rc = ResCounter::default();
    let mut f = Frame::default();
    let mut p = start;
    while p < input.len() {
        let Some(e) = flac::parse_frame(&pd, p, input.len(), si.bps, &mut f) else {
            p += 1;
            continue;
        };
        p = e;
        rc.frame(&mut f, counts);
    }
}

/// The memory plan of [`decode_part`] on `workers` workers ([`aqr_api::stack`]), of a file of
/// `total_len` bytes and frames of `room`, a resource of `res` bytes, `top` bytes of the stack
/// taken before (the initial memory): the limits of its instance and of its tasks, and what its
/// channels' messages (in the instance's) may hold. Whatever the lengths of the streams and the
/// file: none of them is held.
#[cfg(feature = "encode")]
pub fn plan(room: Room, res: u64, top: u64, workers: usize) -> ((u64, u64), u64) {
    use aqr_api::stack::block;
    let rooms = room.rooms();
    let rd = room.reads();
    let slides: u64 = [rd.hdr, rd.sub, rd.warm, LAYOUT_READ, PIECE].iter().map(|&r| Slide::plan(r, block)).sum();
    let tables = block(res) + aqr_raw::audio::residual::tables_plan(block);
    let rest = ResStream::plan(room.block * room.channels, block)
        + slides
        + Headers::plan(block)
        + par::apart::Pipe::<Error>::plan(&rooms, block);
    // (the prefix is copied in pieces before the rest is made, its piece taken off)
    let start = tables + rest.max(Slide::plan(PIECE, block));
    let p = par::apart::Plan { top, workers, rooms, work: block(room.writer() as u64 + 16), start };
    p.bytes()
}

/// Bytes of a window of a stream copied as it is (the prefix, the junk), and of the layout's: two
/// varints.
pub const PIECE: usize = 4096;
const LAYOUT_READ: usize = 20;

/// Copies `n` bytes of `src` to `out`, in pieces; `written` counts them.
fn copy_through(src: &mut Slide<'_>, mut n: u64, out: &mut dyn Put, written: &mut u64) -> Result<(), Error> {
    while n > 0 {
        src.need(1);
        let d = src.data();
        if d.is_empty() {
            return Err(Error("truncated"));
        }
        let k = (d.len() as u64).min(n) as usize;
        out.put(&d[..k]).ok_or(Error("too long"))?;
        *written += k as u64;
        src.advance(k);
        n -= k as u64;
    }
    Ok(())
}

/// Copies the bytes before the first frame (`flac::parse_metadata`'s walk of them, and the check
/// that they end where it does) from `src` to `out`, and gives the stream info.
fn copy_prefix(src: &mut Slide<'_>, out: &mut dyn Put, written: &mut u64) -> Result<flac::StreamInfo, Error> {
    let bad = Error("metadata");
    src.need(10);
    let d = src.data();
    if d.len() >= 10 && &d[..3] == b"ID3" {
        copy_through(src, flac::id3v2_len(d) as u64, out, written)?;
    }
    src.need(4);
    if src.data().get(..4) != Some(b"fLaC") {
        return Err(bad);
    }
    copy_through(src, 4, out, written)?;
    let mut si = None;
    loop {
        src.need(4);
        let h: [u8; 4] = src.data().first_chunk().copied().ok_or(Error("metadata"))?;
        let (last, typ) = (h[0] & 0x80 != 0, h[0] & 0x7f);
        let len = (h[1] as u64) << 16 | (h[2] as u64) << 8 | h[3] as u64;
        copy_through(src, 4, out, written)?;
        if typ == 0 && len >= 18 {
            src.need(18);
            let body = src.data().get(10..18).ok_or(Error("metadata"))?;
            si = Some(flac::StreamInfo::from_block(body.try_into().unwrap()));
        }
        copy_through(src, len, out, written)?;
        if last {
            break;
        }
    }
    src.need(1);
    if src.at_end() { si.ok_or(bad) } else { Err(Error("metadata length")) }
}

/// [`decode`] as the instance of a part module: the streams taken in pieces (`inputs`: the six
/// byte streams, the rANS words and the two raw bit streams, with their lengths) and the file of
/// `total_len` bytes put in order to `out`, through a pipeline of tasks ([`par::apart`]) of
/// `workers` workers, which write the frames (escape checks, Rice coding, CRCs); `tables` makes
/// the decoder's tables once the tasks are spawned (their memory is not in them). The same output
/// and errors as [`decode`], with the checks of its limits.
pub fn decode_part(
    room: Room,
    total_len: u64,
    tables: impl FnOnce() -> Option<Tables>,
    inputs: [(&mut dyn Pull, u64); N_BYTE_STREAMS + 3],
    out: &mut dyn Put,
    workers: usize,
) -> Result<(), Error> {
    use par::apart::{ERR, FRAME, FRAME_ERR, JUNK};
    let [
        (prefix, _),
        (layout, _),
        (junk, _),
        (hdr, _),
        (sub, _),
        (warm, _),
        (words, words_len),
        (raw0, n0),
        (raw1, n1),
    ] = inputs;
    // (a frame whose long codes take more than its room cannot be of it)
    let budget = 8 * room.frame as u64;
    // (what a worker reads: the room and the budget)
    let work = |d: &(Room, u64)| {
        let (room, budget) = *d;
        let mut w = bits::FastWriter::with_capacity(room.writer());
        move |it: &Item<'_>, tx: &mut Vec<u8>| match it {
            Item::Frame(f) => {
                if check_escapes(f).is_err() {
                    return tx.push(ERR);
                }
                let at = tx.len();
                tx.push(FRAME);
                tx.extend_from_slice(&[0; 8]);
                match flac::write_frame_with(f, tx, budget, &mut w) {
                    Some(left) if tx.len() - at - 9 <= room.frame => {
                        tx[at + 1..at + 9].copy_from_slice(&(budget - left).to_le_bytes())
                    }
                    _ => (tx.truncate(at), tx.push(ERR)).1,
                }
            }
            Item::FrameErr(_) => tx.push(FRAME_ERR),
            _ => tx.push(ERR),
        }
    };
    let rooms = room.rooms();
    par::apart::run(workers, rooms, &(room, budget), work, |link| {
        let mut written = 0u64;
        let si = copy_prefix(&mut Slide::new(prefix, PIECE), out, &mut written)?;
        let t = tables().ok_or(Error("tables"))?;
        let errors = ResStream::new(&t, words, words_len, [(raw0, n0), (raw1, n1)], room.block * room.channels)?;
        let rd = room.reads();
        let (mut hdr, mut sub, mut warm) =
            (Slide::new(hdr, rd.hdr), Slide::new(sub, rd.sub), Slide::new(warm, rd.warm));
        let mut layout = Slide::new(layout, LAYOUT_READ);
        let mut junk = Slide::new(junk, PIECE);
        let mut take = |m: &[u8]| {
            // (the length so far is `written`; the file may not be longer than `total_len`)
            let left = total_len.saturating_sub(written);
            match m[0] {
                FRAME => {
                    let used = u64::from_le_bytes(m[1..9].try_into().unwrap());
                    if written > total_len || used > left.saturating_mul(8) || (m.len() - 9) as u64 > left {
                        return Err(Error("too long"));
                    }
                    written += (m.len() - 9) as u64;
                    out.put(&m[9..]).ok_or(Error("too long"))
                }
                JUNK => {
                    let n = u32::from_le_bytes(m[1..5].try_into().unwrap()) as u64;
                    if n > left {
                        return Err(Error("too long"));
                    }
                    copy_through(&mut junk, n, out, &mut written)
                }
                FRAME_ERR if written > total_len => Err(Error("too long")),
                // (an error's message stays in its task)
                _ => Err(Error("frame")),
            }
        };
        let mut pipe = par::apart::Pipe::new(link, errors, &mut take, Error("pipeline"));
        let end = front_part(&mut pipe, si.bps, room, rd, &mut layout, [&mut hdr, &mut sub, &mut warm]);
        pipe.finish(end)?;
        if written == total_len { Ok(()) } else { Err(Error("length")) }
    })
}

/// The first stage of [`decode_part`]: frame headers and subframe parameters, and where the
/// junk goes, read from windows of the streams.
fn front_part(
    pipe: &mut par::apart::Pipe<'_, '_, Error>,
    bps: u32,
    room: Room,
    rd: aqr_raw::audio::pcm::Reads,
    layout: &mut Slide<'_>,
    [hdr, sub, warm]: [&mut Slide<'_>; 3],
) -> Result<(), par::apart::Fail> {
    use par::apart::Fail;
    let mut hs = Headers::new(room);
    // (a varint of the layout is ten bytes at most)
    let uv = |layout: &mut Slide<'_>| {
        layout.need(10);
        let mut c = Rd::new(layout.data());
        let v = c.uv();
        let p = c.p;
        layout.advance(p);
        v
    };
    loop {
        let run = uv(layout)?;
        for _ in 0..run {
            hdr.need(rd.hdr);
            sub.need(rd.sub);
            warm.need(rd.warm);
            let (mut h, mut s, mut w) = (Rd::new(hdr.data()), Rd::new(sub.data()), Rd::new(warm.data()));
            let r = hs.frame(pipe.frame(), bps, &mut h, &mut s, &mut w);
            let (h, s, w) = (h.p, s.p, w.p);
            hdr.advance(h);
            sub.advance(s);
            warm.advance(w);
            r.map_err(|_| Fail::Frame)?;
            pipe.push_frame()?;
        }
        layout.need(1);
        if layout.at_end() {
            return Ok(());
        }
        let n = uv(layout)?;
        pipe.push_junk(usize::try_from(n).map_err(|_| Fail::Err)?)?;
    }
}
