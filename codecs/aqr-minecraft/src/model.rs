//! The model of a chunk's holes (FORMAT.md, §5): a section's block states as indices of its
//! palette, each coded as one of its neighbours already coded (or, where none, by its bits), and
//! its light as nibbles from the top down, each of the light above it, to its west and north and
//! of the block there. One walk ([`chunk`]) both codes (an encoder of [`Coder`], given the
//! chunk's NBT) and decodes (a decoder, filling the holes), of a model kept over the chunks of a
//! file.

use aqr_common::arith::{ArithDecoder, ArithEncoder};

use crate::nbt::{self, BLOCK_LIGHT, BLOCKS, COLUMNS, HEIGHTS, Heights, LIGHT, List, SKY_LIGHT, Section};
use crate::{Result, corrupt};

/// An adaptive bit: the probability of a 1 (of 65536), moved by 1/16 of the way to each bit.
#[derive(Clone, Copy)]
pub struct Bit(u16);

impl Default for Bit {
    fn default() -> Self {
        Bit(1 << 15)
    }
}

impl Bit {
    /// Of a probability of a 1 of `p` (of 65536).
    const fn of(p: u16) -> Bit {
        Bit(p)
    }

    #[inline]
    fn p1(self) -> u32 {
        self.0 as u32
    }
}

/// How far a bit moves to each bit (a shift).
const RATE: u32 = 4;

/// A side of the coder: the encoder (writing the bit given and returning it) or the decoder
/// (returning the bit it reads), so that one walk does both.
pub trait Coder {
    fn bit(&mut self, b: &mut Bit, v: bool) -> bool;
    /// Whether the decoder has read past its input.
    fn failed(&self) -> bool;
}

#[inline]
fn update(b: &mut Bit, v: bool) {
    match v {
        true => b.0 += (u16::MAX - b.0) >> RATE,
        false => b.0 -= b.0 >> RATE,
    }
}

impl Coder for ArithEncoder {
    #[inline]
    fn bit(&mut self, b: &mut Bit, v: bool) -> bool {
        self.encode(v, b.p1());
        update(b, v);
        v
    }
    fn failed(&self) -> bool {
        false
    }
}

impl Coder for ArithDecoder<'_> {
    #[inline]
    fn bit(&mut self, b: &mut Bit, _: bool) -> bool {
        let v = self.decode(b.p1());
        update(b, v);
        v
    }
    fn failed(&self) -> bool {
        self.overrun()
    }
}

/// Bits of the index of a slot of the model's tables: of block states, and of light.
pub const BLOCK_BITS: u32 = 18;
pub const LITERAL_BITS: u32 = 16;

/// The probability that a bit of a guess (a neighbour, the light above) starts at: of 65536.
const HIT: u16 = 32768;
pub const TABLE_BITS: u32 = 20;

/// The box of a section's walk of block states: 2 blocks of none before it on each axis (the
/// layer below at y -1), 2 after it on x and z.
const GX: usize = 20;
const GL: usize = GX * GX;
const GRID: usize = GL * 18;

/// The cell of the box of the block at x, z, y.
#[inline]
fn cell(x: usize, z: usize, y: isize) -> usize {
    ((y + 2) as usize) * GL + (z + 2) * GX + x + 2
}

#[inline]
fn slot_of(h: u64, bits: u32) -> usize {
    (h >> (64 - bits)) as usize
}

/// The key of the decisions of a row as the one below.
const ROW: u64 = 0x2_0000_0000_0000;

/// The key of a heightmap's bits.
const HEIGHT: u64 = 0x3_0000_0000_0000;

/// The heightmap (of [`nbt::MAPS`]) each is walked down from where the chunk has it: the world's
/// surface from the top, its air skipped; motion blocking from the surface; the others from
/// motion blocking.
const PARENT: [Option<usize>; 4] = [None, Some(0), Some(1), Some(1)];

/// The states remembered of each map's walks in a chunk: a table of 2^6 (a state's hash, whether
/// its block is a map's entry), filled to 3/4 at most.
const MEMO_BITS: u32 = 6;
const MEMO: usize = 1 << MEMO_BITS;

/// A walk of a heightmap's column: not started (waiting for its parent's, or of none), done, or
/// skipping air from the top (else the Y it starts at).
const WAIT: i32 = i32::MIN;
const DONE: i32 = i32::MIN + 1;
const SKIP: i32 = i32::MAX;

/// Blocks of a section, and of a layer of it.
const BLOCKS_N: usize = 4096;
const LAYER: usize = 256;

/// The most entries of a palette (of 12 bits an index).
pub const PALETTE: usize = 4096;

/// No index (the palette's hashes have one for it, past the most entries), no light.
const NONE: u16 = PALETTE as u16;
const DARK: u8 = 16;

/// The neighbours that a block's index is coded as one of, in order: (x, z, y) offsets.
const NEIGHBOURS: [(i8, i8, i8); 16] = [
    (-1, 0, 0),
    (0, -1, 0),
    (0, 0, -1),
    (-1, -1, 0),
    (1, -1, 0),
    (-1, 0, -1),
    (0, -1, -1),
    (1, 0, -1),
    (0, 1, -1),
    (-2, 0, 0),
    (0, -2, 0),
    (0, 0, -2),
    (-1, 1, -1),
    (1, 1, -1),
    (-1, -1, -1),
    (1, -1, -1),
];

/// The adaptive bits of the model, kept over a file's chunks.
pub struct Model {
    flags: [Bit; 4],
    blocks: Vec<Bit>,
    literals: Vec<Bit>,
    light: Vec<Bit>,
}

impl Default for Model {
    fn default() -> Self {
        Model::new()
    }
}

impl Model {
    pub fn new() -> Model {
        Model {
            flags: [Bit::default(); 4],
            blocks: vec![Bit::of(HIT); 1 << BLOCK_BITS],
            literals: vec![Bit::default(); 1 << LITERAL_BITS],
            // (of each line, the first bit is of the light as guessed, the others of a tree)
            light: (0..1 << TABLE_BITS).map(|i| if i % 16 == 0 { Bit::of(HIT) } else { Bit::default() }).collect(),
        }
    }

    /// The bit of whether a candidate of `kind` is a hole.
    pub fn flag(&mut self, kind: usize) -> &mut Bit {
        &mut self.flags[kind]
    }
}

/// Bytes that a [`Model`] and a [`Work`] take, on WebAssembly as natively: their blocks.
pub fn memory() -> [u64; 3] {
    let bit = core::mem::size_of::<Bit>() as u64;
    [bit << BLOCK_BITS, bit << LITERAL_BITS, bit << TABLE_BITS]
}

/// Buffers of a section's walk.
pub struct Work {
    /// The indices of the section, and of another (the one below, or of the light's blocks).
    idx: Vec<u16>,
    other: Vec<u16>,
    /// The hashes of the palette's entries, and of the other's.
    hashes: Vec<u32>,
    other_hashes: Vec<u32>,
    /// The index (of the section's palette) of each block of the layer below, or [`NONE`].
    below: Vec<u16>,
    /// Light, of the section and of the layer above ([`DARK`] where none).
    light: Vec<u8>,
    above: Vec<u8>,
    /// The box of the walk of block states.
    grid: Vec<u16>,
    /// Of heightmaps: their entries, where each column's walk is, the states each map's walks
    /// found, the columns walked, waiting and starting at each layer of a section, whether each
    /// entry of a section's palette is air, and the sections of blocks by their Y from the top.
    maps: Vec<u16>,
    pos: Vec<i32>,
    memo: Vec<u64>,
    live: Vec<u16>,
    wait: Vec<u16>,
    starts: Vec<u16>,
    air: Vec<bool>,
    order: Vec<u16>,
    /// The hashes of air's entries ([`air_hashes`]).
    air_hashes: [u32; 9],
}

impl Default for Work {
    fn default() -> Self {
        Work::new()
    }
}

impl Work {
    pub fn new() -> Work {
        Work {
            idx: vec![0; BLOCKS_N],
            other: vec![0; BLOCKS_N],
            hashes: Vec::with_capacity(PALETTE + 1),
            other_hashes: Vec::with_capacity(PALETTE),
            below: vec![NONE; LAYER],
            light: vec![0; BLOCKS_N],
            above: vec![DARK; LAYER],
            grid: vec![NONE; GRID],
            maps: vec![0; 4 * COLUMNS],
            pos: vec![WAIT; 4 * COLUMNS],
            memo: vec![0; 4 * MEMO],
            live: vec![0; 4 * COLUMNS],
            wait: vec![0; 4 * COLUMNS],
            starts: vec![0; 4 * COLUMNS],
            air: Vec::with_capacity(PALETTE),
            order: Vec::with_capacity(nbt::SECTIONS),
            air_hashes: air_hashes(),
        }
    }
}

/// Bytes of the blocks of a [`Work`].
pub fn work_memory() -> [u64; 16] {
    let n = BLOCKS_N as u64;
    let p = 4 * (PALETTE as u64 + 1);
    let c = 4 * COLUMNS as u64;
    [
        2 * n,
        2 * n,
        p,
        4 * PALETTE as u64,
        2 * LAYER as u64,
        n,
        LAYER as u64,
        2 * GRID as u64,
        // (of heightmaps)
        2 * c,
        4 * c,
        8 * 4 * MEMO as u64,
        2 * c,
        2 * c,
        2 * c,
        PALETTE as u64,
        2 * nbt::SECTIONS as u64,
    ]
}

#[inline]
fn mix(x: u64) -> u64 {
    (x ^ x >> 29).wrapping_mul(0xbf58_476d_1ce4_e5b9)
}

#[inline]
fn slot(h: u64) -> usize {
    (h >> (64 - TABLE_BITS)) as usize
}

/// The hash of a palette's entry: of its payload's bytes (FNV-1a, its high 32 bits).
fn hash(b: &[u8]) -> u32 {
    (fnv(0xcbf2_9ce4_8422_2325, b) >> 32) as u32
}

/// FNV-1a from `h` over `b`.
fn fnv(mut h: u64, b: &[u8]) -> u64 {
    for &x in b {
        h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// [`hash`] of the bytes of `parts`, one after another.
fn hash_of(parts: &[&[u8]]) -> u32 {
    (parts.iter().fold(0xcbf2_9ce4_8422_2325, |h, p| fnv(h, p)) >> 32) as u32
}

/// The hashes of the palette's entries that are air: `minecraft:air`, `cave_air` and `void_air`,
/// each a string, or a compound of it alone, named `Name` or not named.
fn air_hashes() -> [u32; 9] {
    let names: [&[u8]; 3] = [b"\0\x0dminecraft:air", b"\0\x12minecraft:cave_air", b"\0\x12minecraft:void_air"];
    let mut out = [0; 9];
    for (o, s) in out.chunks_mut(3).zip(names) {
        o[0] = hash_of(&[s]);
        o[1] = hash_of(&[b"\x08\0\x04Name", s, &[0]]);
        o[2] = hash_of(&[b"\x08\0\0", s, &[0]]);
    }
    out
}

/// The hashes of the entries of `list` in `d` into `out`.
fn palette(d: &[u8], list: List, out: &mut Vec<u32>) -> Result<()> {
    out.clear();
    if list.count as usize > PALETTE {
        return Err(corrupt());
    }
    let mut at = list.at as usize;
    for _ in 0..list.count {
        let end = nbt::skip(d, at, list.ty, nbt::DEPTH)?;
        out.push(hash(&d[at..end]));
        at = end;
    }
    Ok(())
}

/// Bits of an index of a palette of `p` entries (at least 4), and the longs of 4096 of them.
pub fn index_bits(p: usize) -> (u32, usize) {
    let bits = (usize::BITS - (p - 1).leading_zeros()).max(4);
    (bits, BLOCKS_N.div_ceil(64 / bits as usize))
}

/// The 4096 indices of `bits` bits packed in the longs at `at` of `d` into `out`.
pub fn unpack(d: &[u8], at: usize, bits: u32, out: &mut [u16]) {
    let per = 64 / bits as usize;
    let mask = (1u64 << bits) - 1;
    for (l, o) in d[at..].as_chunks::<8>().0.iter().zip(out.chunks_mut(per)) {
        let w = u64::from_be_bytes(*l);
        for (j, v) in o.iter_mut().enumerate() {
            *v = (w >> (j as u32 * bits) & mask) as u16;
        }
    }
}

/// `idx` packed into longs of `bits` bits at `at` of `d`.
pub fn pack(idx: &[u16], bits: u32, d: &mut [u8], at: usize) {
    let per = 64 / bits as usize;
    for (l, o) in d[at..].as_chunks_mut::<8>().0.iter_mut().zip(idx.chunks(per)) {
        let w = o.iter().enumerate().fold(0u64, |w, (j, &v)| w | (v as u64) << (j as u32 * bits));
        *l = w.to_be_bytes();
    }
}

/// Whether the block states `data` of the section `s` are a hole that the model makes again: of
/// a palette of 2 to 4096 entries, as many longs as 4096 indices take, each index in the palette
/// and the bits of the longs past the indices zero.
pub fn blocks_hole(d: &[u8], s: &Section) -> bool {
    let (Some(p), Some(a)) = (s.palette, s.data) else { return false };
    let n = p.count as usize;
    if s.twice || !(2..=PALETTE).contains(&n) {
        return false;
    }
    let (bits, longs) = index_bits(n);
    if a.count as usize != longs {
        return false;
    }
    let mut idx = vec![0; longs * (64 / bits as usize)];
    unpack(d, a.at as usize, bits, &mut idx);
    if idx[..BLOCKS_N].iter().any(|&i| i as usize >= n) {
        return false;
    }
    let mut again = vec![0; longs * 8];
    pack(&idx, bits, &mut again, 0);
    again == d[a.at as usize..][..longs * 8]
}

/// The hashes of the blocks of the section `s` in `d`, into `w.other` (as indices) and
/// `w.other_hashes`, or false where it has none: a palette of one entry, or of more and its
/// data of the longs of 4096 indices (an index past the palette taken as no block).
fn blocks_of(d: &[u8], s: &Section, w: &mut Work) -> Result<bool> {
    let Some(p) = s.palette else { return Ok(false) };
    if p.count == 0 || p.count as usize > PALETTE {
        return Ok(false);
    }
    palette(d, p, &mut w.other_hashes)?;
    if p.count == 1 {
        w.other.fill(0);
        return Ok(true);
    }
    let (bits, longs) = index_bits(p.count as usize);
    match s.data {
        Some(a) if a.count as usize == longs => {
            unpack(d, a.at as usize, bits, &mut w.other);
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// The hash of `w.other[i]`, or none.
fn other_hash(w: &Work, i: usize) -> Option<u32> {
    w.other_hashes.get(w.other[i] as usize).copied()
}

/// The section's block states (`d` at its data) coded: of `orig` (encoding) or decoded.
#[inline(never)]
fn blocks<C: Coder>(
    c: &mut C,
    m: &mut Model,
    w: &mut Work,
    d: &mut [u8],
    secs: &[Section],
    s: usize,
    orig: Option<&[u8]>,
) -> Result<()> {
    let sec = &secs[s];
    let (Some(p), Some(a)) = (sec.palette, sec.data) else { return Err(corrupt()) };
    let n = p.count as usize;
    if sec.twice || !(2..=PALETTE).contains(&n) {
        return Err(corrupt());
    }
    let (bits, longs) = index_bits(n);
    if a.count as usize != longs {
        return Err(corrupt());
    }
    let lit_bits = usize::BITS - (n - 1).leading_zeros();
    palette(d, p, &mut w.hashes)?;
    // the layer below: the top of the section before, of the Y below
    w.below.fill(NONE);
    let under = sec.y.and_then(|y| {
        let t = secs[..s].iter().rposition(|t| t.palette.is_some())?;
        (secs[t].y? as i16 == y as i16 - 1).then_some(t)
    });
    if let Some(t) = under
        && blocks_of(d, &secs[t], w)?
    {
        let mut last = (u32::MAX, NONE);
        for i in 0..LAYER {
            let Some(h) = other_hash(w, BLOCKS_N - LAYER + i) else { continue };
            if h != last.0 {
                last = (h, w.hashes.iter().position(|&x| x == h).map_or(NONE, |j| j as u16));
            }
            w.below[i] = last.1;
        }
    }
    if let Some(o) = orig {
        unpack(o, a.at as usize, bits, &mut w.idx);
    }
    // the section in a box of none around it, the layer below in place: a neighbour is one load
    let g = &mut w.grid;
    g.fill(NONE);
    for (z, row) in w.below.chunks(16).enumerate() {
        g[cell(0, z, -1)..][..16].copy_from_slice(row);
    }
    w.hashes.resize(PALETTE + 1, 0);
    w.hashes[NONE as usize] = 0x5555_5555;
    let hashes = &w.hashes;
    let offsets = NEIGHBOURS.map(|(dx, dz, dy)| dx as isize + dz as isize * GX as isize + dy as isize * GL as isize);
    // each row: as the row below (where there is one), else block by block
    let mut copied = [0u8; 16];
    let mut last = 0u64;
    for r in 0..BLOCKS_N / 16 {
        let (z, y) = (r & 15, (r >> 4) as isize);
        let at = cell(0, z, y);
        let below = at - GL;
        if g[below] != NONE {
            let same = w.idx[r * 16..r * 16 + 16] == g[below..below + 16];
            let flat = g[below..below + 16].iter().all(|&v| v == g[below]) as u64;
            let key = ROW ^ last ^ (copied[z] as u64) << 1 ^ flat << 2 ^ (hashes[g[below] as usize] as u64) << 8;
            if c.bit(&mut m.blocks[slot_of(mix(key), BLOCK_BITS)], same) {
                g.copy_within(below..below + 16, at);
                copied[z] = 1;
                last = 1;
                continue;
            }
        }
        copied[z] = 0;
        last = 0;
        for x in 0..16 {
            g[at + x] = block(c, m, g, at + x, &offsets, hashes, w.idx[r * 16 + x], lit_bits, n)?;
        }
    }
    for (i, row) in w.idx.chunks_mut(16).enumerate() {
        row.copy_from_slice(&g[cell(0, i & 15, (i >> 4) as isize)..][..16]);
    }
    if c.failed() {
        return Err(corrupt());
    }
    pack(&w.idx, bits, d, a.at as usize);
    Ok(())
}

/// A block's index coded (`truth`, encoding) or decoded, its neighbours in the box `g` around
/// its cell `at`: as the first of them it is, else by its `lit_bits` bits (of a palette of `n`).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn block<C: Coder>(
    c: &mut C,
    m: &mut Model,
    g: &[u16],
    at: usize,
    offsets: &[isize; 16],
    hashes: &[u32],
    truth: u16,
    lit_bits: u32,
    n: usize,
) -> Result<u16> {
    let nb = |ci: usize| g[(at as isize + offsets[ci]) as usize];
    let (wv, nv, dv) = (nb(0), nb(1), nb(2));
    let pat = (wv == nv) as u64 | ((wv == dv) as u64) << 1 | ((nv == dv) as u64) << 2;
    let key_of = |ci: usize, k: usize, v: u16| {
        let other = if ci == 0 { dv } else { wv };
        ((ci as u64 * 8 + pat) * 16 + k as u64)
            ^ (hashes[v as usize] as u64) << 16
            ^ (hashes[other as usize] as u64) << 40
    };
    // the block to the west first, the others then (each once)
    if wv != NONE && c.bit(&mut m.blocks[slot_of(mix(key_of(0, 1, wv)), BLOCK_BITS)], truth == wv) {
        return Ok(wv);
    }
    let mut seen = [NONE; 16];
    let mut k = 0;
    if wv != NONE {
        seen[0] = wv;
        k = 1;
    }
    for ci in 1..NEIGHBOURS.len() {
        let v = nb(ci);
        if v == NONE || seen[..k].contains(&v) {
            continue;
        }
        seen[k] = v;
        k += 1;
        if c.bit(&mut m.blocks[slot_of(mix(key_of(ci, k, v)), BLOCK_BITS)], truth == v) {
            return Ok(v);
        }
    }
    // its bits, of the block to its west
    let base = mix(0x1_0000_0000_0000 ^ (hashes[wv as usize] as u64) << 8);
    let mut node = 1u64;
    for b in (0..lit_bits).rev() {
        let bit = c.bit(&mut m.literals[slot_of(base ^ mix(node), LITERAL_BITS)], truth >> b & 1 != 0);
        node = node << 1 | bit as u64;
    }
    let v = (node - (1 << lit_bits)) as u16;
    match (v as usize) < n {
        true => Ok(v),
        false => Err(corrupt()),
    }
}

/// The section's light of `kind` (`d` at its array) coded: of `orig` (encoding) or decoded.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn light<C: Coder>(
    c: &mut C,
    m: &mut Model,
    w: &mut Work,
    d: &mut [u8],
    secs: &[Section],
    s: usize,
    kind: usize,
    orig: Option<&[u8]>,
) -> Result<()> {
    let sec = &secs[s];
    let l = kind - BLOCK_LIGHT;
    let Some(a) = sec.light[l] else { return Err(corrupt()) };
    if sec.twice || a.count as usize != LIGHT {
        return Err(corrupt());
    }
    // the layer above: the bottom of the section after, of the Y above
    w.above.fill(DARK);
    let over = sec.y.and_then(|y| {
        let t = s + 1 + secs[s + 1..].iter().position(|t| t.light[l].is_some())?;
        (secs[t].y? as i16 == y as i16 + 1).then_some(t)
    });
    let mut state = 17u64;
    if let Some(t) = over {
        let at = secs[t].light[l].unwrap().at as usize;
        if secs[t].light[l].unwrap().count as usize == LIGHT {
            for i in 0..LAYER {
                w.above[i] = d[at + i / 2] >> (i % 2 * 4) & 15;
            }
            state = match w.above.iter().all(|&v| v == w.above[0]) {
                true => w.above[0] as u64,
                false => 16,
            };
        }
    }
    let has_blocks = blocks_of(d, sec, w)?;
    let at = a.at as usize;
    if let Some(o) = orig {
        for i in 0..BLOCKS_N {
            w.light[i] = o[at + i / 2] >> (i % 2 * 4) & 15;
        }
    }
    let tag = (kind as u64) << 56;
    let uniform = w.light.iter().all(|&v| v == w.light[0]);
    if c.bit(&mut m.light[slot(mix(tag ^ 0x100 ^ state))], uniform) {
        let base = mix(tag ^ 0x200 ^ state);
        let v = tree(c, &mut m.light, base, w.light[0]);
        w.light.fill(v);
    } else {
        let has_above = over.is_some();
        let mut last = 0;
        for y in (0..16).rev() {
            for z in 0..16 {
                light_row(c, m, w, tag, y, z, z == 0, has_above, has_blocks, &mut last);
            }
        }
    }
    if c.failed() {
        return Err(corrupt());
    }
    for (i, b) in d[at..at + LIGHT].iter_mut().enumerate() {
        *b = w.light[2 * i] | w.light[2 * i + 1] << 4;
    }
    Ok(())
}

/// A row of light coded or decoded (into `w.light`): as the row above, else each nibble (`first`:
/// of no row to its north).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn light_row<C: Coder>(
    c: &mut C,
    m: &mut Model,
    w: &mut Work,
    tag: u64,
    y: usize,
    z: usize,
    first: bool,
    has_above: bool,
    has_blocks: bool,
    last: &mut u64,
) {
    let r = y * LAYER + z * 16;
    if y < 15 || has_above {
        let up: [u8; 16] = match y {
            15 => w.above[z * 16..][..16].try_into().unwrap(),
            _ => w.light[r + LAYER..][..16].try_into().unwrap(),
        };
        let flat = up.iter().all(|&v| v == up[0]) as u64;
        let b0 = if has_blocks { other_hash(w, r).unwrap_or(0) } else { 0 } as u64;
        let key = tag ^ 0x300 ^ *last ^ flat << 1 ^ (up[0] as u64) << 2 ^ b0 << 24;
        let same = w.light[r..r + 16] == up;
        *last = c.bit(&mut m.light[slot(mix(key))], same) as u64;
        if *last != 0 {
            w.light[r..r + 16].copy_from_slice(&up);
            return;
        }
    }
    for x in 0..16 {
        let i = r + x;
        let u = if y < 15 { w.light[i + LAYER] } else { w.above[i & 255] };
        let wv = if x > 0 { w.light[i - 1] } else { DARK };
        let nv = if !first { w.light[i - 16] } else { DARK };
        let b = if has_blocks { other_hash(w, i).unwrap_or(0) } else { 0 };
        let key = tag ^ (u as u64 | (wv as u64) << 5 | (nv as u64) << 10) ^ (b as u64) << 24;
        // as the light above (or west, or north, or none), else its bits
        let guess = [u, wv, nv, 0].into_iter().find(|&v| v != DARK).unwrap();
        let at = slot(mix(key)) & !15;
        w.light[i] = match c.bit(&mut m.light[at], w.light[i] == guess) {
            true => guess,
            false => tree(c, &mut m.light, mix(key), w.light[i]),
        };
    }
}

/// A nibble by a binary tree of the bits of `t` at the 16 slots from `base`'s.
#[inline]
fn tree<C: Coder>(c: &mut C, t: &mut [Bit], base: u64, v: u8) -> u8 {
    let at = slot(base) & !15;
    let mut node = 1usize;
    for b in (0..4).rev() {
        let bit = c.bit(&mut t[at + node], v >> b & 1 != 0);
        node = node << 1 | bit as usize;
    }
    (node - 16) as u8
}

/// The heightmaps of `hs` that are holes made (into `w.maps`, and packed into `d`): each column
/// walked down from its start (the entry of its parent's, else the first block not air from the
/// top), deciding at each block whether the entry is there (as the map decided its state before
/// in the chunk, else by a bit of `code`, of a key and the bit encoded), else 0 past the lowest
/// section of blocks. Encoding (`orig`, the chunk's NBT), whether each map is made again so;
/// decoding, all of them or an error.
#[inline(never)]
fn heights(
    code: &mut dyn FnMut(u64, bool) -> bool,
    w: &mut Work,
    d: &mut [u8],
    secs: &[Section],
    hs: &Heights,
    orig: Option<&[u8]>,
) -> Result<[bool; 4]> {
    let hole = hs.maps.map(|a| a.is_some_and(|a| a.hole));
    let mut ok = hole;
    if !hole.contains(&true) {
        return Ok(ok);
    }
    if hs.twice {
        return Err(corrupt());
    }
    // the sections of blocks by their Y, from the top (the first of each Y)
    w.order.clear();
    for (s, sec) in secs.iter().enumerate() {
        if let (Some(y), Some(_)) = (sec.y, sec.palette)
            && !w.order.iter().any(|&t| secs[t as usize].y == Some(y))
        {
            w.order.push(s as u16);
        }
    }
    w.order.sort_unstable_by_key(|&s| core::cmp::Reverse(secs[s as usize].y));
    let (Some(&hi), Some(&lo)) = (w.order.first(), w.order.last()) else { return Err(corrupt()) };
    let y_of = |s: u16| secs[s as usize].y.unwrap() as i32 * 16;
    let (top, base) = (y_of(hi) + 15, y_of(lo));
    // the entries known (of maps not holes, and encoding of all), and each walk's start
    let mut most = [0u32; 4];
    for (k, (a, most)) in hs.maps.iter().zip(&mut most).enumerate() {
        let Some(a) = a else { continue };
        let bits = nbt::height_bits(a.count).ok_or_else(corrupt)?;
        *most = (1 << bits) - 1;
        let at = a.at as usize;
        let at = at..at + 8 * a.count as usize;
        let maps = &mut w.maps[k * COLUMNS..][..COLUMNS];
        match (a.hole, orig) {
            (_, Some(o)) => unpack(o.get(at).ok_or_else(corrupt)?, 0, bits, maps),
            (false, None) => unpack(d.get(at).ok_or_else(corrupt)?, 0, bits, maps),
            (true, None) => maps.fill(0),
        }
    }
    let start = |v: u16| if v == 0 { WAIT } else { base + v as i32 - 1 };
    // of each map, the columns waiting for their walk (skipping air, or of a start below), and
    // those walked (of a start at or above the layer)
    let (mut wait, mut live) = ([0usize; 4], [0usize; 4]);
    for k in (0..4).filter(|&k| hole[k]) {
        for col in 0..COLUMNS {
            let p = match PARENT[k].filter(|&p| hs.maps[p].is_some()) {
                None => SKIP,
                Some(p) if hole[p] => WAIT,
                Some(p) => start(w.maps[p * COLUMNS + col]),
            };
            w.pos[k * COLUMNS + col] = p;
            if p != WAIT {
                w.wait[k * COLUMNS + wait[k]] = col as u16;
                wait[k] += 1;
            }
        }
    }
    // of the section, the columns starting at each of its layers
    let mut starts = [[0u16; 17]; 4];
    // the states found (of each map: none yet)
    w.memo.fill(0);
    let mut seen = [0usize; 4];
    let mut next = 0;
    let mut has = None;
    let mut y = top;
    while y >= base {
        let ly = y.rem_euclid(16) as usize;
        // (done where no walk is left: walked, waiting, or starting at this layer or below)
        if live.iter().chain(&wait).all(|&n| n == 0) && starts.iter().all(|s| s[ly + 1] == 0) {
            break;
        }
        if ly == 15 {
            let mut sec = None;
            if next < w.order.len() && y_of(w.order[next]) == y - 15 {
                sec = Some(w.order[next] as usize);
                next += 1;
            }
            // a section of air alone (missing, or of a palette of air alone), where no walk but
            // of air is in it: passed
            let air = match sec.and_then(|s| secs[s].palette) {
                None => true,
                Some(p) if p.count == 1 => {
                    palette(d, p, &mut w.other_hashes)?;
                    w.air_hashes.contains(&w.other_hashes[0])
                }
                Some(_) => false,
            };
            let walked = |k: usize| {
                live[k] > 0
                    || w.wait[k * COLUMNS..][..wait[k]]
                        .iter()
                        .any(|&c| (y - 15..SKIP).contains(&w.pos[k * COLUMNS + c as usize]))
            };
            if air && !(0..4).any(walked) {
                y -= 16;
                continue;
            }
            // its blocks and which of its palette's entries are air (a section missing is of air,
            // one without blocks of none)
            has = None;
            if let Some(s) = sec {
                has = Some(blocks_of(d, &secs[s], w)?);
                w.air.clear();
                w.air.extend(w.other_hashes.iter().map(|&h| w.air_hashes.contains(&h)));
            }
            // the walks starting in it: of the first block not air of a column skipping air, or
            // of their start (those above the section at its top layer), by their layer
            for k in 0..4 {
                let lo = y - 15;
                let starting = |p: i32| p != SKIP && p >= lo;
                let layer = |p: i32| (p - lo).min(15) as usize;
                let mut n = [0u16; 16];
                for e in 0..wait[k] {
                    let col = w.wait[k * COLUMNS + e] as usize;
                    let i = k * COLUMNS + col;
                    if w.pos[i] == SKIP {
                        let first = match has {
                            Some(true) => {
                                (0..16).rev().find(|&l| w.air.get(w.other[l * LAYER + col] as usize) != Some(&true))
                            }
                            Some(false) => Some(15),
                            None => None,
                        };
                        if let Some(l) = first {
                            w.pos[i] = lo + l as i32;
                        }
                    }
                    if starting(w.pos[i]) {
                        n[layer(w.pos[i])] += 1;
                    }
                }
                // (counted, then put in order of their layers, the others kept waiting)
                for l in 0..16 {
                    starts[k][l + 1] = starts[k][l] + n[l];
                }
                let mut at = starts[k];
                let mut kept = 0;
                for e in 0..wait[k] {
                    let col = w.wait[k * COLUMNS + e];
                    let p = w.pos[k * COLUMNS + col as usize];
                    match starting(p) {
                        true => {
                            w.starts[k * COLUMNS + at[layer(p)] as usize] = col;
                            at[layer(p)] += 1;
                        }
                        false => {
                            w.wait[k * COLUMNS + kept] = col;
                            kept += 1;
                        }
                    }
                }
                wait[k] = kept;
            }
        }
        for k in 0..4 {
            for e in starts[k][ly]..starts[k][ly + 1] {
                w.live[k * COLUMNS + live[k]] = w.starts[k * COLUMNS + e as usize];
                live[k] += 1;
            }
            let mut kept = 0;
            for e in 0..live[k] {
                let col = w.live[k * COLUMNS + e] as usize;
                let i = k * COLUMNS + col;
                let p = w.pos[i];
                let h = match has {
                    Some(true) => {
                        w.other_hashes.get(w.other[ly * LAYER + col] as usize).copied().unwrap_or(0x5555_5555)
                    }
                    Some(false) => 0x5555_5555,
                    None => 0,
                };
                // a block of a state found in the chunk's walks of the map before is as it was (a
                // heightmap is of its states' properties), else a bit, remembered
                let v = (y - base + 1) as u32;
                let memo = &mut w.memo[k * MEMO..][..MEMO];
                let mut slot = (h.wrapping_mul(0x9e37_79b1) >> (32 - MEMO_BITS)) as usize;
                while memo[slot] != 0 && (memo[slot] >> 2) as u32 != h {
                    slot = (slot + 1) % MEMO;
                }
                let stop = match memo[slot] {
                    0 => {
                        let key = HEIGHT ^ k as u64 ^ ((p == y) as u64) << 2 ^ (h as u64) << 8;
                        let stop = code(key, w.maps[i] as u32 == v);
                        if seen[k] < MEMO * 3 / 4 {
                            memo[slot] = (h as u64) << 2 | 1 | (stop as u64) << 1;
                            seen[k] += 1;
                        }
                        stop
                    }
                    m => {
                        // (encoding, a map not of its states' properties is not made so)
                        let stop = m & 2 != 0;
                        ok[k] &= orig.is_none() || stop == (w.maps[i] as u32 == v);
                        stop
                    }
                };
                if !stop {
                    w.live[k * COLUMNS + kept] = col as u16;
                    kept += 1;
                    continue;
                }
                if v > most[k] {
                    return Err(corrupt());
                }
                w.maps[i] = v as u16;
                w.pos[i] = DONE;
                for j in (k + 1..4).filter(|&j| hole[j] && PARENT[j] == Some(k)) {
                    w.pos[j * COLUMNS + col] = y;
                    w.live[j * COLUMNS + live[j]] = col as u16;
                    live[j] += 1;
                }
            }
            live[k] = kept;
        }
        y -= 1;
    }
    // the columns not found: 0 (encoding, a map of another there is not made so)
    for k in (0..4).filter(|&k| hole[k]) {
        for col in 0..COLUMNS {
            let i = k * COLUMNS + col;
            if w.pos[i] != DONE {
                ok[k] &= w.maps[i] == 0;
                w.maps[i] = 0;
            }
        }
    }
    for k in (0..4).filter(|&k| hole[k]) {
        let a = hs.maps[k].unwrap();
        pack(&w.maps[k * COLUMNS..][..COLUMNS], nbt::height_bits(a.count).unwrap(), d, a.at as usize);
    }
    Ok(ok)
}

/// Which of the heightmaps of the chunk's NBT `d` (parsed into `secs` and `hs`, none a hole) are
/// holes that the model makes again: of an entry's bits as [`nbt::height_bits`] has them, packed
/// so, and each column found by the walk of [`heights`] of the others that are.
pub fn heights_holes(d: &[u8], secs: &[Section], hs: &Heights) -> [bool; 4] {
    let mut hole = [false; 4];
    if hs.twice {
        return hole;
    }
    for (a, hole) in hs.maps.iter().zip(&mut hole) {
        let Some(a) = a else { continue };
        let Some(bits) = nbt::height_bits(a.count) else { continue };
        let at = a.at as usize;
        let mut v = [0u16; COLUMNS];
        let mut again = vec![0; 8 * a.count as usize];
        unpack(d, at, bits, &mut v);
        pack(&v, bits, &mut again, 0);
        *hole = again == d[at..at + again.len()];
    }
    let mut w = Work::new();
    let mut z = d.to_vec();
    loop {
        let mut t = *hs;
        for (m, h) in t.maps.iter_mut().zip(hole) {
            if let Some(a) = m {
                a.hole = h;
            }
        }
        let Ok(ok) = heights(&mut |_, v| v, &mut w, &mut z, secs, &t, Some(d)) else { return [false; 4] };
        if ok == hole {
            return hole;
        }
        // those not made let go, but where their parent was not (they may be, walked from its)
        let failed = [0, 1, 2, 3].map(|k| hole[k] && !ok[k]);
        for k in 0..4 {
            hole[k] &= !(failed[k] && !PARENT[k].is_some_and(|p| failed[p]));
        }
    }
}

/// The holes of a chunk (its NBT `d`, parsed into `secs` and `hs`) coded: the block states of
/// each section in order, then the block light, then the sky light, of each section from the
/// last, then its heightmaps; encoding, of the chunk's NBT `orig` (its holes zero in `d`, and
/// filled as they are coded).
pub fn chunk<C: Coder>(
    c: &mut C,
    m: &mut Model,
    w: &mut Work,
    d: &mut [u8],
    secs: &[Section],
    hs: &Heights,
    orig: Option<&[u8]>,
) -> Result<()> {
    for s in 0..secs.len() {
        if secs[s].data.is_some_and(|a| a.hole) {
            blocks(c, m, w, d, secs, s, orig)?;
        }
    }
    for kind in [BLOCK_LIGHT, SKY_LIGHT] {
        for s in (0..secs.len()).rev() {
            if secs[s].light[kind - BLOCK_LIGHT].is_some_and(|a| a.hole) {
                light(c, m, w, d, secs, s, kind, orig)?;
            }
        }
    }
    let blocks = &mut m.blocks;
    let ok = heights(&mut |key, v| c.bit(&mut blocks[slot_of(mix(key), BLOCK_BITS)], v), w, d, secs, hs, orig)?;
    if c.failed() || ok != hs.maps.map(|a| a.is_some_and(|a| a.hole)) {
        return Err(corrupt());
    }
    Ok(())
}

/// The kinds of holes, for [`crate::nbt::Candidate::kind`].
pub const KINDS: [usize; 4] = [BLOCKS, BLOCK_LIGHT, SKY_LIGHT, HEIGHTS];
