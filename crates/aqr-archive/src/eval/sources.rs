use super::*;

/// A value not at hand ([`Op::Absent`]).
pub(super) struct Absent;

impl<'a> Source<'a> for Absent {
    fn next(&mut self, _: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        invalid("a stream not at hand")
    }
}

/// A value of one piece.
pub(super) struct Once<'a>(pub(super) Option<Chunk<'a>>);

impl<'a> Source<'a> for Once<'a> {
    fn next(&mut self, _: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        Ok(self.0.take())
    }
}

pub(super) struct SliceSource {
    pub(super) block: usize,
    pub(super) start: u64,
    pub(super) len: u64,
    pub(super) done: bool,
}

/// The range of `len` bytes from `start` within a block of `of` bytes.
pub(super) fn slice_range(start: u64, len: u64, of: usize) -> Decoded<Range<usize>> {
    usize::try_from(start)
        .ok()
        .zip(usize::try_from(len).ok())
        .and_then(|(s, l)| Some(s..s.checked_add(l)?))
        .filter(|r| r.end <= of)
        .ok_or_else(|| Failure::Invalid("slice out of its block".into()))
}

impl<'a> Source<'a> for SliceSource {
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        if std::mem::replace(&mut self.done, true) {
            return Ok(None);
        }
        if let Some(tell) = at.ahead {
            tell(self.block);
        }
        let d = at.ev.block(self.block)?;
        at.ev.release(self.block);
        let r = slice_range(self.start, self.len, d.len())?;
        Ok((!r.is_empty()).then_some(Chunk::Shared(d, r)))
    }
}

/// A value of a node of a single output made whole: an application's, a patch's.
pub(super) struct Made {
    pub(super) node: usize,
    pub(super) done: bool,
}

impl<'a> Source<'a> for Made {
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        if std::mem::replace(&mut self.done, true) {
            return Ok(None);
        }
        let out = match at.ev.g.ops[self.node] {
            Op::Apply(a, ref inputs, _) => applied(at, a, inputs)?.pop().expect("an output"),
            Op::Patch(source, patch, len) => {
                let (source, patch) = (whole(at, source)?, whole(at, patch)?);
                // (a Zstandard block of 128 KiB takes 4 bytes at the least, as a run: a length
                // past that is not the patch's, and is no memory to ask for)
                if len / PATCH_EXPANSION > patch.len() as u64 {
                    return invalid("a patch of a length its bytes cannot give");
                }
                aqr_formula::patch::apply(&source, &patch, len).map_err(|e| Failure::Invalid(e.0))?
            }
            _ => unreachable!("an application or a patch"),
        };
        Ok((!out.is_empty()).then(|| Chunk::owned(out)))
    }
}

/// The most bytes a patch's byte gives: a block of 128 KiB (a run) is 4 bytes.
const PATCH_EXPANSION: u64 = (128 << 10) / 4;

/// The outputs of application `a` on `inputs`, pulled whole.
fn applied<'e, 'a>(at: At<'_, 'e, 'a>, a: Ap<'e, 'a>, inputs: &[Val]) -> Decoded<Vec<Vec<u8>>> {
    let inputs = inputs.iter().map(|&v| whole(at, v)).collect::<Decoded<Vec<_>>>()?;
    let bytes: Vec<&[u8]> = inputs.iter().map(|i| &**i).collect();
    (at.ev.apply)(a, &bytes)
}

/// A value pulled whole: in one piece where it is (a slice, say), else gathered.
pub(super) enum Whole<'a> {
    Empty,
    One(Chunk<'a>),
    Gathered(Vec<u8>),
}

impl Whole<'_> {
    pub(super) fn into_vec(self) -> Vec<u8> {
        match self {
            Whole::Empty => Vec::new(),
            Whole::One(c) => match c {
                Chunk::Shared(d, r) if r.start == 0 && r.end == d.len() => {
                    Arc::try_unwrap(d).unwrap_or_else(|d| d[..].to_vec())
                }
                c => c.to_vec(),
            },
            Whole::Gathered(d) => d,
        }
    }
}

impl std::ops::Deref for Whole<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Whole::Empty => &[],
            Whole::One(c) => c,
            Whole::Gathered(d) => d,
        }
    }
}

/// Value `v` pulled whole.
pub(super) fn whole<'a>(at: At<'_, '_, 'a>, v: Val) -> Decoded<Whole<'a>> {
    let mut s = at.ev.source(v);
    let Some(first) = s.next(at)? else { return Ok(Whole::Empty) };
    let Some(second) = s.next(at)? else { return Ok(Whole::One(first)) };
    // (the length the archive tells, reserved where the heap holds it: else a failure, not an abort)
    let mut out = Vec::new();
    usize::try_from(at.ev.g.len(v))
        .ok()
        .and_then(|n| out.try_reserve_exact(n).ok())
        .ok_or_else(|| Failure::Resource("a value past the memory".into()))?;
    out.extend_from_slice(&first);
    out.extend_from_slice(&second);
    drop((first, second));
    while let Some(c) = s.next(at)? {
        out.extend_from_slice(&c);
    }
    Ok(Whole::Gathered(out))
}

/// The items of a concatenation or a packed byte sequence (its header first), in turn.
pub(super) struct Items<'a> {
    pub(super) node: usize,
    pub(super) next: usize,
    pub(super) cur: Option<Src<'a>>,
    pub(super) header: bool,
}

impl<'a> Source<'a> for Items<'a> {
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        let g = at.ev.g;
        let (Op::Concat(items) | Op::Pack(items)) = &g.ops[self.node] else { unreachable!("items") };
        if std::mem::take(&mut self.header) {
            let mut h = Vec::new();
            packed::put_header(&mut h, items.iter().map(|&v| g.len(v)));
            return Ok(Some(Chunk::owned(h)));
        }
        loop {
            if let Some(s) = &mut self.cur {
                if let Some(c) = s.next(at)? {
                    return Ok(Some(c));
                }
                self.cur = None;
            }
            let Some(&v) = items.get(self.next) else { return Ok(None) };
            self.next += 1;
            self.cur = Some(at.ev.source(v));
        }
    }
}

/// An output of a node of several.
pub(super) struct Fanned {
    pub(super) v: Val,
    /// Of a part module's application, the queue of its output.
    pub(super) q: Option<Arc<Queue>>,
}

impl Drop for Fanned {
    fn drop(&mut self) {
        if let Some(q) = &self.q {
            q.cancel();
        }
    }
}

impl<'a> Source<'a> for Fanned {
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        if let Some(q) = &self.q {
            return q.pop();
        }
        let (ev, v) = (at.ev, self.v);
        let op = &ev.g.ops[v.node];
        let (Op::Apply(_, _, Some(fan)) | Op::Split(_, _, fan)) = *op else {
            unreachable!("a node of several outputs")
        };
        // (pulled with the state held: what it pulls is of nodes under it, of other states)
        let mut f = ev.fans[fan].lock().unwrap();
        if let Fan::Idle = *f {
            *f = match *op {
                Op::Apply(a, _, _) if (ev.part)(a) => {
                    Fan::Part(start(at, v.node, usize::MAX, HELD_BYTES.get()).into_iter().map(Some).collect())
                }
                Op::Apply(a, ref inputs, _) => match applied(at, a, inputs) {
                    Ok(outs) => Fan::Made(outs.into_iter().map(Some).collect()),
                    Err(e) => Fan::Failed(e),
                },
                Op::Split(x, sizes, _) => Fan::Split {
                    input: ev.source(x),
                    read: 0,
                    out: 0,
                    start: 0,
                    ends: sizes
                        .iter()
                        .scan(0u64, |end, &n| {
                            *end += n;
                            Some(*end)
                        })
                        .collect(),
                    held: sizes.iter().map(|_| Held::default()).collect(),
                },
                _ => unreachable!("a node of several outputs"),
            };
        }
        match &mut *f {
            Fan::Made(outs) => Ok(outs[v.out].take().filter(|o| !o.is_empty()).map(Chunk::owned)),
            Fan::Part(qs) => {
                let q = qs[v.out].take().expect("each output pulled by one");
                drop(f);
                self.q.insert(q).pop()
            }
            Fan::Split { input, read, out, start, ends, held } => {
                let Op::Split(_, sizes, _) = *op else { unreachable!("a split") };
                let end = ends[v.out];
                loop {
                    if let Some(c) = held[v.out].pop()? {
                        return Ok(Some(c));
                    }
                    if *read >= end {
                        // (the last piece is the input's end: its source is pulled to the end
                        // for it to be done, which is where a checksum of it is checked)
                        if end == *ends.last().expect("an output") && input.next(at)?.is_some() {
                            return invalid("a split of a value longer than declared");
                        }
                        return Ok(None);
                    }
                    let Some(mut c) = input.next(at)? else {
                        return invalid("a split of a value shorter than declared");
                    };
                    // (its bytes to the outputs they are of: those of others held until pulled)
                    let mut mine = None;
                    while !c.is_empty() {
                        while sizes.get(*out).is_some_and(|&n| *start + n <= *read) {
                            *start += sizes[*out];
                            *out += 1;
                        }
                        let Some(&size) = sizes.get(*out) else {
                            return invalid("a split of a value longer than declared");
                        };
                        let n = c.len().min((*start + size - *read) as usize);
                        let (piece, rest) = c.split(n);
                        match *out == v.out {
                            true => mine = Some(piece),
                            false => held[*out].push(piece)?,
                        }
                        *read += n as u64;
                        c = rest;
                    }
                    if mine.is_some() {
                        return Ok(mine);
                    }
                }
            }
            Fan::Failed(e) => Err(e.clone()),
            Fan::Idle => unreachable!("pulled"),
        }
    }
}

/// A value a Checksum instruction covers, hashed as it is pulled.
pub(super) struct Summed<'a> {
    pub(super) inner: Src<'a>,
    pub(super) v: Val,
    pub(super) hash: Xxh64,
    pub(super) done: bool,
}

impl<'a> Source<'a> for Summed<'a> {
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        if self.done {
            return Ok(None);
        }
        match self.inner.next(at)? {
            Some(c) => {
                self.hash.update(&c);
                Ok(Some(c))
            }
            None => {
                self.done = true;
                let sum = self.hash.digest();
                match at.ev.g.sums[&self.v].iter().all(|&s| sum_holds(sum, s)) {
                    true => Ok(None),
                    false => invalid("output checksum mismatch"),
                }
            }
        }
    }
}

aqr_common::zopt_namespace!("eval", "evaluating formulas: decoding ahead, queues and caches (aqr-formula)");

aqr_common::zopt! {
    /// Parts of an output evaluated at most at once ahead of where they are written ([`run`]), and
    /// their bytes at most held ahead (but the next part's).
    pub(super) static AHEAD_PARTS: Opt<usize> = Opt::value("eval:ahead-parts", 8, "parts of an output decoded at most at once ahead of the writing");
    pub(super) static AHEAD_PART_BYTES: Opt<usize> = Opt::size("eval:ahead-part-bytes", 256 << 20, "bytes of parts held ahead at most");

    /// Blocks decoded at most at once ahead of their first slice ([`run`]).
    pub(super) static AHEAD_BLOCKS: Opt<usize> = Opt::value("eval:ahead-blocks", 3, "blocks decoded at most at once ahead of their first slice");
}
