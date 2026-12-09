//! Static-model rANS: per-table frequencies counted in a first pass and stored with the
//! data as quantised logarithms, four interleaved 32-bit states with 16-bit
//! renormalisation, byte output. `BITS` (at most 12) is the probability resolution; the
//! symbols of the decoding tables are `u8` (alphabets of up to 256, smaller tables) or `u16`.
//!
//! Also the LSB-first bit I/O the tables are written with ([`BitW`], [`BitR`]); `MSB` picks
//! the bit order of the fields of their Elias gamma codes.

use crate::Corrupt;

/// States stay below 2^31, where the reciprocal division of the encoder is exact.
const RANS_L: u32 = 1 << 15;

/// Frequencies are stored as quantised logarithms, `STEPS` per octave; the weight of level
/// `l` (1..) is about `2^(l / STEPS)`. Level 0 means the symbol is absent.
const STEPS: u32 = 4;
const LEVELS: usize = 64;

/// The level the differences of a table start from: the largest count's, which is the first level
/// coded more often than any other (and the next ones are close to it).
const START: i32 = (LEVELS - 1) as i32;

/// Integer weights of the levels: 2^((l - 1) / STEPS) * 256, truncated, computed exactly once at
/// compile time from a table of 2^(k/4) in fixed point, so that both sides agree bit for bit.
static WEIGHT: [u64; LEVELS] = {
    // 2^(k/4) * 2^16 for k = 0..4.
    const FRAC: [u64; 4] = [65536, 77936, 92682, 110218];
    let mut t = [0u64; LEVELS];
    let mut l = 1;
    while l < LEVELS {
        let k = (l - 1) as u32;
        t[l] = (FRAC[(k % STEPS) as usize] << (k / STEPS)) >> 8;
        l += 1;
    }
    t
};

const fn check_bits(bits: u32) {
    assert!(bits >= 1 && bits <= 12, "frequencies and cumulative frequencies are packed in 13 bits");
}

/// The level of `count` in a table whose largest count is `max`: the largest maps to the
/// top level, and ratios beyond what the resolution resolves are clamped.
fn level_of(count: u32, max: u32) -> u8 {
    if count == 0 {
        return 0;
    }
    let l = (LEVELS - 1) as f64 + (STEPS as f64 * (count as f64 / max as f64).log2()).round();
    l.max(1.0) as u8
}

/// Normalised frequencies (summing to `1 << BITS`) from quantised levels (both sides).
fn freqs_from_levels<const BITS: u32>(levels: &[u8]) -> Result<Vec<u32>, Corrupt> {
    let mut f = Vec::with_capacity(levels.len());
    f.extend(levels.iter().map(|&l| l as u32));
    normalise::<BITS>(&mut f)?;
    Ok(f)
}

/// [`freqs_from_levels`] in place: `f` the levels, made their frequencies.
fn normalise<const BITS: u32>(f: &mut [u32]) -> Result<(), Corrupt> {
    const { check_bits(BITS) };
    let scale = 1u32 << BITS;
    let n = f.len();
    let nz = f.iter().filter(|&&l| l > 0).count();
    if nz == 0 {
        // An unused table: any valid one will do (none, of no symbols).
        if let Some(first) = f.first_mut() {
            *first = scale;
        }
        return Ok(());
    }
    if nz > scale as usize {
        return Err(Corrupt("too many symbols for the probability resolution"));
    }
    let sum: u64 = f.iter().map(|&l| WEIGHT[l as usize]).sum();
    let mut tot = 0u32;
    for v in f.iter_mut() {
        if *v > 0 {
            *v = ((WEIGHT[*v as usize] * scale as u64 / sum) as u32).max(1);
            tot += *v;
        }
    }
    // Fix the rounding on the largest frequencies (first index wins ties).
    while tot != scale {
        let m = (0..n).max_by_key(|&i| (f[i], std::cmp::Reverse(i))).unwrap();
        if tot < scale {
            f[m] += scale - tot;
            tot = scale;
        } else {
            let d = (tot - scale).min(f[m] - 1);
            if d == 0 {
                return Err(Corrupt("unnormalisable table"));
            }
            f[m] -= d;
            tot -= d;
        }
    }
    Ok(())
}

/// Writes the levels of `counts` (a used table) and returns the frequencies both sides
/// will use. Panics where more than `1 << BITS` symbols are used: they cannot all have a
/// frequency.
pub fn write_table<const BITS: u32, const MSB: bool>(w: &mut BitW<MSB>, counts: &[u32]) -> Vec<u32> {
    let n = counts.len();
    let max = counts.iter().copied().max().unwrap_or(0);
    let levels: Vec<u8> = counts.iter().map(|&c| level_of(c, max)).collect();
    // Each level as the zigzag difference from the previous one (from [`START`] for the first), with an
    // Elias-gamma code; zeros (absent symbols) are runs.
    let mut prev = START;
    let mut i = 0;
    while i < n {
        let l = levels[i] as i32;
        if l == 0 {
            let mut run = 0;
            while i + run < n && levels[i + run] == 0 {
                run += 1;
            }
            w.gamma(0);
            w.gamma(run as u32 - 1);
            i += run;
            continue;
        }
        let d = l - prev;
        let z = if d > 0 { 2 * d as u32 - 1 } else { 2 * (-d) as u32 };
        // 0 is reserved for runs of absent symbols.
        w.gamma(z + 1);
        prev = l;
        i += 1;
    }
    freqs_from_levels::<BITS>(&levels).expect("valid levels")
}

/// Reads a table of `n` symbols written by [`write_table`].
pub fn read_table<const BITS: u32, const MSB: bool>(r: &mut BitR<MSB>, n: usize) -> Result<Vec<u32>, Corrupt> {
    let mut f = Vec::with_capacity(n);
    read_table_into::<BITS, MSB>(r, n, &mut f)?;
    Ok(f)
}

/// [`read_table`], the frequencies appended to `out` (in its room, where it has it).
pub fn read_table_into<const BITS: u32, const MSB: bool>(
    r: &mut BitR<MSB>,
    n: usize,
    out: &mut Vec<u32>,
) -> Result<(), Corrupt> {
    let start = out.len();
    out.resize(start + n, 0);
    let levels = &mut out[start..];
    let mut prev = START;
    let mut i = 0;
    while i < n {
        let z = r.gamma()?;
        if z == 0 {
            let run = r.gamma()? as usize + 1;
            if i + run > n {
                return Err(Corrupt("bad table"));
            }
            i += run;
            continue;
        }
        let z = z - 1;
        // (a step past the levels is bad, and keeps the arithmetic within `i32`)
        if z > 2 * LEVELS as u32 {
            return Err(Corrupt("bad table"));
        }
        let d = if z & 1 == 1 { (z as i32 + 1) / 2 } else { -(z as i32 / 2) };
        let l = prev + d;
        if !(1..LEVELS as i32).contains(&l) {
            return Err(Corrupt("bad table"));
        }
        levels[i] = l as u32;
        prev = l;
        i += 1;
    }
    normalise::<BITS>(levels)
}

/// Estimated bits to code `counts` with its own exact table (data only).
pub fn cost(counts: &[u32]) -> f64 {
    let tot: f64 = counts.iter().map(|&c| c as f64).sum();
    counts.iter().filter(|&&c| c > 0).map(|&c| c as f64 * (tot / c as f64).log2()).sum()
}

/// A symbol in the decoding tables.
pub trait Symbol: Copy + Default {
    /// Alphabet size limit.
    const MAX: usize;
    /// log2 of the per-table stride if fixed (the full alphabet, for small symbols: a
    /// constant shift in the decoder).
    const STRIDE_LOG: Option<u32>;
    fn new(s: usize) -> Self;
    fn get(self) -> usize;
}

impl Symbol for u8 {
    const MAX: usize = 1 << 8;
    const STRIDE_LOG: Option<u32> = Some(8);
    #[inline(always)]
    fn new(s: usize) -> Self {
        s as u8
    }
    #[inline(always)]
    fn get(self) -> usize {
        self as usize
    }
}

impl Symbol for u16 {
    const MAX: usize = 1 << 16;
    const STRIDE_LOG: Option<u32> = None;
    #[inline(always)]
    fn new(s: usize) -> Self {
        s as u16
    }
    #[inline(always)]
    fn get(self) -> usize {
        self as usize
    }
}

/// log2 of the per-table stride of the flat symbol arrays: the largest alphabet, rounded
/// up to a power of two.
fn stride_log<'a>(freqs: impl Iterator<Item = &'a [u32]>) -> u32 {
    freqs.map(|f| f.len()).max().unwrap_or(1).next_power_of_two().trailing_zeros()
}

/// Decoding tables, flat: per table the symbol of every slot, and per symbol its frequency
/// and cumulative frequency.
pub struct Tables<S: Symbol, const BITS: u32> {
    lut: Vec<S>,
    fc: Vec<u32>,
    /// log2 of the symbols per table in `fc`.
    shift: u32,
    n: usize,
}

impl<S: Symbol, const BITS: u32> Tables<S, BITS> {
    /// `freqs[t]` must sum to `1 << BITS` (from [`write_table`] or [`read_table`]).
    pub fn new(freqs: &[Vec<u32>]) -> Self {
        Self::of(freqs.len(), |t| &freqs[t])
    }

    /// [`Tables::new`] of `n` tables, table `t` `freqs(t)`.
    pub fn of<'a>(n: usize, freqs: impl Fn(usize) -> &'a [u32]) -> Self {
        const { check_bits(BITS) };
        let scale = 1usize << BITS;
        let shift = S::STRIDE_LOG.unwrap_or_else(|| stride_log((0..n).map(&freqs)));
        let mut lut = vec![S::default(); n * scale];
        let mut fc = vec![0u32; n << shift];
        for t in 0..n {
            let f = freqs(t);
            assert!(f.len() <= S::MAX);
            let l = &mut lut[t * scale..];
            let mut acc = 0u32;
            for (s, &fs) in f.iter().enumerate() {
                fc[(t << shift) + s] = fs | acc << 16;
                l[acc as usize..(acc + fs) as usize].fill(S::new(s));
                acc += fs;
            }
        }
        Tables { lut, fc, shift, n }
    }

    /// No tables, with room for `n` of them that [`Tables::rebuild`] makes (of symbols with a
    /// fixed stride): the memory is taken here, once.
    pub fn with_room(n: usize) -> Self {
        let shift = S::STRIDE_LOG.expect("a fixed stride");
        Tables { lut: Vec::with_capacity(n << BITS), fc: Vec::with_capacity(n << shift), shift, n: 0 }
    }

    /// [`Tables::with_room`] of tables whose strides are `1 << shift` (the alphabet's size
    /// rounded up to a power of two, as [`Tables::of`] finds it for symbols of no fixed stride).
    pub fn with_room_shift(n: usize, shift: u32) -> Self {
        Tables { lut: Vec::with_capacity(n << BITS), fc: Vec::with_capacity(n << shift), shift, n: 0 }
    }

    /// [`Tables::of`] of `n` tables in the room of these tables (as [`Tables::with_room`] made
    /// them: `n` at most), nothing taken.
    pub fn rebuild<'a>(&mut self, n: usize, freqs: impl Fn(usize) -> &'a [u32]) {
        const { check_bits(BITS) };
        assert!(n << BITS <= self.lut.capacity() && n << self.shift <= self.fc.capacity());
        let (scale, shift) = (1usize << BITS, self.shift);
        self.lut.clear();
        self.lut.resize(n * scale, S::default());
        self.fc.clear();
        self.fc.resize(n << shift, 0);
        for t in 0..n {
            let f = freqs(t);
            assert!(f.len() <= S::MAX);
            let l = &mut self.lut[t * scale..];
            let mut acc = 0u32;
            for (s, &fs) in f.iter().enumerate() {
                self.fc[(t << shift) + s] = fs | acc << 16;
                l[acc as usize..(acc + fs) as usize].fill(S::new(s));
                acc += fs;
            }
        }
        self.n = n;
    }

    /// Bytes of the tables' two blocks, of `n` tables of `alphabet` symbols at most.
    pub fn bytes(n: usize, alphabet: usize) -> [u64; 2] {
        let shift = S::STRIDE_LOG.unwrap_or_else(|| alphabet.max(1).next_power_of_two().trailing_zeros());
        [(n << BITS) as u64 * size_of::<S>() as u64, 4 * (n << shift) as u64]
    }

    /// The number of tables.
    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Index of table `t` in `fc`.
    #[inline(always)]
    fn base(&self, t: usize) -> usize {
        t << S::STRIDE_LOG.unwrap_or(self.shift)
    }
}

/// A symbol's encoding parameters, packed: the reciprocal of its frequency (after
/// ryg_rans, division by a multiplication), the bias, the frequency and the shift.
#[inline(always)]
fn enc_sym<const BITS: u32>(start: u32, freq: u32) -> u64 {
    let (rcp, shift, bias) = if freq < 2 {
        (!0u32, 0u32, start + (1 << BITS) - 1)
    } else {
        let mut shift = 0;
        while freq > 1 << shift {
            shift += 1;
        }
        ((1u64 << (shift + 31)).div_ceil(freq as u64) as u32, shift - 1, start)
    };
    rcp as u64 | (bias as u64) << 32 | (freq as u64) << 45 | (shift as u64) << 58
}

/// Makes room in front of `out[pos..]` (written from the end) for `left` more symbols:
/// about twice what there is, at most a word per symbol, and the final states.
#[cold]
#[inline(never)]
fn grow_front(out: &mut Vec<u8>, pos: &mut usize, left: usize) {
    let used = out.len() - *pos;
    let room = (2 * out.len()).min(2 * left + 64).max(64);
    let mut v = vec![0u8; room + used];
    v[room..].copy_from_slice(&out[*pos..]);
    (*out, *pos) = (v, room);
}

/// Encodes one symbol into state `x`, writing a renormalisation word below `pos` in `out`
/// (branch-free: the word is stored either way).
#[inline(always)]
fn put<const BITS: u32>(x: &mut u32, e: u64, out: &mut [u8], pos: &mut usize) {
    let freq = ((e >> 45) & 0x1fff) as u32;
    let bias = ((e >> 32) & 0x1fff) as u32;
    let shift = (e >> 58) as u32;
    let rcp = e as u32;
    // States stay below 2^31; one 16-bit renormalisation step is always enough.
    let renorm = *x >= freq << (31 - BITS);
    out[*pos - 2..*pos].copy_from_slice(&(*x as u16).to_le_bytes());
    *pos -= 2 * renorm as usize;
    let y = if renorm { *x >> 16 } else { *x };
    let q = ((y as u64 * rcp as u64) >> 32) as u32 >> shift;
    *x = y.wrapping_add(bias).wrapping_add(q.wrapping_mul((1 << BITS) - freq));
}

/// A symbol to encode: (table index, symbol), in as few bytes as the coder's tables allow.
pub trait Entry: Copy {
    fn get(self) -> (usize, usize);
}

impl Entry for (u16, u16) {
    #[inline(always)]
    fn get(self) -> (usize, usize) {
        (self.0 as usize, self.1 as usize)
    }
}

impl Entry for (u8, u8) {
    #[inline(always)]
    fn get(self) -> (usize, usize) {
        (self.0 as usize, self.1 as usize)
    }
}

/// Encodes `syms` (table index, symbol), in order, with interleaved states; returns the
/// byte stream the decoder reads forward. `freqs` are the tables' frequencies.
pub fn encode<const BITS: u32>(syms: &[impl Entry], freqs: &[Vec<u32>]) -> Vec<u8> {
    const { check_bits(BITS) };
    let shift = stride_log(freqs.iter().map(|f| &f[..]));
    let mut enc = vec![0u64; freqs.len() << shift];
    for (t, f) in freqs.iter().enumerate() {
        let mut acc = 0;
        for (s, &fs) in f.iter().enumerate() {
            if fs > 0 {
                enc[(t << shift) + s] = enc_sym::<BITS>(acc, fs);
            }
            acc += fs;
        }
    }
    // Written backwards from the end, into room for about 4 bits per symbol to start with
    // (grown as needed: at most one word per symbol), the final states, and the slack of
    // the branch-free store.
    let mut out = vec![0u8; syms.len() / 2 + 64];
    let mut pos = out.len();
    let mut x = [RANS_L; 4];
    let e = |(t, s): (usize, usize)| enc[(t << shift) + s];
    let mut i = syms.len();
    while !i.is_multiple_of(4) {
        i -= 1;
        put::<BITS>(&mut x[i & 3], e(syms[i].get()), &mut out, &mut pos);
    }
    let [mut x0, mut x1, mut x2, mut x3] = x;
    while i > 0 {
        // Four words and the slack.
        if pos < 32 {
            grow_front(&mut out, &mut pos, i);
        }
        i -= 4;
        put::<BITS>(&mut x3, e(syms[i + 3].get()), &mut out, &mut pos);
        put::<BITS>(&mut x2, e(syms[i + 2].get()), &mut out, &mut pos);
        put::<BITS>(&mut x1, e(syms[i + 1].get()), &mut out, &mut pos);
        put::<BITS>(&mut x0, e(syms[i].get()), &mut out, &mut pos);
    }
    // The decoder reads the states first, high half first.
    for x in [x3, x2, x1, x0] {
        pos -= 4;
        out[pos..pos + 2].copy_from_slice(&((x >> 16) as u16).to_le_bytes());
        out[pos + 2..pos + 4].copy_from_slice(&(x as u16).to_le_bytes());
    }
    out.drain(..pos);
    out
}

/// The decoder: reads the stream forward. Reading past the end yields zeros (the caller
/// checks consistency at the end with [`Decoder::finished`]).
#[derive(Clone, Copy)]
pub struct Decoder<'a> {
    /// The state of the next symbol first.
    st: [u32; 4],
    data: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(data: &'a [u8]) -> Decoder<'a> {
        let mut d = Decoder { st: [0; 4], data, pos: 0 };
        for k in 0..4 {
            let hi = d.word();
            let lo = d.word();
            d.st[k] = hi << 16 | lo;
        }
        d
    }

    #[inline(always)]
    fn word(&mut self) -> u32 {
        let w = match self.data.get(self.pos..self.pos + 2) {
            Some(b) => u16::from_le_bytes([b[0], b[1]]),
            None => 0,
        };
        self.pos += 2;
        w as u32
    }

    /// Renormalises `x` (branch-free: the next word is read either way) and makes it the
    /// last state.
    #[inline(always)]
    fn advance(&mut self, x: u32) {
        let w = match self.data.get(self.pos..self.pos + 2) {
            Some(b) => u16::from_le_bytes([b[0], b[1]]) as u32,
            None => 0,
        };
        let need = x < RANS_L;
        let x = if need { x << 16 | w } else { x };
        self.pos += 2 * need as usize;
        self.st = [self.st[1], self.st[2], self.st[3], x];
    }

    /// Decodes a symbol of table `t` (below `tb.len()`; a table index of the model, never
    /// read from the input).
    #[inline(always)]
    pub fn get<S: Symbol, const BITS: u32>(&mut self, tb: &Tables<S, BITS>, t: usize) -> u32 {
        let (s, x) = step_get(self.st[0], tb, t);
        self.advance(x);
        s
    }

    /// Decodes a symbol of a binary table `t`.
    #[inline(always)]
    pub fn bit<S: Symbol, const BITS: u32>(&mut self, tb: &Tables<S, BITS>, t: usize) -> u32 {
        let (b, x) = step_bit(self.st[0], tb, t);
        self.advance(x);
        b
    }

    /// Whether the whole stream was consumed exactly.
    pub fn finished(&self) -> bool {
        self.pos == self.data.len() && self.st.iter().all(|&x| x == RANS_L)
    }
}

/// A symbol of table `t` for the state `x`: the symbol, and the state it leads to, before
/// renormalisation. `t` must be below the number of tables: the tables are read unchecked
/// (checked in debug builds).
#[inline(always)]
fn step_get<S: Symbol, const BITS: u32>(x: u32, tb: &Tables<S, BITS>, t: usize) -> (u32, u32) {
    let slot = x & ((1 << BITS) - 1);
    debug_assert!(t < tb.n);
    // SAFETY: `t` is below the number of tables, `slot` below `1 << BITS`, and every symbol in
    // the LUT below the stride.
    let (s, e) = unsafe {
        let s = tb.lut.get_unchecked((t << BITS) + slot as usize).get();
        (s, *tb.fc.get_unchecked(tb.base(t) + s))
    };
    (s as u32, (e & 0xffff) * (x >> BITS) + slot - (e >> 16))
}

/// As [`step_get`], for a binary table.
#[inline(always)]
fn step_bit<S: Symbol, const BITS: u32>(x: u32, tb: &Tables<S, BITS>, t: usize) -> (u32, u32) {
    let slot = x & ((1 << BITS) - 1);
    debug_assert!(t < tb.n);
    // SAFETY: as in `step_get`.
    let f0 = unsafe { *tb.fc.get_unchecked(tb.base(t)) } & 0xffff;
    let b = (slot >= f0) as u32;
    let (lo, f) = if b == 1 { (f0, (1 << BITS) - f0) } else { (0, f0) };
    (b, f * (x >> BITS) + slot - lo)
}

/// Bytes taken in pieces from a function that fills what it is given (the number of bytes put,
/// 0 where there are no more), for the decoders that read a stream as it comes.
pub struct Feed<F: FnMut(&mut [u8]) -> usize> {
    more: F,
    buf: Vec<u8>,
    at: usize,
    end: usize,
    done: bool,
}

impl<F: FnMut(&mut [u8]) -> usize> Feed<F> {
    /// A feed holding `piece` bytes (8 at least) at most.
    pub fn new(more: F, piece: usize) -> Self {
        Feed { more, buf: vec![0; piece.max(8)], at: 0, end: 0, done: false }
    }

    /// Makes `need` bytes (at most the piece) held from the position on, if the stream has them.
    #[cold]
    fn fill(&mut self, need: usize) -> bool {
        if self.at > 0 {
            self.buf.copy_within(self.at..self.end, 0);
            self.end -= self.at;
            self.at = 0;
        }
        while self.end < need && !self.done {
            match (self.more)(&mut self.buf[self.end..]) {
                0 => self.done = true,
                k => self.end += k,
            }
        }
        self.end >= need
    }

    #[inline(always)]
    fn have(&self) -> usize {
        self.end - self.at
    }
}

/// A [`Decoder`] of a stream of `len` bytes taken as it is decoded, with the same symbols and
/// the same [`StreamDecoder::finished`].
pub struct StreamDecoder<F: FnMut(&mut [u8]) -> usize> {
    st: [u32; 4],
    feed: Feed<F>,
    /// Bytes taken, those past the stream's end too (as a [`Decoder`]'s position), and the length.
    pos: u64,
    len: u64,
}

impl<F: FnMut(&mut [u8]) -> usize> StreamDecoder<F> {
    pub fn new(mut feed: Feed<F>, len: u64) -> Self {
        feed.fill(16);
        let mut d = StreamDecoder { st: [0; 4], feed, pos: 0, len };
        for k in 0..4 {
            let hi = d.word();
            let lo = d.word();
            d.st[k] = hi << 16 | lo;
        }
        d
    }

    #[inline(always)]
    fn word(&mut self) -> u32 {
        let f = &mut self.feed;
        self.pos += 2;
        if f.have() >= 2 || f.fill(2) {
            let w = u16::from_le_bytes([f.buf[f.at], f.buf[f.at + 1]]);
            f.at += 2;
            w as u32
        } else {
            0
        }
    }

    #[inline(always)]
    fn advance(&mut self, x: u32) {
        let x = if x < RANS_L { x << 16 | self.word() } else { x };
        self.st = [self.st[1], self.st[2], self.st[3], x];
    }

    /// As [`Decoder::get`].
    #[inline(always)]
    pub fn get<S: Symbol, const BITS: u32>(&mut self, tb: &Tables<S, BITS>, t: usize) -> u32 {
        let (s, x) = step_get(self.st[0], tb, t);
        self.advance(x);
        s
    }

    /// As [`Decoder::bit`].
    #[inline(always)]
    pub fn bit<S: Symbol, const BITS: u32>(&mut self, tb: &Tables<S, BITS>, t: usize) -> u32 {
        let (b, x) = step_bit(self.st[0], tb, t);
        self.advance(x);
        b
    }

    /// As [`Decoder::finished`].
    pub fn finished(&self) -> bool {
        self.pos == self.len && self.st.iter().all(|&x| x == RANS_L)
    }
}

/// A [`BitR`] (LSB first) of a stream taken as it is read.
pub struct StreamBits<F: FnMut(&mut [u8]) -> usize> {
    feed: Feed<F>,
    acc: u64,
    n: u32,
    over: usize,
}

impl<F: FnMut(&mut [u8]) -> usize> StreamBits<F> {
    pub fn new(feed: Feed<F>) -> Self {
        StreamBits { feed, acc: 0, n: 0, over: 0 }
    }

    #[inline(always)]
    fn refill(&mut self) {
        let f = &mut self.feed;
        if f.have() >= 8 || (f.fill(8) && f.have() >= 8) {
            self.acc |= u64::from_le_bytes(f.buf[f.at..f.at + 8].try_into().unwrap()) << self.n;
            let k = (63 - self.n) / 8;
            f.at += k as usize;
            self.n += k * 8;
        } else {
            while self.n <= 56 {
                if f.have() > 0 || f.fill(1) {
                    self.acc |= (f.buf[f.at] as u64) << self.n;
                    f.at += 1;
                } else {
                    self.over += 1;
                }
                self.n += 8;
            }
        }
    }

    /// As [`BitR::bits`].
    #[inline(always)]
    pub fn bits(&mut self, k: u32) -> u32 {
        debug_assert!(k <= 32);
        if self.n < k {
            self.refill();
        }
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.acc >>= k;
        self.n -= k;
        v
    }

    /// As [`BitR::overrun`].
    pub fn overrun(&self) -> bool {
        self.over * 8 > self.n as usize
    }
}

/// Reverses the low `k` bits of `v` (`k` <= 32).
#[inline(always)]
fn rev(v: u64, k: u32) -> u32 {
    if k == 0 { 0 } else { (v.reverse_bits() >> (64 - k)) as u32 }
}

/// LSB-first bit writer.
#[derive(Default)]
pub struct BitW<const MSB: bool = false> {
    pub out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl<const MSB: bool> BitW<MSB> {
    /// Writes the low `k` bits of `v` (`k` <= 32).
    #[inline(always)]
    pub fn bits(&mut self, k: u32, v: u32) {
        debug_assert!(k <= 32);
        self.acc |= (v as u64 & ((1u64 << k) - 1)) << self.n;
        self.n += k;
        if self.n >= 32 {
            self.out.extend_from_slice(&(self.acc as u32).to_le_bytes());
            self.acc >>= 32;
            self.n -= 32;
        }
    }

    /// Elias gamma code of `v + 1`: the bit length less one as zeros, a one, then the bits
    /// below the leading one (a little-endian field, or most significant first with `MSB`).
    pub fn gamma(&mut self, v: u32) {
        let v = v as u64 + 1;
        let k = 63 - v.leading_zeros();
        self.bits(k, 0);
        self.bits(1, 1);
        self.bits(k, if MSB { rev(v, k) } else { v as u32 });
    }

    /// Appends the bits `w` wrote.
    pub fn append(&mut self, w: &BitW<MSB>) {
        for &c in w.out.as_chunks::<4>().0 {
            self.bits(32, u32::from_le_bytes(c));
        }
        self.bits(w.n, w.acc as u32);
    }

    /// Number of bits written so far.
    pub fn bit_len(&self) -> usize {
        self.out.len() * 8 + self.n as usize
    }

    /// Pads with zero bits to a byte boundary and returns the bytes.
    pub fn finish(mut self) -> Vec<u8> {
        while self.n > 0 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n = self.n.saturating_sub(8);
        }
        self.out
    }
}

/// LSB-first bit reader; past the end it reads zeros and records the overrun.
#[derive(Clone, Copy)]
pub struct BitR<'a, const MSB: bool = false> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    /// Bytes fetched beyond the data.
    over: usize,
}

impl<'a, const MSB: bool> BitR<'a, MSB> {
    pub fn new(data: &'a [u8]) -> Self {
        BitR { data, pos: 0, acc: 0, n: 0, over: 0 }
    }

    #[inline(always)]
    fn refill(&mut self) {
        if let Some(b) = self.data.get(self.pos..self.pos + 8) {
            self.acc |= u64::from_le_bytes(b.try_into().unwrap()) << self.n;
            let k = (63 - self.n) / 8;
            self.pos += k as usize;
            self.n += k * 8;
        } else {
            while self.n <= 56 {
                match self.data.get(self.pos) {
                    Some(&b) => self.acc |= (b as u64) << self.n,
                    None => self.over += 1,
                }
                self.pos += 1;
                self.n += 8;
            }
        }
    }

    /// Reads `k` bits (`k` <= 32).
    #[inline(always)]
    pub fn bits(&mut self, k: u32) -> u32 {
        debug_assert!(k <= 32);
        if self.n < k {
            self.refill();
        }
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.acc >>= k;
        self.n -= k;
        v
    }

    /// Reads a [`BitW::gamma`] code.
    pub fn gamma(&mut self) -> Result<u32, Corrupt> {
        let mut k = 0;
        while self.bits(1) == 0 {
            k += 1;
            if k > 32 || self.overrun() {
                return Err(Corrupt("bad gamma code"));
            }
        }
        let f = self.bits(k);
        let v = (1u64 << k) | if MSB { rev(f as u64, k) } else { f } as u64;
        u32::try_from(v - 1).map_err(|_| Corrupt("bad gamma code"))
    }

    /// Whether more bits were read than there are (past the final byte's padding).
    pub fn overrun(&self) -> bool {
        // Bytes fetched beyond the data that were also consumed.
        self.over * 8 > self.n as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip<S: Symbol, const BITS: u32, const MSB: bool>(sizes: &[usize]) {
        let mut seed = 1u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        let mut counts: Vec<Vec<u32>> = sizes.iter().map(|&n| vec![0; n]).collect();
        let mut syms = vec![];
        for _ in 0..100000 {
            let t = rnd() as usize % sizes.len();
            let n = sizes[t] as u32;
            // Table 3 has a single symbol (frequency 1 << BITS).
            let s = if t == 3 { 2 } else { (rnd() % n).min(rnd() % n).min(rnd() % n) };
            counts[t][s as usize] += 1;
            syms.push((t as u16, s as u16));
        }
        let mut w = BitW::<MSB>::default();
        let freqs: Vec<Vec<u32>> = counts.iter().map(|c| write_table::<BITS, MSB>(&mut w, c)).collect();
        let tb = w.finish();
        let mut r = BitR::<MSB>::new(&tb);
        let rf: Vec<Vec<u32>> = sizes.iter().map(|&n| read_table::<BITS, MSB>(&mut r, n).unwrap()).collect();
        assert!(!r.overrun());
        assert_eq!(freqs, rf);
        let tables = Tables::<S, BITS>::new(&rf);
        let bytes = encode::<BITS>(&syms, &freqs);
        let mut d = Decoder::new(&bytes);
        for &(t, s) in &syms {
            let v = if t == 1 { d.bit(&tables, 1) } else { d.get(&tables, t as usize) };
            assert_eq!(v, s as u32);
        }
        assert!(d.finished());
    }

    #[test]
    fn roundtrip_u8_12() {
        roundtrip::<u8, 12, false>(&[256, 2, 30, 5]);
    }

    #[test]
    fn roundtrip_u8_11() {
        roundtrip::<u8, 11, false>(&[256, 2, 30, 5, 256]);
    }

    #[test]
    fn roundtrip_u16_12() {
        roundtrip::<u16, 12, true>(&[300, 2, 288, 5, 30]);
    }

    fn bits<const MSB: bool>() {
        let mut w = BitW::<MSB>::default();
        for i in 0..1000u32 {
            w.bits(i % 17, i.wrapping_mul(2654435761));
            w.gamma(i.wrapping_mul(i).wrapping_mul(977));
        }
        w.gamma(u32::MAX);
        let len = w.bit_len();
        let b = w.finish();
        assert_eq!(b.len(), len.div_ceil(8));
        let mut r = BitR::<MSB>::new(&b);
        for i in 0..1000u32 {
            let k = i % 17;
            assert_eq!(r.bits(k), i.wrapping_mul(2654435761) & ((1u64 << k) - 1) as u32);
            assert_eq!(r.gamma(), Ok(i.wrapping_mul(i).wrapping_mul(977)));
        }
        assert_eq!(r.gamma(), Ok(u32::MAX));
        assert!(!r.overrun());
        r.bits(8);
        assert!(r.overrun());
    }

    #[test]
    fn bits_lsb() {
        bits::<false>();
    }

    #[test]
    fn bits_msb() {
        bits::<true>();
    }

    /// A table of no symbols is empty, not a panic, on both sides.
    #[test]
    fn empty_table() {
        let mut w = BitW::<false>::default();
        assert!(write_table::<12, false>(&mut w, &[]).is_empty());
        let bytes = w.finish();
        let mut r = BitR::<false>::new(&bytes);
        assert_eq!(read_table::<12, false>(&mut r, 0), Ok(Vec::new()));
    }

    /// A level step too large for 32-bit arithmetic is a bad table, not a wrapped step.
    #[test]
    fn huge_level_step_refused() {
        let mut w = BitW::<false>::default();
        // (the step's code, one more than its zigzag, is `u32::MAX`: 2^32 - 2 less one)
        w.gamma(u32::MAX);
        w.gamma(1);
        let bytes = w.finish();
        let mut r = BitR::<false>::new(&bytes);
        assert_eq!(read_table::<12, false>(&mut r, 2), Err(Corrupt("bad table")));
    }

    /// The fields of the gamma codes: 5 + 1 = 0b110, two zeros, the leading one, then 0b10.
    #[test]
    fn gamma_layout() {
        let mut w = BitW::<false>::default();
        w.gamma(5);
        assert_eq!(w.finish(), [0b10100]);
        let mut w = BitW::<true>::default();
        w.gamma(5);
        assert_eq!(w.finish(), [0b01100]);
    }
}
