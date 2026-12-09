//! liblz4's HC compressor at its optimal levels (10 to 12: `LZ4HC_compress_optimal`), for a
//! block compressed alone (`LZ4_compress_HC` without a limit on its output). Reimplemented to
//! give the same bytes as liblz4 1.9.x and 1.10.0, whose code was a reference (BSD-2-Clause), not
//! copied.
//!
//! The match finder is a hash chain over a 64 KiB window: a table of 2^15 heads (the positions
//! last seen of each hash of four bytes) and one of 2^16 distances back to the previous position
//! of the same hash, indexed by a position's low 16 bits. Positions are counted from 65536 (the
//! offset of a fresh context), so a head of 0 is never in the window. On top of the chain:
//! *chain swapping* (once a match is as long as the longest, the chain of the match's position
//! that reaches furthest back is followed instead) and *pattern analysis* (in runs of a byte, two
//! or four, the search jumps along the run rather than walking it).

use aqr_api::stream::{In, Pull, Put, Slice, Written};

use crate::block::{MAX_INPUT, bound};
use crate::{Error, Result, corrupt};

const MINMATCH: usize = 4;
const HASH_LOG: u32 = 15;
const MAX_DISTANCE: u32 = 65535;
/// The offset of position 0 in the tables (`LZ4HC_init_internal` of a fresh context).
const BASE: u32 = 65536;
/// `LZ4_OPT_NUM`: the longest stretch the parser optimises at once.
const OPT_NUM: usize = 1 << 12;
const TRAILING_LITERALS: usize = 3;
const MFLIMIT: usize = 12;
const LASTLITERALS: usize = 5;

/// The parameters of the optimal levels: searches a position, the length taken at once, and
/// whether every position is searched for matches of any length (level 12).
pub fn level_params(level: u8) -> Option<(u32, usize, bool)> {
    match level {
        10 => Some((96, 64, false)),
        11 => Some((512, 128, false)),
        12 => Some((16384, OPT_NUM, true)),
        _ => None,
    }
}

#[inline]
fn rd16(d: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([d[p], d[p + 1]])
}

#[inline]
fn rd32(d: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(d[p..p + 4].try_into().unwrap())
}

#[inline]
fn hash(v: u32) -> usize {
    (v.wrapping_mul(2654435761) >> (32 - HASH_LOG)) as usize
}

/// Bytes equal from `a` and `b` (`a > b`), `a` up to `end`.
#[inline]
fn count(d: &[u8], a: usize, b: usize, end: usize) -> usize {
    let mut n = 0;
    while a + n + 8 <= end {
        let x = u64::from_le_bytes(d[a + n..a + n + 8].try_into().unwrap())
            ^ u64::from_le_bytes(d[b + n..b + n + 8].try_into().unwrap());
        if x != 0 {
            return n + (x.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    while a + n < end && d[a + n] == d[b + n] {
        n += 1;
    }
    n
}

/// Bytes from `p` (up to `end`) that continue the repeating `pattern` (of 1, 2 or 4 bytes, read
/// little endian) from its first byte.
fn count_pattern(d: &[u8], p: usize, end: usize, pattern: u32) -> usize {
    let pat = pattern as u64 | (pattern as u64) << 32;
    let mut i = p;
    while i + 7 < end {
        let x = u64::from_le_bytes(d[i..i + 8].try_into().unwrap()) ^ pat;
        if x == 0 {
            i += 8;
            continue;
        }
        return i + (x.trailing_zeros() / 8) as usize - p;
    }
    let mut b = pat;
    while i < end && d[i] == b as u8 {
        i += 1;
        b >>= 8;
    }
    i - p
}

/// Bytes before `p` (down to 0) that continue the repeating `pattern` backwards, ending with its
/// last byte.
fn reverse_count_pattern(d: &[u8], p: usize, pattern: u32) -> usize {
    let mut i = p;
    while i >= 4 && rd32(d, i - 4) == pattern {
        i -= 4;
    }
    let bytes = pattern.to_le_bytes();
    let mut k = 3;
    while i > 0 && d[i - 1] == bytes[k] {
        i -= 1;
        if k == 0 {
            break;
        }
        k -= 1;
    }
    p - i
}

#[derive(PartialEq)]
enum Repeat {
    Untested,
    Confirmed,
    Not,
}

/// The hash chain.
struct Chain {
    heads: Vec<u32>,
    deltas: Vec<u16>,
    next: u32,
}

impl Chain {
    fn new() -> Chain {
        Chain { heads: vec![0; 1 << HASH_LOG], deltas: vec![0xFFFF; 1 << 16], next: BASE }
    }

    /// As new (a fresh context: `LZ4_initStreamHC`).
    fn reset(&mut self) {
        self.heads.fill(0);
        self.deltas.fill(0xFFFF);
        self.next = BASE;
    }

    /// Links the positions up to `target` (excluded).
    #[inline]
    fn insert(&mut self, d: &[u8], target: u32) {
        let mut idx = self.next;
        while idx < target {
            let h = hash(rd32(d, (idx - BASE) as usize));
            self.deltas[idx as u16 as usize] = (idx - self.heads[h]).min(MAX_DISTANCE) as u16;
            self.heads[h] = idx;
            idx += 1;
        }
        self.next = target;
    }

    #[inline]
    fn delta(&self, idx: u32) -> u32 {
        self.deltas[idx as u16 as usize] as u32
    }

    /// The longest match at `ip` longer than `min_len`, reaching up to `hi`: its length and
    /// offset (`LZ4HC_FindLongerMatch`, `LZ4HC_InsertAndGetWiderMatch` searching forward only).
    fn find_longer(&mut self, d: &[u8], ip: usize, hi: usize, min_len: usize, searches: u32) -> Option<(usize, usize)> {
        let ip_idx = ip as u32 + BASE;
        let lowest = if BASE + MAX_DISTANCE + 1 > ip_idx { BASE } else { ip_idx - MAX_DISTANCE };
        let mut attempts = searches;
        let mut chain_pos = 0u32;
        let pattern = rd32(d, ip);
        let mut repeat = Repeat::Untested;
        let mut src_pattern_len = 0usize;
        let mut longest = min_len;
        let mut found = None;
        self.insert(d, ip_idx);
        let mut mi = self.heads[hash(pattern)];
        while mi >= lowest && attempts > 0 {
            attempts -= 1;
            let mut ml = 0;
            let m = (mi - BASE) as usize;
            if rd16(d, ip + longest - 1) == rd16(d, m + longest - 1) && rd32(d, m) == pattern {
                ml = MINMATCH + count(d, ip + MINMATCH, m + MINMATCH, hi);
                if ml > longest {
                    longest = ml;
                    found = Some(m);
                }
            }
            if ml == longest && mi + longest as u32 <= ip_idx {
                // the chain of the match's position reaching furthest back
                let end = (longest - MINMATCH + 1) as u32;
                let mut dist_next = 1;
                let mut step;
                let mut accel = 16u32;
                let mut pos = 0;
                while pos < end {
                    let cand = self.delta(mi + pos);
                    step = accel >> 4;
                    accel += 1;
                    if cand > dist_next {
                        dist_next = cand;
                        chain_pos = pos;
                        accel = 16;
                    }
                    pos += step;
                }
                if dist_next > 1 {
                    if dist_next > mi {
                        break;
                    }
                    mi -= dist_next;
                    continue;
                }
            }
            if self.delta(mi) == 1 && chain_pos == 0 {
                // perhaps a repeated pattern
                let cand = mi - 1;
                if repeat == Repeat::Untested {
                    if pattern & 0xFFFF == pattern >> 16 && pattern & 0xFF == pattern >> 24 {
                        repeat = Repeat::Confirmed;
                        src_pattern_len = count_pattern(d, ip + 4, hi, pattern) + 4;
                    } else {
                        repeat = Repeat::Not;
                    }
                }
                if repeat == Repeat::Confirmed && cand >= lowest {
                    let cm = (cand - BASE) as usize;
                    if rd32(d, cm) == pattern {
                        let fwd = count_pattern(d, cm + 4, hi, pattern) + 4;
                        let back = reverse_count_pattern(d, cm, pattern) as u32;
                        let back = cand - cand.saturating_sub(back).max(lowest);
                        let seg = back as usize + fwd;
                        if seg >= src_pattern_len && fwd <= src_pattern_len {
                            // the full pattern, perhaps followed by more of a match
                            mi = cand + fwd as u32 - src_pattern_len as u32;
                        } else {
                            mi = cand - back;
                            let max_ml = seg.min(src_pattern_len);
                            if longest < max_ml {
                                if ip_idx - mi > MAX_DISTANCE {
                                    break;
                                }
                                longest = max_ml;
                                found = Some((mi - BASE) as usize);
                            }
                            let dn = self.delta(mi);
                            if dn > mi {
                                break;
                            }
                            mi -= dn;
                        }
                        continue;
                    }
                }
            }
            mi -= self.delta(mi + chain_pos);
        }
        found.filter(|_| longest > min_len).map(|m| (longest, ip - m))
    }
}

fn literals_price(n: usize) -> usize {
    if n >= 15 { n + 1 + (n - 15) / 255 } else { n }
}

fn sequence_price(lits: usize, ml: usize) -> usize {
    3 + literals_price(lits) + if ml >= 19 { 1 + (ml - 19) / 255 } else { 0 }
}

fn put_len(out: &mut Vec<u8>, mut n: usize) {
    while n >= 255 {
        out.push(255);
        n -= 255;
    }
    out.push(n as u8);
}

fn sequence(out: &mut Vec<u8>, lits: &[u8], ml: usize, off: usize) {
    let l = lits.len();
    let m = ml - MINMATCH;
    out.push(((l.min(15) as u8) << 4) | m.min(15) as u8);
    if l >= 15 {
        put_len(out, l - 15);
    }
    out.extend_from_slice(lits);
    out.extend_from_slice(&(off as u16).to_le_bytes());
    if m >= 15 {
        put_len(out, m - 15);
    }
}

/// A position of the parser: the price of the cheapest path to it found, and the last step of
/// that path (a match of `mlen` at `off`, or a literal with `mlen` 1 after `litlen` of them).
#[derive(Clone, Copy, Default)]
struct Opt {
    price: u32,
    off: u32,
    mlen: u32,
    litlen: u32,
}

impl Opt {
    fn new(price: usize, off: usize, mlen: usize, litlen: usize) -> Opt {
        Opt { price: price as u32, off: off as u32, mlen: mlen as u32, litlen: litlen as u32 }
    }
    fn price(&self) -> usize {
        self.price as usize
    }
    fn off(&self) -> usize {
        self.off as usize
    }
    fn mlen(&self) -> usize {
        self.mlen as usize
    }
    fn litlen(&self) -> usize {
        self.litlen as usize
    }
}

/// The block `LZ4_compress_HC` gives for `src` at `level` (10 to 12) with room for any output.
pub fn compress(src: &[u8], level: u8) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(bound(src.len()));
    Hc::new().compress_into(src, level, &mut out)?;
    Ok(out)
}

/// The compressor's state, kept to compress block after block (each alone).
pub struct Hc {
    chain: Chain,
    opt: Vec<Opt>,
}

impl Default for Hc {
    fn default() -> Hc {
        Hc::new()
    }
}

impl Hc {
    /// Takes three blocks: the heads (128 KiB), the distances (128 KiB), the parser's array (64 KiB).
    pub fn new() -> Hc {
        Hc { chain: Chain::new(), opt: vec![Opt::default(); OPT_NUM + TRAILING_LITERALS] }
    }

    /// Appends to `out` the block of `src` at `level`, as [`compress`] gives it. `out` grows by
    /// [`crate::block::bound`]`(src.len())` bytes at most.
    pub fn compress_into(&mut self, src: &[u8], level: u8, out: &mut Vec<u8>) -> Result<()> {
        let (searches, sufficient, full) = level_params(level).ok_or(Error("not an optimal level"))?;
        if src.len() > MAX_INPUT {
            return Err(Error("input too large"));
        }
        self.chain.reset();
        block_opt(&mut self.chain, &mut self.opt, src, searches, sufficient, full, out);
        Ok(())
    }
}

fn block_opt(
    chain: &mut Chain,
    opt: &mut [Opt],
    src: &[u8],
    searches: u32,
    sufficient: usize,
    full: bool,
    out: &mut Vec<u8>,
) {
    let sufficient = sufficient.min(OPT_NUM - 1);
    let n = src.len();
    let mut ip = 0;
    let mut anchor = 0;
    if n >= MFLIMIT {
        let mflimit = n - MFLIMIT;
        let hi = n - LASTLITERALS;
        while ip <= mflimit {
            let llen = ip - anchor;
            let Some((first_len, first_off)) = chain.find_longer(src, ip, hi, MINMATCH - 1, searches) else {
                ip += 1;
                continue;
            };
            if first_len > sufficient {
                sequence(out, &src[anchor..ip], first_len, first_off);
                ip += first_len;
                anchor = ip;
                continue;
            }
            for (r, o) in opt[..MINMATCH].iter_mut().enumerate() {
                *o = Opt::new(literals_price(llen + r), 0, 1, llen + r);
            }
            for (ml, o) in opt.iter_mut().enumerate().take(first_len + 1).skip(MINMATCH) {
                *o = Opt::new(sequence_price(llen, ml), first_off, ml, llen);
            }
            let mut last = first_len;
            for a in 1..=TRAILING_LITERALS {
                opt[last + a] = Opt::new(opt[last].price() + literals_price(a), 0, 1, a);
            }
            let mut cur = 1;
            let (best_mlen, best_off);
            'parse: {
                while cur < last {
                    let p = ip + cur;
                    if p > mflimit {
                        break;
                    }
                    let skip = if full {
                        opt[cur + 1].price() <= opt[cur].price() && opt[cur + MINMATCH].price() < opt[cur].price() + 3
                    } else {
                        opt[cur + 1].price() <= opt[cur].price()
                    };
                    if !skip {
                        let min_len = if full { MINMATCH - 1 } else { last - cur };
                        if let Some((ml_new, off)) = chain.find_longer(src, p, hi, min_len, searches) {
                            if ml_new > sufficient || ml_new + cur >= OPT_NUM {
                                best_mlen = ml_new;
                                best_off = off;
                                last = cur + 1;
                                break 'parse;
                            }
                            let base = opt[cur].litlen();
                            for l in 1..MINMATCH {
                                let price = opt[cur].price() - literals_price(base) + literals_price(base + l);
                                if price < opt[cur + l].price() {
                                    opt[cur + l] = Opt::new(price, 0, 1, base + l);
                                }
                            }
                            for ml in MINMATCH..=ml_new {
                                let pos = cur + ml;
                                let (ll, price) = if opt[cur].mlen == 1 {
                                    let ll = opt[cur].litlen();
                                    (ll, if cur > ll { opt[cur - ll].price() } else { 0 } + sequence_price(ll, ml))
                                } else {
                                    (0, opt[cur].price() + sequence_price(0, ml))
                                };
                                if pos > last + TRAILING_LITERALS || price <= opt[pos].price() {
                                    if ml == ml_new && last < pos {
                                        last = pos;
                                    }
                                    opt[pos] = Opt::new(price, off, ml, ll);
                                }
                            }
                            for a in 1..=TRAILING_LITERALS {
                                opt[last + a] = Opt::new(opt[last].price() + literals_price(a), 0, 1, a);
                            }
                        }
                    }
                    cur += 1;
                }
                best_mlen = opt[last].mlen();
                best_off = opt[last].off();
                cur = last - best_mlen;
            }
            // back from the end, the path taken
            let mut cand = cur;
            let (mut sel_ml, mut sel_off) = (best_mlen, best_off);
            loop {
                let (nm, no) = (opt[cand].mlen(), opt[cand].off());
                opt[cand].mlen = sel_ml as u32;
                opt[cand].off = sel_off as u32;
                sel_ml = nm;
                sel_off = no;
                if nm > cand {
                    break;
                }
                cand -= nm;
            }
            let mut r = 0;
            while r < last {
                let (ml, off) = (opt[r].mlen(), opt[r].off());
                if ml == 1 {
                    ip += 1;
                    r += 1;
                    continue;
                }
                r += ml;
                sequence(out, &src[anchor..ip], ml, off);
                ip += ml;
                anchor = ip;
            }
        }
    }
    let l = n - anchor;
    out.push((l.min(15) as u8) << 4);
    if l >= 15 {
        put_len(out, l - 15);
    }
    out.extend_from_slice(&src[anchor..]);
}

// The module `lz4hc-recons` (FORMAT.md §8): the data cut into pieces of a size, each made a block
// at a level, the blocks one after another.

/// The module's parameters: the level and the size of the pieces (FORMAT.md §8).
pub fn params(p: &[u8]) -> Result<(u8, usize)> {
    let (&level, rest) = p.split_first().ok_or_else(corrupt)?;
    let mut at = 0;
    let s = aqr_common::varint::get(rest, &mut at).map_err(|_| corrupt())?;
    if level_params(level).is_none() || !(1..=MAX_INPUT as u64).contains(&s) || at != rest.len() {
        return Err(corrupt());
    }
    Ok((level, s as usize))
}

/// The parameters of `level` and pieces of `size` bytes.
pub fn put_params(level: u8, size: usize) -> Vec<u8> {
    let mut p = vec![level];
    aqr_common::varint::put(&mut p, size as u64);
    p
}

/// The memory plan of the module ([`aqr_api::stack`]): what [`decode_part`] takes beyond its
/// initial memory (`initial` bytes), of parameters `p` and an input of `input` bytes: the state,
/// a piece and its block.
pub fn plan(initial: u64, p: &[u8], input: u64) -> Option<u64> {
    let (_, s) = params(p).ok()?;
    let piece = input.min(s as u64);
    let mut m = aqr_api::stack::Sim::new(initial);
    m.take(4 << HASH_LOG);
    m.take(2 << 16);
    m.take((size_of::<Opt>() * (OPT_NUM + TRAILING_LITERALS)) as u64);
    m.take(piece);
    m.take(bound(piece as usize) as u64);
    Some(m.plan())
}

/// The module on the data of `n` bytes pulled from `src`, put to `sink` (the length of the
/// output is for the caller to check).
pub fn run(p: &[u8], src: &mut dyn Pull, n: u64, sink: &mut dyn Put) -> Result<()> {
    let (level, s) = params(p)?;
    let n = usize::try_from(n).map_err(|_| corrupt())?;
    let mut hc = Hc::new();
    let mut piece = vec![0; n.min(s)];
    let mut out = Vec::with_capacity(bound(n.min(s)));
    let mut left = n;
    while left > 0 {
        let len = left.min(s);
        let piece = &mut piece[..len];
        let mut at = 0;
        while at < len {
            match src.pull(&mut piece[at..]) {
                0 => return Err(Error("data of another length")),
                k => at += k,
            }
        }
        left -= len;
        out.clear();
        hc.compress_into(piece, level, &mut out)?;
        sink.put(&out).ok_or(Error("output of another length"))?;
    }
    Ok(())
}

/// The module as a part module (its entry point, of `aqr_api::entry!`): its input taken and its
/// output put in order through windows of [`crate::part::WINDOW`] pages.
pub fn decode_part(params_len: u64, in_len: u64, size: u64) {
    aqr_api::finish(part(params_len, in_len, size));
}

fn part(params_len: u64, in_len: u64, size: u64) -> Result<()> {
    use aqr_api::Memory;
    // (a level and a varint of five bytes at most)
    let mut buf = [0; 6];
    let p = buf.get_mut(..params_len as usize).ok_or_else(corrupt)?;
    aqr_api::Params::read(0, p);
    let mut data = In::<0>::new(in_len);
    let mut out = Written::new(size);
    run(p, &mut data, in_len, &mut out)?;
    match out.total() == size {
        true => Ok(()),
        false => Err(Error("output of another length")),
    }
}

/// The module on a whole input, natively.
pub fn decode(params: &[u8], inputs: &[&[u8]], len: u64, _threads: usize) -> Result<Vec<u8>> {
    let &[data] = inputs else { return Err(Error("one input wanted")) };
    let mut out = Vec::new();
    run(params, &mut Slice(data), data.len() as u64, &mut out)?;
    match out.len() as u64 == len {
        true => Ok(out),
        false => Err(Error("output of another length")),
    }
}
