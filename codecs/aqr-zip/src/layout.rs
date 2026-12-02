//! The layout: the records of an archive in order, with every fixed field stored as its XOR
//! with a prediction from the records before it and from the entry's contents (`FORMAT.md` §3).
//! [`State`] makes the predictions, for [`Writer`] (encoding) and [`build`] (decoding) alike.

use std::ops::Range;

use aqr_common::out::Out;
use aqr_common::varint;

use crate::zip::{
    self, CENTRAL_FIXED, DESCRIPTOR, Desc, END_FIXED, END64_FIXED, LOCAL_FIXED, LOCATOR_FIXED, u16_at, u32_at,
};
use crate::{Error, Result, corrupt};

/// Record tags.
pub const GAP: u8 = 0;
pub const LOCAL: u8 = 1;
pub const CENTRAL: u8 = 2;
pub const END64: u8 = 3;
pub const LOCATOR: u8 = 4;
pub const END: u8 = 5;

/// How a local entry's body is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// The data as it is (stored).
    Stored = 0,
    /// The DEFLATE stream that aqr-flate rebuilds from the data and a record.
    Deflated = 1,
    /// Bytes of `kept`, with the CRC-32 and size of their data as the layout gives them.
    Kept = 2,
    /// The body of an earlier entry again.
    Same = 3,
}

/// What an entry's fields are predicted from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Entry {
    pub crc: u32,
    pub csize: u64,
    pub usize: u64,
}

/// A local entry seen, by where its parts are in the archive.
#[derive(Debug, Clone)]
#[repr(C)]
struct Seen {
    pos: u64,
    fixed: [u8; LOCAL_FIXED],
    name: Range<usize>,
    extra: Range<usize>,
    body: Range<usize>,
    entry: Entry,
    /// Whether its body is a deflated one (or that of an earlier entry whose body is).
    deflated: bool,
}

/// Bytes of a [`Seen`] on WebAssembly (32-bit `usize`), for the module's plan.
pub(crate) const SEEN_BYTES: u64 = 96;
#[cfg(target_family = "wasm")]
const _: () = assert!(size_of::<Seen>() as u64 == SEEN_BYTES);

/// A few values (at most `N`), as a slice: of fields made without a vector.
pub(crate) struct Few<T, const N: usize> {
    v: [T; N],
    n: usize,
}

impl<T: Copy + Default, const N: usize> Few<T, N> {
    fn new() -> Few<T, N> {
        Few { v: [T::default(); N], n: 0 }
    }

    fn push(&mut self, x: T) {
        self.v[self.n] = x;
        self.n += 1;
    }

    fn extend(&mut self, xs: &[T]) {
        xs.iter().for_each(|&x| self.push(x));
    }
}

impl<T, const N: usize> std::ops::Deref for Few<T, N> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.v[..self.n]
    }
}

impl<T, const N: usize> std::ops::DerefMut for Few<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.v[..self.n]
    }
}

/// The records so far, as far as predictions go.
#[derive(Debug, Clone)]
pub struct State {
    base: i64,
    local: [u8; LOCAL_FIXED],
    central: [u8; CENTRAL_FIXED],
    seen: Vec<Seen>,
    /// The local entry the next central header is expected to refer to.
    next: usize,
    /// The central headers since the last end record: how many, their bytes, the first one's
    /// position; and the last zip64 end record.
    count: u64,
    bytes: u64,
    first: Option<u64>,
    end64: Option<u64>,
}

fn put16(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
}

fn put32(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 4].copy_from_slice(&(v as u32).to_le_bytes());
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// `v` in a 32-bit field: all ones from there on.
fn clip32(v: u64) -> u64 {
    v.min(u32::MAX as u64)
}

fn xor_into(out: &mut [u8], a: &[u8], b: &[u8]) {
    for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
        *o = a ^ b;
    }
}

/// XORs the zip64 data of `extra` with `vals` (value, bytes), in order, as far as it holds them.
fn xor_zip64(extra: &mut [u8], vals: &[(u64, usize)]) {
    let Some(r) = zip::zip64(extra) else { return };
    let mut at = r.start;
    for &(v, w) in vals {
        if at + w > r.end {
            break;
        }
        for (b, x) in extra[at..at + w].iter_mut().zip(v.to_le_bytes()) {
            *b ^= x;
        }
        at += w;
    }
}

impl State {
    pub fn new(base: i64) -> State {
        State {
            base,
            local: [0; LOCAL_FIXED],
            central: [0; CENTRAL_FIXED],
            seen: Vec::new(),
            next: 0,
            count: 0,
            bytes: 0,
            first: None,
            end64: None,
        }
    }

    /// An archive position as an offset from the base.
    fn rel(&self, pos: u64) -> u64 {
        (pos as i64).wrapping_sub(self.base) as u64
    }

    /// The local header predicted for an entry made by `body` with `flags` (the actual ones).
    fn local(&self, body: Body, e: &Entry, flags: u16, zip64: bool, name: usize, extra: usize) -> [u8; LOCAL_FIXED] {
        let mut p = self.local;
        match body {
            Body::Stored => put16(&mut p, 4, zip::STORED as u64),
            Body::Deflated => put16(&mut p, 4, zip::DEFLATED as u64),
            Body::Kept | Body::Same => {}
        }
        let sizes = |v: u64| {
            if flags & DESCRIPTOR != 0 {
                0
            } else if zip64 {
                u32::MAX as u64
            } else {
                v
            }
        };
        put32(&mut p, 10, if flags & DESCRIPTOR != 0 { 0 } else { e.crc as u64 });
        put32(&mut p, 14, sizes(e.csize));
        put32(&mut p, 18, sizes(e.usize));
        put16(&mut p, 22, name as u64);
        put16(&mut p, 24, extra as u64);
        p
    }

    fn local_zip64(e: &Entry, flags: u16) -> [(u64, usize); 2] {
        if flags & DESCRIPTOR != 0 { [(0, 8); 2] } else { [(e.usize, 8), (e.csize, 8)] }
    }

    fn desc(e: &Entry, desc: Desc) -> Few<u8, 20> {
        let mut p = Few::new();
        if desc == Desc::None {
            return p;
        }
        p.extend(&e.crc.to_le_bytes());
        for v in [e.csize, e.usize] {
            p.extend(&v.to_le_bytes()[..if desc.long() { 8 } else { 4 }]);
        }
        p
    }

    fn central(&self, local: Option<usize>, name: usize, extra: usize, comment: usize) -> [u8; CENTRAL_FIXED] {
        let mut p = self.central;
        let (e, off) = match local.map(|i| &self.seen[i]) {
            Some(s) => {
                p[2..12].copy_from_slice(&s.fixed[..10]);
                (s.entry, clip32(self.rel(s.pos)))
            }
            None => (Entry::default(), 0),
        };
        put32(&mut p, 12, e.crc as u64);
        put32(&mut p, 16, clip32(e.csize));
        put32(&mut p, 20, clip32(e.usize));
        put16(&mut p, 24, name as u64);
        put16(&mut p, 26, extra as u64);
        put16(&mut p, 28, comment as u64);
        put32(&mut p, 38, off);
        p
    }

    /// The zip64 values of a central header with `fixed`, in the order they come.
    fn central_zip64(&self, local: Option<usize>, fixed: &[u8]) -> Few<(u64, usize), 4> {
        let (e, off) = local.map_or((Entry::default(), 0), |i| (self.seen[i].entry, self.rel(self.seen[i].pos)));
        let mut vals = Few::new();
        for (at, v) in [(20, e.usize), (16, e.csize), (38, off)] {
            if u32_at(fixed, at) == u32::MAX {
                vals.push((v, 8));
            }
        }
        if u16_at(fixed, 30) == u16::MAX {
            vals.push((0, 4));
        }
        vals
    }

    /// Where the central directory before an end record at `pos` starts.
    fn cd_start(&self, pos: u64) -> u64 {
        self.rel(self.first.or(self.end64).unwrap_or(pos))
    }

    fn end64(&self, pos: u64, ext: usize) -> [u8; END64_FIXED] {
        let mut p = [0; END64_FIXED];
        put64(&mut p, 0, (END64_FIXED - 8 + ext) as u64);
        put16(&mut p, 8, 45);
        put16(&mut p, 10, 45);
        put64(&mut p, 20, self.count);
        put64(&mut p, 28, self.count);
        put64(&mut p, 36, self.bytes);
        put64(&mut p, 44, self.cd_start(pos));
        p
    }

    fn locator(&self) -> [u8; LOCATOR_FIXED] {
        let mut p = [0; LOCATOR_FIXED];
        put64(&mut p, 4, self.end64.map_or(0, |e| self.rel(e)));
        put32(&mut p, 12, 1);
        p
    }

    fn end(&self, pos: u64, comment: usize) -> [u8; END_FIXED] {
        let mut p = [0; END_FIXED];
        let n = self.count.min(u16::MAX as u64);
        put16(&mut p, 4, n);
        put16(&mut p, 6, n);
        put32(&mut p, 8, clip32(self.bytes));
        put32(&mut p, 12, clip32(self.cd_start(pos)));
        put16(&mut p, 16, comment as u64);
        p
    }

    /// The local entry a central header refers to, by the code of its reference.
    fn referred(&self, code: u64) -> Result<Option<usize>> {
        if code == 0 {
            return Ok(None);
        }
        let i = (self.next as i64)
            .checked_add(varint::unzz(code - 1))
            .filter(|&i| i >= 0 && (i as usize) < self.seen.len());
        i.map(|i| Some(i as usize)).ok_or_else(corrupt)
    }

    fn after_central(&mut self, local: Option<usize>, pos: u64, fixed: &[u8], len: usize) {
        self.central.copy_from_slice(fixed);
        if let Some(i) = local {
            self.next = i + 1;
        }
        self.count += 1;
        self.bytes += len as u64;
        self.first.get_or_insert(pos);
    }

    fn after_end(&mut self) {
        (self.count, self.bytes, self.first, self.end64) = (0, 0, None, None);
    }
}

/// Writes the layout of an archive, record by record, keeping the [`State`] the decoder will
/// have.
pub struct Writer<'a> {
    d: &'a [u8],
    st: State,
    pub layout: Vec<u8>,
    pub kept: Vec<u8>,
    /// Where each piece of `kept` (a gap, a body) ends in it.
    pub kept_ends: Vec<usize>,
    /// Local entries by position, for central headers to refer to.
    locals: std::collections::HashMap<u64, usize>,
}

/// How the encoder has a local entry's body made.
#[derive(Debug, Clone)]
pub enum Made {
    /// Stored: the body is the data.
    Stored,
    /// Deflated, of so many bytes of data.
    Deflated { usize: u64 },
    /// Kept, with the CRC-32 and size of the data given.
    Kept { crc: u32, usize: u64 },
    /// The body of local entry `i` (in order) again.
    Same(usize),
}

impl<'a> Writer<'a> {
    /// A writer of the layout of archive `d` from `base`, of `again` bytes of deflated bodies
    /// that later entries take again and deflated bodies of `body` bytes at most (§3.1 of
    /// FORMAT.md).
    pub fn new(d: &'a [u8], base: i64, again: u64, body: u64) -> Writer<'a> {
        let mut layout = Vec::new();
        varint::put_signed(&mut layout, base);
        varint::put(&mut layout, again);
        varint::put(&mut layout, body);
        Writer { d, st: State::new(base), layout, kept: Vec::new(), kept_ends: Vec::new(), locals: Default::default() }
    }

    fn bytes(&mut self, r: Range<usize>) {
        varint::put(&mut self.layout, r.len() as u64);
        self.layout.extend_from_slice(&self.d[r]);
    }

    pub fn gap(&mut self, r: Range<usize>) {
        self.layout.push(GAP);
        varint::put(&mut self.layout, r.len() as u64);
        self.kept.extend_from_slice(&self.d[r]);
        self.kept_ends.push(self.kept.len());
    }

    pub fn local(&mut self, l: &zip::Local, made: &Made, crc: u32) {
        let d = self.d;
        let n = l.body.len() as u64;
        let (body, entry) = match made {
            Made::Stored => (Body::Stored, Entry { crc, csize: n, usize: n }),
            Made::Deflated { usize } => (Body::Deflated, Entry { crc, csize: n, usize: *usize }),
            Made::Kept { crc, usize } => (Body::Kept, Entry { crc: *crc, csize: n, usize: *usize }),
            Made::Same(i) => (Body::Same, self.st.seen[*i].entry),
        };
        self.layout.extend_from_slice(&[LOCAL, body as u8]);
        match made {
            Made::Stored => varint::put(&mut self.layout, n),
            Made::Deflated { .. } => {}
            Made::Kept { crc, usize } => {
                varint::put(&mut self.layout, n);
                self.layout.extend_from_slice(&crc.to_le_bytes());
                varint::put(&mut self.layout, *usize);
                self.kept.extend_from_slice(&d[l.body.clone()]);
                self.kept_ends.push(self.kept.len());
            }
            Made::Same(i) => varint::put(&mut self.layout, (self.st.seen.len() - i) as u64),
        }
        self.layout.push(l.desc as u8);
        self.bytes(l.name.clone());
        let flags = l.flags(d);
        let mut extra = d[l.extra.clone()].to_vec();
        let zip64 = zip::zip64(&extra).is_some();
        xor_zip64(&mut extra, &State::local_zip64(&entry, flags));
        varint::put(&mut self.layout, extra.len() as u64);
        self.layout.extend_from_slice(&extra);
        let fixed: [u8; LOCAL_FIXED] = l.fixed(d).try_into().unwrap();
        let p = self.st.local(body, &entry, flags, zip64, l.name.len(), l.extra.len());
        let at = self.layout.len();
        self.layout.resize(at + LOCAL_FIXED, 0);
        xor_into(&mut self.layout[at..], &fixed, &p);
        let at = self.layout.len();
        self.layout.resize(at + l.desc.fields(), 0);
        xor_into(&mut self.layout[at..], l.desc_fields(d), &State::desc(&entry, l.desc));
        self.locals.entry(l.pos as u64).or_insert(self.st.seen.len());
        self.st.local = fixed;
        self.st.seen.push(Seen {
            pos: l.pos as u64,
            fixed,
            name: l.name.clone(),
            extra: l.extra.clone(),
            body: l.body.clone(),
            entry,
            deflated: match made {
                Made::Deflated { .. } => true,
                Made::Same(i) => self.st.seen[*i].deflated,
                _ => false,
            },
        });
    }

    pub fn central(&mut self, c: &zip::Central) {
        let d = self.d;
        let (off, _) = c.info(d);
        let local = self.locals.get(&((off as i64).wrapping_add(self.st.base) as u64)).copied();
        self.layout.push(CENTRAL);
        let code = local.map_or(0, |i| varint::zz(i as i64 - self.st.next as i64) + 1);
        varint::put(&mut self.layout, code);
        let s = local.map(|i| &self.st.seen[i]);
        let same_name = s.is_some_and(|s| d[s.name.clone()] == d[c.name.clone()]);
        let same_extra = s.is_some_and(|s| d[s.extra.clone()] == d[c.extra.clone()]);
        self.layout.push(same_name as u8 | (same_extra as u8) << 1);
        if !same_name {
            self.bytes(c.name.clone());
        }
        let fixed = c.fixed(d);
        if !same_extra {
            let mut extra = d[c.extra.clone()].to_vec();
            xor_zip64(&mut extra, &self.st.central_zip64(local, fixed));
            varint::put(&mut self.layout, extra.len() as u64);
            self.layout.extend_from_slice(&extra);
        }
        self.bytes(c.comment.clone());
        let p = self.st.central(local, c.name.len(), c.extra.len(), c.comment.len());
        let at = self.layout.len();
        self.layout.resize(at + CENTRAL_FIXED, 0);
        xor_into(&mut self.layout[at..], fixed, &p);
        self.st.after_central(local, c.pos as u64, fixed, c.comment.end - c.pos);
    }

    pub fn end64(&mut self, pos: usize, ext: Range<usize>) {
        self.layout.push(END64);
        let p = self.st.end64(pos as u64, ext.len());
        self.bytes(ext);
        let at = self.layout.len();
        self.layout.resize(at + END64_FIXED, 0);
        xor_into(&mut self.layout[at..], &self.d[pos + 4..pos + 4 + END64_FIXED], &p);
        self.st.end64 = Some(pos as u64);
    }

    pub fn locator(&mut self, pos: usize) {
        self.layout.push(LOCATOR);
        let p = self.st.locator();
        let at = self.layout.len();
        self.layout.resize(at + LOCATOR_FIXED, 0);
        xor_into(&mut self.layout[at..], &self.d[pos + 4..pos + 4 + LOCATOR_FIXED], &p);
    }

    pub fn end(&mut self, pos: usize, comment: Range<usize>) {
        self.layout.push(END);
        let p = self.st.end(pos as u64, comment.len());
        self.bytes(comment);
        let at = self.layout.len();
        self.layout.resize(at + END_FIXED, 0);
        xor_into(&mut self.layout[at..], &self.d[pos + 4..pos + 4 + END_FIXED], &p);
        self.st.after_end();
    }
}

/// Reads the layout: varints, bytes and ranges of the other inputs, all checked.
struct Reader<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8> {
        let b = *self.d.get(self.at).ok_or_else(corrupt)?;
        self.at += 1;
        Ok(b)
    }

    fn varint(&mut self) -> Result<u64> {
        Ok(varint::get_bad(self.d, &mut self.at)?)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let r = self.d.get(self.at..self.at.checked_add(n).ok_or_else(corrupt)?).ok_or_else(corrupt)?;
        self.at += n;
        Ok(r)
    }

    /// A length-prefixed field of at most `max` bytes.
    fn bytes(&mut self, max: u64) -> Result<&'a [u8]> {
        let n = self.varint()?;
        if n > max {
            return Err(corrupt());
        }
        self.take(usize::try_from(n).map_err(|_| corrupt())?)
    }
}

/// The base of a layout, the bytes of its deflated bodies taken again and its largest deflated
/// body (its header), its records after them.
fn header(r: &mut Reader) -> Result<(i64, u64, u64)> {
    Ok((varint::unzz(r.varint()?), r.varint()?, r.varint()?))
}

/// The next `n` bytes of an input at `*p`.
fn take(d: &[u8], p: &mut usize, n: u64) -> Result<Range<usize>> {
    let end = usize::try_from(n).ok().and_then(|n| p.checked_add(n)).filter(|&e| e <= d.len()).ok_or_else(corrupt)?;
    let r = *p..end;
    *p = end;
    Ok(r)
}

/// Skips the rest of a record of `tag` after its tag and, of a local entry, its body.
fn skip(r: &mut Reader, tag: u8) -> Result<()> {
    match tag {
        GAP => {
            r.varint()?;
        }
        LOCAL => {
            let desc = Desc::from_u8(r.u8()?).ok_or_else(corrupt)?;
            r.bytes(0xffff)?;
            r.bytes(0xffff)?;
            r.take(LOCAL_FIXED + desc.fields())?;
        }
        CENTRAL => {
            r.varint()?;
            let same = r.u8()?;
            if same > 3 {
                return Err(corrupt());
            }
            if same & 1 == 0 {
                r.bytes(0xffff)?;
            }
            if same & 2 == 0 {
                r.bytes(0xffff)?;
            }
            r.bytes(0xffff)?;
            r.take(CENTRAL_FIXED)?;
        }
        END64 => {
            r.bytes(u64::MAX)?;
            r.take(END64_FIXED)?;
        }
        LOCATOR => {
            r.take(LOCATOR_FIXED)?;
        }
        END => {
            r.bytes(0xffff)?;
            r.take(END_FIXED)?;
        }
        _ => return Err(corrupt()),
    }
    Ok(())
}

/// Bytes that flate-set derives of each deflated body ([`deflated`]).
pub const DERIVED: usize = 20;

/// The deflated bodies in `flate` (what flate-set gives, each after what it derives of it, or
/// nothing where there are none), `n` of them: each body with the CRC-32 and size of its data.
pub fn deflated(flate: &[u8], n: usize) -> Result<Vec<(&[u8], Entry)>> {
    let mut out = Vec::with_capacity(n.min(flate.len() / DERIVED));
    let mut rest = flate;
    for _ in 0..n {
        let (d, body) = rest.split_first_chunk::<DERIVED>().ok_or_else(corrupt)?;
        let entry = entry_of(d)?;
        let csize = usize::try_from(entry.csize).ok().filter(|&c| c <= body.len()).ok_or_else(corrupt)?;
        out.push((&body[..csize], entry));
        rest = &body[csize..];
    }
    if !rest.is_empty() {
        return Err(corrupt());
    }
    Ok(out)
}

/// The entry of what flate-set derives of a body (`Derived::ZipBefore`): the CRC-32 (u32), the
/// size of the data (u64) and of the body (u64).
pub fn entry_of(d: &[u8; DERIVED]) -> Result<Entry> {
    let u64_at = |i: usize| u64::from_le_bytes(d[i..i + 8].try_into().unwrap());
    Ok(Entry { crc: u32_at(d, 0), csize: u64_at(12), usize: u64_at(4) })
}

/// The archive of `len` bytes that `layout` makes from `data` (the contents of the stored
/// bodies), `flate` (the deflated bodies, [`deflated`]) and `kept`.
pub fn build(layout: &[u8], data: &[u8], flate: &[u8], kept: &[u8], len: u64) -> Result<Vec<u8>> {
    let n = bodies(layout)?.iter().filter(|&&b| b == Body::Deflated).count();
    let out = assemble(layout, data, &deflated(flate, n)?, kept, len)?;
    if out.len() as u64 != len {
        return Err(Error("output of another length"));
    }
    Ok(out)
}

/// [`build`], with the deflated bodies given and an output of at most `len` bytes.
pub fn assemble(layout: &[u8], data: &[u8], bodies: &[(&[u8], Entry)], kept: &[u8], len: u64) -> Result<Vec<u8>> {
    let len = usize::try_from(len).map_err(|_| corrupt())?;
    // (the length an archive declares, reserved where the heap holds it: else an error, not an abort)
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(len.min(u32::MAX as usize)).map_err(|_| Error("an output past the memory"))?;
    assemble_into(layout, &mut Slices::new(data, bodies, kept), len, &mut out)?;
    Ok(out)
}

/// The inputs other than the layout, as [`assemble_into`] takes them, in order.
pub trait Inputs {
    /// The next `n` bytes of the contents of the stored bodies.
    fn data(&mut self, n: u64) -> Result<&[u8]>;
    /// The next `n` bytes kept, put to `out`.
    fn kept(&mut self, n: u64, out: &mut dyn Out) -> Result<()>;
    /// The entry of the next deflated body.
    fn entry(&mut self) -> Result<Entry>;
    /// The body of the entry given last, of `n` bytes, put to `out`.
    fn body(&mut self, n: u64, out: &mut dyn Out) -> Result<()>;
    /// Whether they are all taken.
    fn done(&self) -> bool;
}

/// [`Inputs`] of slices: the contents of the stored bodies, the deflated bodies, the bytes kept.
pub struct Slices<'a> {
    data: &'a [u8],
    dp: usize,
    bodies: std::slice::Iter<'a, (&'a [u8], Entry)>,
    body: &'a [u8],
    kept: &'a [u8],
    kp: usize,
}

impl<'a> Slices<'a> {
    pub fn new(data: &'a [u8], bodies: &'a [(&'a [u8], Entry)], kept: &'a [u8]) -> Slices<'a> {
        Slices { data, dp: 0, bodies: bodies.iter(), body: &[], kept, kp: 0 }
    }
}

impl Inputs for Slices<'_> {
    fn data(&mut self, n: u64) -> Result<&[u8]> {
        Ok(&self.data[take(self.data, &mut self.dp, n)?])
    }

    fn kept(&mut self, n: u64, out: &mut dyn Out) -> Result<()> {
        out.put(&self.kept[take(self.kept, &mut self.kp, n)?]);
        Ok(())
    }

    fn entry(&mut self) -> Result<Entry> {
        let &(body, entry) = self.bodies.next().ok_or_else(corrupt)?;
        self.body = body;
        Ok(entry)
    }

    fn body(&mut self, n: u64, out: &mut dyn Out) -> Result<()> {
        if n != self.body.len() as u64 {
            return Err(corrupt());
        }
        out.put(self.body);
        Ok(())
    }

    fn done(&self) -> bool {
        self.dp == self.data.len() && self.kp == self.kept.len() && self.bodies.len() == 0
    }
}

/// Where the body of a local entry comes from as it is put.
enum Source<'a> {
    Bytes(&'a [u8]),
    /// Bytes kept, of this length.
    Kept(u64),
    Deflated,
    /// The archive so far (an earlier entry's body).
    Within(Range<usize>),
}

/// [`assemble`] of `inputs` into `out` (an output of at most `len` bytes), which is told to hold
/// what it is to give back: the local headers' names and extra fields, and the bodies that a
/// later entry takes again.
pub fn assemble_into(layout: &[u8], inputs: &mut dyn Inputs, len: usize, out: &mut dyn Out) -> Result<()> {
    assemble_prepared(layout, &Prepared::new(layout)?, inputs, len, out)
}

/// What a layout tells of the buffers its assembly takes, read through once without allocating
/// ([`Counts::of`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Local entries.
    pub entries: u64,
    /// The largest stored body, and piece kept (a gap, or a body kept).
    pub stored: u64,
    pub kept: u64,
    /// The bytes of all the local headers' names and extra fields (which are held).
    pub names: u64,
    /// The longest name and extra field, of a local or a central header.
    pub name: u64,
    pub extra: u64,
    /// The largest deflated body (the layout's header tells it).
    pub body: u64,
}

impl Counts {
    pub fn of(layout: &[u8]) -> Result<Counts> {
        let mut c = Counts::default();
        let mut r = Reader { d: layout, at: 0 };
        c.body = header(&mut r)?.2;
        while r.at < layout.len() {
            match r.u8()? {
                GAP => c.kept = c.kept.max(r.varint()?),
                LOCAL => {
                    match r.u8()? {
                        0 => c.stored = c.stored.max(r.varint()?),
                        1 => {}
                        2 => {
                            c.kept = c.kept.max(r.varint()?);
                            r.take(4)?;
                            r.varint()?;
                        }
                        3 => _ = r.varint()?,
                        _ => return Err(corrupt()),
                    }
                    let desc = Desc::from_u8(r.u8()?).ok_or_else(corrupt)?;
                    let (name, extra) = (r.bytes(0xffff)?.len() as u64, r.bytes(0xffff)?.len() as u64);
                    (c.names, c.name, c.extra) = (c.names + name + extra, c.name.max(name), c.extra.max(extra));
                    r.take(LOCAL_FIXED + desc.fields())?;
                    c.entries += 1;
                }
                CENTRAL => {
                    r.varint()?;
                    let same = r.u8()?;
                    if same > 3 {
                        return Err(corrupt());
                    }
                    if same & 1 == 0 {
                        c.name = c.name.max(r.bytes(0xffff)?.len() as u64);
                    }
                    if same & 2 == 0 {
                        c.extra = c.extra.max(r.bytes(0xffff)?.len() as u64);
                    }
                    r.bytes(0xffff)?;
                    r.take(CENTRAL_FIXED)?;
                }
                tag => skip(&mut r, tag)?,
            }
        }
        Ok(c)
    }
}

/// A layout read for its assembly ([`assemble_prepared`]): its [`Counts`], of each local entry
/// whether a later one takes its body again, and the bytes of those bodies (where stored or kept
/// as the layout tells them, where deflated as its header does).
pub struct Prepared {
    pub counts: Counts,
    again: Vec<bool>,
    pub again_bytes: u64,
    /// Of them, the deflated bodies' (the layout's `again`).
    deflated: u64,
}

impl Prepared {
    /// Bytes that the assembly holds of the output at most: the local headers' names and extra
    /// fields, and the bodies taken again.
    pub fn held(&self) -> u64 {
        self.counts.names.saturating_add(self.again_bytes)
    }
}

impl Prepared {
    /// Of `layout`: its marks of bodies taken again reserved for its entries, and the lengths
    /// of their bodies above them while they are summed.
    pub fn new(layout: &[u8]) -> Result<Prepared> {
        let counts = Counts::of(layout)?;
        let n = usize::try_from(counts.entries).map_err(|_| corrupt())?;
        let mut again = Vec::with_capacity(n);
        let mut lens: Vec<Option<u64>> = Vec::with_capacity(n);
        let mut r = Reader { d: layout, at: 0 };
        let (_, deflated, _) = header(&mut r)?;
        while r.at < layout.len() {
            let tag = r.u8()?;
            if tag == LOCAL {
                let len = match r.u8()? {
                    0 => Some(r.varint()?),
                    1 => None,
                    2 => {
                        let k = r.varint()?;
                        r.take(4)?;
                        r.varint()?;
                        Some(k)
                    }
                    _ => {
                        let i = usize::try_from(r.varint()?)
                            .ok()
                            .filter(|&b| b > 0)
                            .and_then(|b| again.len().checked_sub(b))
                            .ok_or_else(corrupt)?;
                        again[i] = true;
                        lens[i]
                    }
                };
                again.push(false);
                lens.push(len);
            }
            skip(&mut r, tag)?;
        }
        let known = lens.iter().zip(&again).filter(|(_, a)| **a).map(|(l, _)| l.unwrap_or(0));
        let again_bytes = known.fold(deflated, u64::saturating_add);
        drop(lens);
        Ok(Prepared { counts, again, again_bytes, deflated })
    }
}

/// [`assemble_into`] of a layout prepared: what it holds besides `prepared` the local entries
/// seen, reserved for them all, and of each record its fields made apart, in turn (no more than
/// a name and an extra field at once, and what the inputs and `out` take).
pub fn assemble_prepared(
    layout: &[u8],
    prepared: &Prepared,
    inputs: &mut dyn Inputs,
    len: usize,
    out: &mut dyn Out,
) -> Result<()> {
    let again = &prepared.again;
    // Bytes are added only where they fit within `len`.
    let room =
        |out: &dyn Out, n: usize| if n <= len - out.len() { Ok(()) } else { Err(Error("output past its length")) };
    let mut r = Reader { d: layout, at: 0 };
    let mut st = State::new(header(&mut r)?.0);
    st.seen.reserve_exact(again.len());
    let mut held_deflated = 0u64;
    while r.at < layout.len() {
        let pos = out.len() as u64;
        match r.u8()? {
            GAP => {
                let n = r.varint()?;
                room(out, usize::try_from(n).map_err(|_| corrupt())?)?;
                inputs.kept(n, out)?;
            }
            LOCAL => {
                // the body, from an input or from the archive so far, and its entry
                let mut deflated = false;
                let (kind, body, entry): (Body, Source, Entry) = match r.u8()? {
                    0 => {
                        let b = inputs.data(r.varint()?)?;
                        let n = b.len() as u64;
                        (Body::Stored, Source::Bytes(b), Entry { crc: aqr_common::crc32::hash(b), csize: n, usize: n })
                    }
                    1 => {
                        deflated = true;
                        (Body::Deflated, Source::Deflated, inputs.entry()?)
                    }
                    2 => {
                        let n = r.varint()?;
                        let crc = u32::from_le_bytes(r.take(4)?.try_into().unwrap());
                        (Body::Kept, Source::Kept(n), Entry { crc, csize: n, usize: r.varint()? })
                    }
                    3 => {
                        let back = r.varint()?;
                        let s = usize::try_from(back)
                            .ok()
                            .filter(|&b| b > 0)
                            .and_then(|b| st.seen.len().checked_sub(b))
                            .map(|i| &st.seen[i])
                            .ok_or_else(corrupt)?;
                        deflated = s.deflated;
                        (Body::Same, Source::Within(s.body.clone()), s.entry)
                    }
                    _ => return Err(corrupt()),
                };
                let desc = Desc::from_u8(r.u8()?).ok_or_else(corrupt)?;
                let name = r.bytes(0xffff)?;
                let mut extra = r.bytes(0xffff)?.to_vec();
                let zip64 = zip::zip64(&extra).is_some();
                let x = r.take(LOCAL_FIXED)?;
                // the flags first: the CRC and sizes are predicted by them
                let flags = u16_at(x, 2) ^ u16_at(&st.local, 2);
                let mut fixed = [0; LOCAL_FIXED];
                xor_into(&mut fixed, x, &st.local(kind, &entry, flags, zip64, name.len(), extra.len()));
                xor_zip64(&mut extra, &State::local_zip64(&entry, flags));
                let mut dfields = State::desc(&entry, desc);
                let dx = r.take(desc.fields())?;
                dfields.iter_mut().zip(dx).for_each(|(a, b)| *a ^= b);
                let blen = match &body {
                    Source::Bytes(b) => b.len(),
                    Source::Kept(n) => usize::try_from(*n).map_err(|_| corrupt())?,
                    Source::Deflated => usize::try_from(entry.csize).map_err(|_| corrupt())?,
                    Source::Within(w) => w.len(),
                };
                room(out, 30 + name.len() + extra.len())?;
                out.put(&zip::LOCAL);
                out.put(&fixed);
                let name_at = out.len();
                // (the central directory may take them again)
                out.hold(name.len() + extra.len());
                out.put(name);
                out.put(&extra);
                let body_at = out.len();
                room(out, blen)?;
                if again.get(st.seen.len()).is_some_and(|&a| a) {
                    // (no more of deflated bodies than the layout tells: §3.1)
                    if deflated {
                        held_deflated = held_deflated.saturating_add(blen as u64);
                        if held_deflated > prepared.deflated {
                            return Err(corrupt());
                        }
                    }
                    out.hold(blen);
                }
                match body {
                    Source::Bytes(b) => out.put(b),
                    Source::Kept(n) => inputs.kept(n, out)?,
                    // (no larger than the layout's header tells)
                    Source::Deflated if blen as u64 > prepared.counts.body => return Err(corrupt()),
                    Source::Deflated => inputs.body(blen as u64, out)?,
                    Source::Within(w) => out.put_within(w),
                }
                room(out, desc.bytes())?;
                if desc.sig() {
                    out.put(&zip::DESC);
                }
                out.put(&dfields);
                st.local = fixed;
                st.seen.push(Seen {
                    pos,
                    fixed,
                    name: name_at..name_at + name.len(),
                    extra: name_at + name.len()..body_at,
                    body: body_at..body_at + blen,
                    entry,
                    deflated,
                });
            }
            CENTRAL => {
                let local = st.referred(r.varint()?)?;
                let same = r.u8()?;
                // the name and extra field of the local header, where they are the same
                let s = match local {
                    Some(i) => Some(&st.seen[i]),
                    None if same == 0 => None,
                    None => return Err(corrupt()),
                };
                if same > 3 {
                    return Err(corrupt());
                }
                let name = match s {
                    Some(s) if same & 1 != 0 => out.out(s.name.clone()).to_vec(),
                    _ => r.bytes(0xffff)?.to_vec(),
                };
                let mut extra = match s {
                    Some(s) if same & 2 != 0 => out.out(s.extra.clone()).to_vec(),
                    _ => r.bytes(0xffff)?.to_vec(),
                };
                let comment = r.bytes(0xffff)?;
                let mut fixed = [0; CENTRAL_FIXED];
                xor_into(
                    &mut fixed,
                    r.take(CENTRAL_FIXED)?,
                    &st.central(local, name.len(), extra.len(), comment.len()),
                );
                if same & 2 == 0 {
                    xor_zip64(&mut extra, &st.central_zip64(local, &fixed));
                }
                let n = 4 + CENTRAL_FIXED + name.len() + extra.len() + comment.len();
                room(out, n)?;
                out.put(&zip::CENTRAL);
                out.put(&fixed);
                out.put(&name);
                out.put(&extra);
                out.put(comment);
                st.after_central(local, pos, &fixed, n);
            }
            END64 => {
                let ext = r.bytes(u64::MAX)?;
                let mut fixed = [0; END64_FIXED];
                xor_into(&mut fixed, r.take(END64_FIXED)?, &st.end64(pos, ext.len()));
                room(out, 4 + END64_FIXED + ext.len())?;
                out.put(&zip::END64);
                out.put(&fixed);
                out.put(ext);
                st.end64 = Some(pos);
            }
            LOCATOR => {
                let mut fixed = [0; LOCATOR_FIXED];
                xor_into(&mut fixed, r.take(LOCATOR_FIXED)?, &st.locator());
                room(out, 4 + LOCATOR_FIXED)?;
                out.put(&zip::LOCATOR);
                out.put(&fixed);
            }
            END => {
                let comment = r.bytes(0xffff)?;
                let mut fixed = [0; END_FIXED];
                xor_into(&mut fixed, r.take(END_FIXED)?, &st.end(pos, comment.len()));
                room(out, 4 + END_FIXED + comment.len())?;
                out.put(&zip::END);
                out.put(&fixed);
                out.put(comment);
                st.after_end();
            }
            _ => return Err(corrupt()),
        }
    }
    if !inputs.done() {
        return Err(corrupt());
    }
    Ok(())
}

/// How the bodies of the local entries of a layout are made, in order.
pub fn bodies(layout: &[u8]) -> Result<Vec<Body>> {
    scan(layout).map(|s| s.0)
}

/// [`bodies`], and of each local entry whether a later one takes its body again.
fn scan(layout: &[u8]) -> Result<(Vec<Body>, Vec<bool>)> {
    let mut out = Vec::new();
    let mut again = Vec::new();
    let mut r = Reader { d: layout, at: 0 };
    header(&mut r)?;
    while r.at < layout.len() {
        let tag = r.u8()?;
        if tag == LOCAL {
            let b = r.u8()?;
            out.push(
                [Body::Stored, Body::Deflated, Body::Kept, Body::Same].get(b as usize).copied().ok_or_else(corrupt)?,
            );
            match b {
                1 => {}
                2 => {
                    r.varint()?;
                    r.take(4)?;
                    r.varint()?;
                }
                3 => {
                    let back = r.varint()?;
                    let i = usize::try_from(back)
                        .ok()
                        .filter(|&b| b > 0)
                        .and_then(|b| again.len().checked_sub(b))
                        .ok_or_else(corrupt)?;
                    again[i] = true;
                }
                _ => {
                    r.varint()?;
                }
            }
            again.push(false);
        }
        skip(&mut r, tag)?;
    }
    Ok((out, again))
}
