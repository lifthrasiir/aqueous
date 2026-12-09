//! Formula blocks run: their programs read ([`Program`]), the applications admitted within the
//! memory of the decoder ([`Gate`]) and applied, the contents of leaves read.

use super::*;

/// What a formula block refers to.
pub(crate) struct Env<'a, 'n> {
    /// The ordinal of the first non-leaf block after the formula block.
    pub(crate) first: usize,
    /// The module blocks, with their data as stored.
    pub(crate) modules: &'a [ModuleRecord<'a>],
    pub(crate) loaded: &'a [OnceLock<Decoded<Box<dyn Loaded + 'n>>>],
    /// The resource blocks, with their data as stored.
    pub(crate) resources: &'a [ResourceRecord<'a>],
    pub(crate) runner: &'n dyn Runner,
}

pub(crate) enum Insn<'a> {
    Nop,
    Literal(&'a [u8]),
    Swap(usize),
    Drop,
    Slice { block: usize, start: u64, len: u64 },
    Apply(Apply<'a>),
    Concat(usize),
    Pack(usize),
    Split(Vec<u64>),
    Patch(u64),
    Checksum(u64),
}

impl Insn<'_> {
    /// How many items the instruction takes off the stack and puts on it (a Swap takes those
    /// above the one it moves, and puts them back).
    pub(crate) fn stack(&self) -> (usize, usize) {
        match self {
            Insn::Nop | Insn::Checksum(_) => (0, 0),
            &Insn::Swap(k) => (k.saturating_add(1), k.saturating_add(1)),
            Insn::Literal(_) | Insn::Slice { .. } => (0, 1),
            Insn::Drop => (1, 0),
            Insn::Apply(a) => (a.num_inputs, a.output_sizes.len()),
            &Insn::Concat(n) | &Insn::Pack(n) => (n, 1),
            Insn::Split(sizes) => (1, sizes.len()),
            Insn::Patch(_) => (2, 1),
        }
    }
}

pub(crate) struct Apply<'a> {
    pub(crate) module: usize,
    pub(crate) resources: Vec<usize>,
    pub(crate) params: &'a [u8],
    pub(crate) memory_limit: u64,
    /// The task limits, one for each class of the module.
    pub(crate) task_limits: Vec<u64>,
    /// Whether it is of the opcode [`APPLY_OLD`], without task limits.
    old: bool,
    pub(crate) num_inputs: usize,
    pub(crate) output_sizes: Vec<u64>,
}

/// Reads formula data, checking what does not depend on the evaluation.
pub(crate) struct Reader<'a> {
    pub(crate) d: &'a [u8],
    pub(crate) at: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn num(&mut self) -> Decoded<u64> {
        leb(self.d, &mut self.at)
    }

    /// A number less than `bound`.
    pub(crate) fn index(&mut self, bound: usize) -> Decoded<usize> {
        let n = self.num()?;
        below(n, bound)
    }

    /// A count of items of at least a byte each.
    pub(crate) fn count(&mut self) -> Decoded<usize> {
        let n = self.num()?;
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= self.d.len() - self.at)
            .ok_or_else(|| Failure::Invalid(format!("count {n} out of range")))
    }

    pub(crate) fn nums(&mut self) -> Decoded<Vec<u64>> {
        let n = self.count()?;
        (0..n).map(|_| self.num()).collect()
    }

    pub(crate) fn bytes(&mut self) -> Decoded<&'a [u8]> {
        let n = self.count()?;
        self.at += n;
        Ok(&self.d[self.at - n..self.at])
    }
}

/// The last of the non-leaf blocks (by its ordinal among all) that the program of formula data
/// `d` (decoded) refers to, those it refers to from `first`: none where it refers to none.
pub(crate) fn last_referred(d: &[u8], first: usize) -> Decoded<Option<usize>> {
    let mut r = Reader { d, at: 0 };
    let mut last = None;
    let mut next = first;
    for delta in r.nums()? {
        let o = usize::try_from(delta)
            .ok()
            .and_then(|d| next.checked_add(d))
            .ok_or_else(|| Failure::Invalid("a referenced block that does not exist".into()))?;
        (last, next) = (Some(o), o + 1);
    }
    Ok(last)
}

/// `n` as an index below `bound`.
pub(crate) fn below(n: u64, bound: usize) -> Decoded<usize> {
    usize::try_from(n).ok().filter(|&n| n < bound).ok_or_else(|| Failure::Invalid(format!("index {n} out of range")))
}

/// An instruction of formula data with its operands as written, nothing checked but that they
/// are there ([`Reader::raw_insn`]): each reader of the data gives them its meaning.
pub(crate) enum Raw<'a> {
    Nop,
    Literal(&'a [u8]),
    /// ModuleBytes (`module`) or ResourceBytes (`resource`): the index in the list, the size.
    StoredBytes {
        module: bool,
        index: u64,
        size: u64,
    },
    Swap(u64),
    Drop,
    /// A Slice, with where its start operand is.
    Slice {
        block: u64,
        start: u64,
        len: u64,
        start_at: std::ops::Range<usize>,
    },
    Apply {
        old: bool,
        module: u64,
        resources: Vec<u64>,
        params: &'a [u8],
        memory_limit: u64,
        task_limits: Vec<u64>,
        num_inputs: u64,
        output_sizes: Vec<u64>,
    },
    Concat(u64),
    Pack(u64),
    Split(Vec<u64>),
    Patch(u64),
    Checksum(u64),
    /// A reserved opcode, or [`CHECKSUM`] without its 8 bytes (the operands not read).
    Unknown(u8),
}

/// The bounds of the indices that [`Reader::raw_insn`] checks as it reads them (none: not
/// checked), so that the first fault of an instruction is the one told.
#[derive(Default, Clone, Copy)]
pub(crate) struct Limits {
    /// The items referenced, by Slice instructions.
    pub(crate) blocks: Option<usize>,
    pub(crate) resources: Option<usize>,
    pub(crate) modules: Option<usize>,
    /// The stack's depth, for Swap (an item below it), Concatenate and Pack (as many as it has).
    pub(crate) depth: Option<usize>,
}

impl<'a> Reader<'a> {
    /// The instruction at `self.at`, which is before the end of the data: its operands read
    /// raw, past it, the indices within `limits`.
    pub(crate) fn raw_insn(&mut self, limits: Limits) -> Decoded<Raw<'a>> {
        let op = self.d[self.at];
        self.at += 1;
        let within = |n: u64, bound: Option<usize>| bound.map_or(Ok(n), |b| below(n, b).map(|_| n));
        Ok(match op {
            NOP => Raw::Nop,
            LITERAL => Raw::Literal(self.bytes()?),
            MODULE_BYTES | RESOURCE_BYTES => {
                let module = op == MODULE_BYTES;
                let index = self.num()?;
                let index = within(index, if module { limits.modules } else { limits.resources })?;
                Raw::StoredBytes { module, index, size: self.num()? }
            }
            SWAP => {
                let k = self.num()?;
                Raw::Swap(within(k, limits.depth)?)
            }
            DROP => Raw::Drop,
            SLICE => {
                let block = self.num()?;
                let block = within(block, limits.blocks)?;
                let s = self.at;
                let start = self.num()?;
                let start_at = s..self.at;
                Raw::Slice { block, start, len: self.num()?, start_at }
            }
            APPLY | APPLY_OLD => {
                let module = self.num()?;
                let module = within(module, limits.modules)?;
                let n = self.count()?;
                let resources =
                    (0..n).map(|_| self.num().and_then(|i| within(i, limits.resources))).collect::<Decoded<_>>()?;
                let params = self.bytes()?;
                let memory_limit = self.num()?;
                let task_limits = if op == APPLY { self.nums()? } else { Vec::new() };
                let num_inputs = self.num()?;
                let output_sizes = self.nums()?;
                Raw::Apply {
                    old: op == APPLY_OLD,
                    module,
                    resources,
                    params,
                    memory_limit,
                    task_limits,
                    num_inputs,
                    output_sizes,
                }
            }
            CONCAT | PACK => {
                let n = self.num()?;
                let n = within(n, limits.depth.map(|d| d + 1))?;
                if op == CONCAT { Raw::Concat(n) } else { Raw::Pack(n) }
            }
            SPLIT => Raw::Split(self.nums()?),
            PATCH => Raw::Patch(self.num()?),
            CHECKSUM if self.at + 8 <= self.d.len() => {
                self.at += 8;
                Raw::Checksum(u64::from_le_bytes(self.d[self.at - 8..self.at].try_into().unwrap()))
            }
            _ => Raw::Unknown(op),
        })
    }
}

/// A formula block read: its instructions, and the non-leaf blocks, resources and modules they
/// refer to (`blocks` by their ordinals among all, `resources` and `modules` among those of its
/// segment).
pub(crate) struct Program<'a> {
    pub(crate) insns: Vec<Insn<'a>>,
    pub(crate) blocks: Vec<usize>,
    pub(crate) resources: Vec<usize>,
    pub(crate) modules: Vec<usize>,
}

/// What a formula block makes its decoder do, by the terms of a cost model under study (the
/// bytes each kind of instruction takes and makes): `aqr-decompress-formula-costs`.
#[derive(Debug, Clone, Default)]
pub struct FormulaCost {
    /// The leaf block it is (by index among the leaves).
    pub leaf: usize,
    /// Bytes of the formula block as stored, and of its formula data decoded.
    pub stored: u64,
    pub data: u64,
    pub insns: u64,
    /// Bytes of its outputs.
    pub outputs: u64,
    /// The items it references, and their contents' bytes (each once).
    pub items: u64,
    pub item_bytes: u64,
    /// Bytes pushed by Slice instructions and by literals
    /// (ModuleBytes and ResourceBytes too).
    pub sliced: u64,
    pub literal: u64,
    /// Bytes of the items that Slice instructions take, each once however many slices take it.
    pub distinct: u64,
    /// Bytes put together or cut: of Concatenate and Pack instructions' outputs, of Split
    /// instructions' inputs.
    pub moved: u64,
    /// Bytes of Patch instructions: their sources, patches and outputs.
    pub patched: u64,
    /// Applications, and the bytes of their inputs and of their outputs.
    pub applies: u64,
    pub applied_in: u64,
    pub applied_out: u64,
    /// Bytes Checksum instructions hash, and Drop instructions drop.
    pub checked: u64,
    pub dropped: u64,
    /// The most bytes on the stack at once.
    pub peak: u64,
}

/// The most formula work a decoder takes of a formula block, by its formula basis (spec, F57).
pub const WORK_PER_BASIS: u64 = 32;
pub const WORK_FREE: u64 = 65_536;

impl FormulaCost {
    /// The spec's formula work: the bytes its instructions take and make.
    pub fn work(&self) -> u64 {
        [self.sliced, self.literal, self.moved, self.patched, self.applied_in, self.applied_out, self.checked]
            .into_iter()
            .fold(0, u64::saturating_add)
    }

    /// The spec's formula basis: its outputs, its literals and the bytes of items it slices.
    pub fn basis(&self) -> u64 {
        self.outputs.saturating_add(self.literal).saturating_add(self.distinct)
    }

    /// Whether its work is past what a decoder has to take (spec, F57).
    pub fn over(&self) -> bool {
        self.work() > self.basis().saturating_mul(WORK_PER_BASIS).saturating_add(WORK_FREE)
    }
}

/// Ranges of the referenced items of a program, `(index in blocks, start, len)`
/// ([`Program::output_sources`]).
pub(crate) type Ranges = Vec<(usize, u64, u64)>;

impl Program<'_> {
    /// What it costs ([`FormulaCost`], but for the bytes of the block), its items' contents of
    /// `item_len(o)` bytes (by ordinal among all).
    pub(crate) fn cost(&self, item_len: &dyn Fn(usize) -> u64) -> FormulaCost {
        let mut c =
            FormulaCost { insns: self.insns.len() as u64, items: self.blocks.len() as u64, ..Default::default() };
        c.item_bytes = self.blocks.iter().fold(0u64, |t, &o| t.saturating_add(item_len(o)));
        // (the lengths on the stack and their sum; any sum saturating, as the lengths are declared)
        let (mut st, mut on): (Vec<u64>, u64) = (Vec::new(), 0);
        let add = |t: &mut u64, n: u64| *t = t.saturating_add(n);
        let pop = |st: &mut Vec<u64>, on: &mut u64, n: usize| -> u64 {
            let t = st.drain(st.len().saturating_sub(n)..).fold(0u64, u64::saturating_add);
            *on = on.saturating_sub(t);
            t
        };
        let push = |st: &mut Vec<u64>, on: &mut u64, n: u64| {
            st.push(n);
            *on = on.saturating_add(n);
        };
        // (the ranges sliced of each item, merged)
        let mut ranges: Vec<(usize, u64, u64)> = Vec::new();
        for insn in &self.insns {
            match insn {
                Insn::Nop => {}
                Insn::Literal(l) => {
                    add(&mut c.literal, l.len() as u64);
                    push(&mut st, &mut on, l.len() as u64);
                }
                &Insn::Slice { block, start, len } => {
                    add(&mut c.sliced, len);
                    ranges.push((block, start, start.saturating_add(len)));
                    push(&mut st, &mut on, len);
                }
                &Insn::Swap(d) => {
                    let top = st.len() - 1;
                    st.swap(top, top - d);
                }
                Insn::Drop => {
                    let t = pop(&mut st, &mut on, 1);
                    add(&mut c.dropped, t);
                }
                Insn::Apply(a) => {
                    c.applies += 1;
                    let t = pop(&mut st, &mut on, a.num_inputs);
                    add(&mut c.applied_in, t);
                    for &n in &a.output_sizes {
                        add(&mut c.applied_out, n);
                        push(&mut st, &mut on, n);
                    }
                }
                &Insn::Concat(n) => {
                    let t = pop(&mut st, &mut on, n);
                    add(&mut c.moved, t);
                    push(&mut st, &mut on, t);
                }
                &Insn::Pack(n) => {
                    let t = pop(&mut st, &mut on, n).saturating_add(aqr_formula::packed::header_len(n));
                    add(&mut c.moved, t);
                    push(&mut st, &mut on, t);
                }
                Insn::Split(sizes) => {
                    let t = pop(&mut st, &mut on, 1);
                    add(&mut c.moved, t);
                    sizes.iter().for_each(|&n| push(&mut st, &mut on, n));
                }
                &Insn::Patch(len) => {
                    let t = pop(&mut st, &mut on, 2);
                    add(&mut c.patched, t.saturating_add(len));
                    push(&mut st, &mut on, len);
                }
                Insn::Checksum(_) => add(&mut c.checked, st.last().copied().unwrap_or(0)),
            }
            c.peak = c.peak.max(on);
        }
        c.outputs = on;
        ranges.sort_unstable();
        c.distinct = aqr_formula::distinct_len(ranges);
        c
    }

    /// The checksum each output is to have, where a Checksum instruction covers it (the item
    /// on top of the stack as it runs, the same item as Swap instructions move it): the last of
    /// those covering it.
    pub(crate) fn output_sums(&self) -> Vec<Option<u64>> {
        let mut st: Vec<Option<u64>> = Vec::new();
        let replace = |st: &mut Vec<Option<u64>>, n: usize, m: usize| {
            st.truncate(st.len() - n);
            st.resize(st.len() + m, None);
        };
        for insn in &self.insns {
            match insn {
                Insn::Nop => {}
                Insn::Literal(_) | Insn::Slice { .. } => st.push(None),
                &Insn::Swap(d) => {
                    let top = st.len() - 1;
                    st.swap(top, top - d);
                }
                Insn::Apply(a) => replace(&mut st, a.num_inputs, a.output_sizes.len()),
                &Insn::Concat(n) | &Insn::Pack(n) => replace(&mut st, n, 1),
                Insn::Split(sizes) => replace(&mut st, 1, sizes.len()),
                Insn::Patch(_) => replace(&mut st, 2, 1),
                Insn::Drop => replace(&mut st, 1, 0),
                &Insn::Checksum(v) => *st.last_mut().expect("checked when read") = Some(v),
            }
        }
        st
    }

    /// Of each output, the ranges of the referenced items its bytes are made of, as far as the
    /// instructions tell, nothing evaluated: `(index in blocks, start, len)`, merged by item and
    /// in the order of their first. What is sliced and put together or cut (Concatenate, Split)
    /// goes where its bytes go; the outputs of an application, of a Pack instruction or of a Split
    /// of them are each of all of their inputs'; a Patch instruction's output of its source's
    /// alone (its patch is no part of what it makes); dropped items of none.
    pub(crate) fn output_sources(&self) -> Vec<Ranges> {
        // (each item on the stack: its pieces, a literal's as a gap (`usize::MAX`), and whether
        // they are its bytes in turn)
        #[derive(Clone, Default)]
        struct V {
            pieces: Vec<(usize, u64, u64)>,
            linear: bool,
        }
        let union = |vs: Vec<V>| V { pieces: vs.into_iter().flat_map(|v| v.pieces).collect(), linear: false };
        let mut st: Vec<V> = Vec::new();
        let take = |st: &mut Vec<V>, n: usize| st.split_off(st.len() - n);
        for insn in &self.insns {
            match insn {
                Insn::Nop | Insn::Checksum(_) => {}
                Insn::Literal(l) => st.push(V { pieces: vec![(usize::MAX, 0, l.len() as u64)], linear: true }),
                &Insn::Slice { block, start, len } => st.push(V { pieces: vec![(block, start, len)], linear: true }),
                &Insn::Swap(d) => {
                    let top = st.len() - 1;
                    st.swap(top, top - d);
                }
                Insn::Drop => _ = st.pop(),
                Insn::Apply(a) => {
                    let v = union(take(&mut st, a.num_inputs));
                    st.extend(std::iter::repeat_n(v, a.output_sizes.len()));
                }
                &Insn::Concat(n) => {
                    let vs = take(&mut st, n);
                    let linear = vs.iter().all(|v| v.linear);
                    st.push(V { linear, ..union(vs) });
                }
                &Insn::Pack(n) => {
                    let v = union(take(&mut st, n));
                    st.push(v);
                }
                Insn::Split(sizes) => {
                    let v = st.pop().expect("checked when read");
                    if !v.linear {
                        st.extend(std::iter::repeat_n(v, sizes.len()));
                        continue;
                    }
                    // (the pieces cut where the outputs end)
                    let mut pieces = v.pieces.into_iter();
                    let mut cur = pieces.next();
                    for &n in sizes {
                        let mut out = V { pieces: Vec::new(), linear: true };
                        let mut left = n;
                        while left > 0 {
                            let Some((b, s, l)) = cur else { break };
                            let k = l.min(left);
                            out.pieces.push((b, s, k));
                            left -= k;
                            cur = if k == l { pieces.next() } else { Some((b, s + k, l - k)) };
                        }
                        st.push(out);
                    }
                }
                Insn::Patch(_) => {
                    let _patch = st.pop();
                    let source = st.pop().expect("checked when read");
                    st.push(V { linear: false, ..source });
                }
            }
        }
        st.into_iter()
            .map(|v| {
                // (merged by item, in the order of their first)
                let mut first: Vec<usize> = Vec::new();
                let mut by: std::collections::HashMap<usize, Vec<(u64, u64)>> = Default::default();
                for (b, s, l) in v.pieces.into_iter().filter(|&(b, _, l)| b != usize::MAX && l > 0) {
                    by.entry(b).or_insert_with(|| {
                        first.push(b);
                        Vec::new()
                    });
                    by.get_mut(&b).unwrap().push((s, s.saturating_add(l)));
                }
                let mut out = Vec::new();
                for b in first {
                    let mut rs = by.remove(&b).unwrap();
                    rs.sort_unstable();
                    let mut cur: Option<(u64, u64)> = None;
                    for (s, e) in rs {
                        match &mut cur {
                            Some((_, ce)) if s <= *ce => *ce = (*ce).max(e),
                            _ => {
                                out.extend(cur.map(|(cs, ce)| (b, cs, ce - cs)));
                                cur = Some((s, e));
                            }
                        }
                    }
                    out.extend(cur.map(|(cs, ce)| (b, cs, ce - cs)));
                }
                out
            })
            .collect()
    }

    /// The most bytes on the stack at once (with the inputs and outputs of an instruction as it
    /// runs both, or an application's memory limit where larger: the working memory of its module,
    /// which a native one takes too), as the sizes the program tells: the weight of its leaf
    /// ([`Archive::set_budget`]); and the bytes on it at the end, its outputs. Of a module of
    /// `slots[m]` task slots (by module block of its segment), the limit counts the tasks' copies of the working
    /// memory as memories of their own, which a native one does not make and Wasm ones share
    /// (copying on write): an instance's share of it is weighed, as of the instance and as many
    /// tasks. Third, the bytes of the inputs and outputs of its applications of modules of no
    /// tasks: of the work that takes a thread, its longest.
    pub(crate) fn weight(&self, slots: &[u64]) -> (u64, u64, u64) {
        let (mut st, mut on, mut most, mut serial) = (Vec::<u64>::new(), 0u64, 0u64, 0u64);
        let pop = |st: &mut Vec<u64>, on: &mut u64, n: usize| -> u64 {
            let taken = st.drain(st.len().saturating_sub(n)..).fold(0u64, u64::saturating_add);
            *on = on.saturating_sub(taken);
            taken
        };
        for insn in &self.insns {
            let limit = match insn {
                // (the instance's share: of all of the application's where there are no task limits)
                Insn::Apply(a) if a.memory_limit != aqr_formula::NO_LIMIT && a.task_limits.is_empty() => {
                    a.memory_limit / (1 + slots[self.modules[a.module]])
                }
                Insn::Apply(a) if a.memory_limit != aqr_formula::NO_LIMIT => a.memory_limit,
                _ => 0,
            };
            let (ins, outs): (u64, Vec<u64>) = match insn {
                Insn::Literal(l) => (0, vec![l.len() as u64]),
                &Insn::Slice { len, .. } => (0, vec![len]),
                Insn::Apply(a) => (pop(&mut st, &mut on, a.num_inputs), a.output_sizes.clone()),
                &Insn::Concat(n) | &Insn::Pack(n) => {
                    let taken = pop(&mut st, &mut on, n);
                    (taken, vec![taken])
                }
                Insn::Split(sizes) => (pop(&mut st, &mut on, 1), sizes.clone()),
                &Insn::Patch(len) => (pop(&mut st, &mut on, 2), vec![len]),
                Insn::Drop => (pop(&mut st, &mut on, 1), Vec::new()),
                Insn::Nop | Insn::Swap(_) | Insn::Checksum(_) => continue,
            };
            let out = outs.iter().fold(0u64, |a, &b| a.saturating_add(b));
            if let Insn::Apply(a) = insn
                && slots[self.modules[a.module]] == 0
            {
                serial = serial.saturating_add(ins).saturating_add(out);
            }
            most = most.max(on.saturating_add(ins.saturating_add(out).max(limit)));
            on = on.saturating_add(out);
            st.extend(outs);
        }
        (most, on, serial)
    }
}

/// The size of the data of a stored leaf block `d` (where it is Zstandard data, by its header;
/// `d`'s own where that is not read).
pub(crate) fn stored_len(d: &[u8], zstd: bool, checked: bool) -> u64 {
    let raw = d.len().saturating_sub(if checked { 8 } else { 0 }) as u64;
    if !zstd {
        return raw;
    }
    let mut at = 0;
    let Ok(delta) = leb(d, &mut at) else { return raw };
    let shrink = if delta == 0 { leb(d, &mut at).unwrap_or(0) } else { 0 };
    raw.saturating_sub(at as u64 + 1).saturating_add(delta).saturating_sub(shrink)
}

aqr_common::zopt! {
    /// The bytes of work on a thread from which a leaf is evaluated first ([`Program::weight`]).
    pub(crate) static LONG_SERIAL: Opt<u64> = Opt::value("eval:long-serial", 64 << 20, "leaves with this much work on a thread are evaluated first");
}

/// The leaves let in by [`Archive::set_budget`] ([`aqr_common::pool::dispatch_any`]): in an
/// order (of the leaves' indices), each once there is room in the budget for it (or none of
/// this evaluation is in); but while the first not let in waits, the leaves after it that fit
/// go before it, up to the limit's bytes of weights (after which it is let in as soon as it
/// fits, or alone), and past `eval:passing` leaves that do not at most.
pub(crate) struct Gate<'w> {
    budget: Option<&'w Budget>,
    weights: &'w [u64],
    order: Vec<usize>,
    /// (locked within the budget's lock, never the other way)
    state: Mutex<GateState>,
    /// The leaves in (changed within the budget's lock, or as a leaf ends, which then tells the
    /// budget).
    on: AtomicUsize,
}

aqr_common::zopt! {
    /// How many leaves that do not fit in the leaves going before the first waiting pass at most
    /// ([`Gate`]).
    pub(crate) static PASSING: Opt<usize> = Opt::value("eval:passing", 64, "most leaves that do not fit that the leaves passing a waiting one look past");
}

struct GateState {
    /// The leaves let in, and the first not (by their places in the order, as below).
    taken: Vec<bool>,
    first: usize,
    /// While it waits: the leaves after it looked at and not let in, the first not looked at,
    /// and the weights of those let in.
    skipped: Vec<usize>,
    scan: usize,
    passed: u64,
}

impl GateState {
    /// A leaf after the first that may go before it, of those that `fits`.
    pub(crate) fn passing(&mut self, fits: impl Fn(usize) -> bool) -> Option<usize> {
        let (first, taken) = (self.first, &self.taken);
        self.skipped.retain(|&i| !taken[i] && i != first);
        if let Some(k) = self.skipped.iter().position(|&i| fits(i)) {
            return Some(self.skipped.remove(k));
        }
        self.scan = self.scan.max(first + 1);
        let passing = PASSING.get();
        while self.skipped.len() < passing && self.scan < taken.len() {
            let i = self.scan;
            self.scan += 1;
            if fits(i) {
                return Some(i);
            }
            self.skipped.push(i);
        }
        None
    }
}

/// A leaf let in, until dropped, and what it takes of the budget.
pub(crate) struct Admitted<'g>(&'g Gate<'g>, Option<Taken<'g>>);

impl<'w> Gate<'w> {
    pub(crate) fn new(budget: Option<&'w Budget>, weights: &'w [u64], order: Vec<usize>) -> Self {
        let taken = vec![false; weights.len()];
        let state = GateState { taken, first: 0, skipped: Vec::new(), scan: 0, passed: 0 };
        Gate { budget, weights, order, state: Mutex::new(state), on: AtomicUsize::new(0) }
    }

    /// Waits for a leaf to be let in, and gives its index: the first not let in yet if it fits,
    /// alone (of this evaluation) or beside what the budget holds, else one after it that does as
    /// it may pass.
    pub(crate) fn next(&self) -> (usize, Admitted<'_>) {
        let take = |s: &mut GateState| {
            while s.taken.get(s.first) == Some(&true) {
                s.first += 1;
            }
        };
        let Some(budget) = self.budget else {
            let mut s = self.state.lock().unwrap();
            take(&mut s);
            let first = s.first;
            s.taken[first] = true;
            self.on.fetch_add(1, Relaxed);
            return (self.order[first], Admitted(self, None));
        };
        let (i, t) = budget.wait(|room| {
            let mut s = self.state.lock().unwrap();
            take(&mut s);
            let first = s.first;
            let alone = self.on.load(Relaxed) == 0;
            let fits = |i: usize| alone || room.fits(self.weights[self.order[i]]);
            let i = if fits(first) {
                s.passed = 0;
                first
            } else if s.passed < room.limit {
                s.passing(fits)?
            } else {
                return None;
            };
            let w = self.weights[self.order[i]];
            s.taken[i] = true;
            if i != first {
                s.passed = s.passed.saturating_add(w);
            }
            self.on.fetch_add(1, Relaxed);
            Some((self.order[i], w))
        });
        (i, Admitted(self, Some(t)))
    }
}

impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        // (before the budget is given back, which tells those waiting)
        self.0.on.fetch_sub(1, Relaxed);
        drop(self.1.take());
    }
}

/// Formula data `d` of `outputs` outputs read, among `non_leaf` non-leaf blocks, marking those it
/// refers to in `used`: everything checked that does not depend on the evaluation.
pub(crate) fn read<'a>(
    d: &'a [u8],
    outputs: u64,
    env: &Env<'a, '_>,
    non_leaf: usize,
    used: &mut [bool],
) -> Decoded<Program<'a>> {
    let mut r = Reader { d, at: 0 };
    // the non-leaf blocks referenced, by their ordinals among all
    let (mut blocks, mut next) = (Vec::new(), env.first);
    for delta in r.nums()? {
        let o = usize::try_from(delta)
            .ok()
            .and_then(|d| next.checked_add(d))
            .filter(|&o| o < non_leaf)
            .ok_or_else(|| Failure::Invalid("a referenced block that does not exist".into()))?;
        blocks.push(o);
        next = o + 1;
    }
    let n = r.count()?;
    let resources = (0..n).map(|_| r.index(env.resources.len())).collect::<Decoded<Vec<_>>>()?;
    let n = r.count()?;
    let modules = (0..n).map(|_| r.index(env.modules.len())).collect::<Decoded<Vec<_>>>()?;

    // a pass checking the stack and the lists
    let (mut insns, mut depth) = (Vec::new(), 0usize);
    let (mut b_used, mut r_used, mut m_used) =
        (vec![false; blocks.len()], vec![false; resources.len()], vec![false; modules.len()]);
    let pop = |depth: &mut usize, n: usize| match depth.checked_sub(n) {
        Some(d) => {
            *depth = d;
            Ok(())
        }
        None => invalid("stack underflow"),
    };
    while r.at < d.len() {
        let insn = match r.raw_insn(Limits {
            blocks: Some(blocks.len()),
            resources: Some(resources.len()),
            modules: Some(modules.len()),
            depth: Some(depth),
        })? {
            Raw::Nop => Insn::Nop,
            Raw::Literal(l) => Insn::Literal(l),
            // the data of a block as stored, pushed as a literal is; the block must be a module
            // block in full, not a shorthand block (spec, "`module_bytes`")
            Raw::StoredBytes { module: true, index, size } => {
                let module = index as usize;
                m_used[module] = true;
                if matches!(env.modules[modules[module]].src, ModuleSrc::Registered(..)) {
                    return invalid("a ModuleBytes instruction of a shorthand module block");
                }
                stored_bytes(env.modules[modules[module]].data, size)?
            }
            Raw::StoredBytes { module: false, index, size } => {
                let resource = index as usize;
                r_used[resource] = true;
                stored_bytes(env.resources[resources[resource]].data, size)?
            }
            Raw::Swap(k) => Insn::Swap(k as usize),
            Raw::Drop => Insn::Drop,
            Raw::Slice { block, start, len, .. } => {
                let block = block as usize;
                b_used[block] = true;
                Insn::Slice { block, start, len }
            }
            Raw::Apply {
                old,
                module,
                resources: res,
                params,
                mut memory_limit,
                mut task_limits,
                num_inputs,
                output_sizes,
            } => {
                let module = module as usize;
                m_used[module] = true;
                let res: Vec<usize> = res.into_iter().map(|i| i as usize).collect();
                res.iter().for_each(|&i| r_used[i] = true);
                if !DECLARED_LIMIT.get() {
                    memory_limit = aqr_formula::NO_LIMIT;
                    task_limits.iter_mut().for_each(|l| *l = aqr_formula::NO_LIMIT);
                }
                let num_inputs = usize::try_from(num_inputs).unwrap_or(usize::MAX);
                if output_sizes.is_empty() {
                    return invalid("an application without outputs");
                }
                Insn::Apply(Apply {
                    module,
                    resources: res,
                    params,
                    memory_limit,
                    task_limits,
                    old,
                    num_inputs,
                    output_sizes,
                })
            }
            Raw::Concat(n) => Insn::Concat(n as usize),
            Raw::Pack(n) => Insn::Pack(n as usize),
            Raw::Split(sizes) => {
                if sizes.is_empty() {
                    return invalid("a split into no items");
                }
                Insn::Split(sizes)
            }
            Raw::Patch(n) => Insn::Patch(n),
            Raw::Checksum(v) => Insn::Checksum(v),
            Raw::Unknown(CHECKSUM) => return invalid("truncated checksum"),
            Raw::Unknown(op) => return invalid(format!("reserved opcode {op:#04x}")),
        };
        if matches!(insn, Insn::Checksum(_)) && depth == 0 {
            return invalid("a checksum of an empty stack");
        }
        let (pops, pushes) = insn.stack();
        pop(&mut depth, pops)?;
        depth += pushes;
        insns.push(insn);
    }
    if [b_used, r_used, m_used].iter().any(|u| u.contains(&false)) {
        return invalid("a block listed but not used");
    }
    if depth as u64 != outputs {
        return invalid(format!("{depth} outputs, not {outputs}"));
    }
    blocks.iter().for_each(|&o| used[o] = true);
    let p = Program { insns, blocks, resources, modules };
    if p.cost(&|_| 0).over() {
        return resource("a formula of more work than a decoder takes (spec, F57)");
    }
    Ok(p)
}

/// Whether formula data `d` (decoded) does more work than a decoder takes (spec, F57), read for
/// its instructions alone (the lists and indices not checked: the decoder does): what an encoder
/// is not to write (F58). Data it can't read is not.
pub(crate) fn data_over(d: &[u8]) -> bool {
    let index = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
    let read = || -> Decoded<bool> {
        let mut r = Reader { d, at: 0 };
        for _ in 0..3 {
            r.nums()?;
        }
        let mut insns = Vec::new();
        // (a ModuleBytes or ResourceBytes instruction a slice of an item of its own, of its size:
        // its bytes pushed and counted in the basis once, as the decoder's literal)
        let mut own = usize::MAX;
        while r.at < d.len() {
            let insn = match r.raw_insn(Limits::default())? {
                Raw::Nop => Insn::Nop,
                Raw::Literal(l) => Insn::Literal(l),
                Raw::StoredBytes { size, .. } => {
                    own -= 1;
                    Insn::Slice { block: own, start: 0, len: size }
                }
                Raw::Swap(k) => Insn::Swap(index(k)),
                Raw::Drop => Insn::Drop,
                Raw::Slice { block, start, len, .. } => Insn::Slice { block: index(block), start, len },
                Raw::Apply { old, params, memory_limit, task_limits, num_inputs, output_sizes, .. } => {
                    Insn::Apply(Apply {
                        module: 0,
                        resources: Vec::new(),
                        params,
                        memory_limit,
                        task_limits,
                        old,
                        num_inputs: index(num_inputs),
                        output_sizes,
                    })
                }
                Raw::Concat(n) => Insn::Concat(index(n)),
                Raw::Pack(n) => Insn::Pack(index(n)),
                Raw::Split(sizes) => Insn::Split(sizes),
                Raw::Patch(n) => Insn::Patch(n),
                Raw::Checksum(_) => Insn::Checksum(0),
                Raw::Unknown(_) => return Ok(false),
            };
            insns.push(insn);
        }
        // (a stack too shallow for an instruction: not over, the decoder tells it)
        let mut depth = 0usize;
        for insn in &insns {
            let (pops, pushes) = insn.stack();
            let Some(d) = depth.checked_sub(pops) else { return Ok(false) };
            depth = d + pushes;
        }
        let p = Program { insns, blocks: Vec::new(), resources: Vec::new(), modules: Vec::new() };
        Ok(p.cost(&|_| 0).over())
    };
    read().unwrap_or(false)
}

/// A ModuleBytes or ResourceBytes instruction pushing `data`, the data of a block as stored,
/// which its operand says is of `size` bytes.
fn stored_bytes(data: &[u8], size: u64) -> Decoded<Insn<'_>> {
    if data.len() as u64 != size {
        return invalid(format!("a block of {} bytes, not {size}", data.len()));
    }
    Ok(Insn::Literal(data))
}

/// The non-leaf blocks as formula blocks are evaluated (several at once), each with the slices
/// of it yet to be evaluated or on a stack: once there are none, it is dropped.
pub(crate) struct Contents<'c, 't> {
    /// Each told of its block decoded ahead ([`Contents::ahead`]).
    pub(crate) data: Vec<Waited<Slot<'c>>>,
    pub(crate) dictionaries: &'c [dict::Dictionary],
    pub(crate) refs: Vec<AtomicUsize>,
    /// Of each block, the bytes of it to decode: those its slices reach (`u64::MAX`: all of it).
    pub(crate) need: Vec<u64>,
    /// Of each item of a data pointer block, the checksum it tells ([`NonLeaf::pointed`]).
    pub(crate) pointed: Vec<Option<u64>>,
    /// What gives the imported content of an import's item (by its index), where imports are
    /// resolved ([`Imports`]).
    pub(crate) imported: Option<&'t (dyn Fn(usize) -> Decoded<Vec<u8>> + Sync)>,
    /// Told of the blocks as they are decoded.
    pub(crate) tally: &'t Tally<'t>,
    /// Whether the pages of a block are let go of once it is read ([`Archive::let_go_read`]).
    pub(crate) let_go: bool,
    /// The payload decrypted as the blocks are read, and let go of once read ([`open_decrypting`]).
    pub(crate) sealed: Option<&'c envelope::Decrypting<'c>>,
}

/// A value under a lock with a condition variable of its own: one condition variable waited on
/// with several mutexes is an error to POSIX (and panics in std on macOS, which checks it).
pub(crate) struct Waited<T> {
    value: Mutex<T>,
    changed: std::sync::Condvar,
}

impl<T> Waited<T> {
    pub(crate) fn new(v: T) -> Self {
        Waited { value: Mutex::new(v), changed: std::sync::Condvar::new() }
    }

    pub(crate) fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, T>> {
        self.value.lock()
    }

    pub(crate) fn wait<'g>(
        &self,
        g: std::sync::MutexGuard<'g, T>,
    ) -> std::sync::LockResult<std::sync::MutexGuard<'g, T>> {
        self.changed.wait(g)
    }

    pub(crate) fn notify_all(&self) {
        self.changed.notify_all();
    }
}

/// How far the leaves' evaluation is, told as it goes where it is to be ([`Archive::on_progress`]).
pub(crate) struct Tally<'t> {
    pub(crate) tell: Option<&'t (dyn Fn(Step) + Send + Sync)>,
    pub(crate) decompressed: AtomicU64,
    pub(crate) evaluated: AtomicU64,
    /// Of all the data blocks and of all the outputs.
    pub(crate) totals: (u64, u64),
}

impl Tally<'_> {
    /// So many more bytes of the data blocks decompressed and of the outputs evaluated, told.
    pub(crate) fn add(&self, decompressed: u64, evaluated: u64) {
        let Some(tell) = self.tell else { return };
        let d = self.decompressed.fetch_add(decompressed, Ordering::Relaxed) + decompressed;
        let e = self.evaluated.fetch_add(evaluated, Ordering::Relaxed) + evaluated;
        tell(Step::Reached(Reached { decompressed: (d, self.totals.0), evaluated: (e, self.totals.1) }));
    }

    pub(crate) fn step(&self, s: Step) {
        if let Some(tell) = self.tell {
            tell(s);
        }
    }
}

/// A non-leaf block: its data as it is in the archive (and whether it is Zstandard data) until
/// first sliced (or being decoded ahead), then decoded until no slice of it is left.
pub(crate) enum Slot<'c> {
    Raw(&'c [u8], bool, Option<usize>),
    /// An import's, resolved as it is first sliced.
    Import,
    Ahead,
    Decoded(Arc<Vec<u8>>),
    Gone,
}

impl<'c> Contents<'c, '_> {
    /// The data of block `o`, while any slice of it is to be evaluated: decoded the first time.
    pub(crate) fn block(&self, o: usize) -> Decoded<Arc<Vec<u8>>> {
        let mut s = self.data[o].lock().unwrap();
        while let Slot::Ahead = *s {
            s = self.data[o].wait(s).unwrap();
        }
        if let Slot::Import = *s {
            let Some(imported) = self.imported else { return resource("imports are not resolved here") };
            *s = Slot::Decoded(Arc::new(imported(o)?));
        }
        if let Slot::Raw(d, zstd, dict) = *s {
            self.ensure(d)?;
            pointed_holds(d, self.pointed[o])?;
            let decoded = decoded_upto(d, zstd, true, dict.map(|d| &self.dictionaries[d]), self.need[o]);
            self.tally.add(d.len() as u64, 0);
            *s = Slot::Decoded(Arc::new(decoded?));
            self.read(d);
        }
        match &*s {
            Slot::Decoded(d) => Ok(d.clone()),
            _ => unreachable!("a block with slices left"),
        }
    }

    /// The data of block `o` as it is stored in the archive, where it is not Zstandard data and
    /// is not decoded yet: checked, and let go of as read, not copied. None for any other.
    pub(crate) fn stored(&self, o: usize) -> Option<Decoded<&'c [u8]>> {
        let Slot::Raw(d, false, _) = *self.data[o].lock().unwrap() else { return None };
        // (of the part its slices reach alone, where that is shorter: not checked, as `block`)
        let part = usize::try_from(self.need[o]).ok().filter(|&n| n < d.len().saturating_sub(8));
        let d = self.ensure(d).and_then(|()| pointed_holds(d, self.pointed[o])).and_then(|()| match part {
            Some(n) => Ok(&d[..n]),
            None => stored_checked(d),
        });
        if let Ok(d) = d {
            self.tally.add(d.len() as u64, 0);
        }
        Some(d)
    }

    /// Decodes block `o` ahead of its first slice, where it is not yet (and does not fail: one
    /// that does is left to be decoded, and fail, as it is sliced).
    pub(crate) fn ahead(&self, o: usize) {
        let mut s = self.data[o].lock().unwrap();
        let Slot::Raw(d, zstd, dict) = *s else { return };
        *s = Slot::Ahead;
        drop(s);
        let decoded = self
            .ensure(d)
            .and_then(|()| pointed_holds(d, self.pointed[o]))
            .and_then(|()| decoded_upto(d, zstd, true, dict.map(|d| &self.dictionaries[d]), self.need[o]));
        let mut s = self.data[o].lock().unwrap();
        *s = match decoded {
            Ok(b) => {
                self.tally.add(d.len() as u64, 0);
                self.read(d);
                Slot::Decoded(Arc::new(b))
            }
            Err(_) => Slot::Raw(d, zstd, dict),
        };
        drop(s);
        self.data[o].notify_all();
    }

    /// Block `d` of the archive read (decoded), not to be read again: its pages let go of where
    /// they are to be ([`Archive::let_go_read`]), or its chunks decrypted ([`open_decrypting`]).
    pub(crate) fn read(&self, d: &[u8]) {
        if self.let_go {
            // SAFETY: of the archive, a file mapped read only (as `let_go_read` was told)
            unsafe { aqr_common::pages::let_go(d.as_ptr(), d.len()) };
        }
        if let Some(p) = self.sealed
            && let Some(r) = p.range_of(d)
        {
            // SAFETY: the block read, its bytes not used again (got again where it is read again)
            unsafe { p.release(r) };
        }
    }

    /// Block `d` of the archive to be read: its chunks decrypted where the payload is decrypted
    /// as it is read ([`open_decrypting`]); invalid where they do not authenticate.
    pub(crate) fn ensure(&self, d: &[u8]) -> Decoded<()> {
        match self.sealed.zip(self.sealed.and_then(|p| p.range_of(d))) {
            Some((p, r)) => p.get(r).map(|_| ()),
            None => Ok(()),
        }
    }

    pub(crate) fn release(&self, o: usize) {
        if self.refs[o].fetch_sub(1, Ordering::Relaxed) == 1 {
            *self.data[o].lock().unwrap() = Slot::Gone;
        }
    }
}

/// What takes the bytes of a file as it is decoded ([`Archive::write_file`]).
pub type Sink<'a> = dyn FnMut(&[u8]) -> Decoded<()> + Send + 'a;

/// What takes the bytes of an output as it is evaluated ([`eval::run`]): a [`Sink`], not needing to
/// be sent.
pub(crate) type Taker<'a> = dyn FnMut(&[u8]) -> Decoded<()> + 'a;

/// Whether Wasm module `w` is of a release (SHA-512/256 in [`crate::released::RELEASED`]), the
/// only modules that the reserved Apply instruction ([`APPLY_OLD`]) is valid for.
fn released(w: &[u8]) -> bool {
    use sha2::Digest;
    let sum: [u8; 32] = sha2::Sha512_256::digest(w).into();
    is_released(&sum) || cfg!(test) && tests_released(&sum)
}

/// Whether a Wasm module of SHA-512/256 `hash` is of a release ([`crate::released::RELEASED`]):
/// the modules the reserved Apply instruction is valid for, which a host runs by the rules
/// before the current ones (an `aqr_spawn` of two parameters, no task limits).
pub fn is_released(hash: &[u8; 32]) -> bool {
    crate::released::RELEASED.binary_search(hash).is_ok()
}

#[cfg(test)]
pub(crate) static TEST_RELEASED: Mutex<Vec<[u8; 32]>> = Mutex::new(Vec::new());

#[cfg(test)]
fn tests_released(hash: &[u8; 32]) -> bool {
    TEST_RELEASED.lock().unwrap().contains(hash)
}

#[cfg(not(test))]
fn tests_released(_: &[u8; 32]) -> bool {
    false
}

aqr_common::zopt! {
    /// Whether the decoder holds applications to the memory limits their instructions declare
    /// (`no-declared-limit`: read as no limit, [`aqr_formula::NO_LIMIT`], the instance's and each task
    /// class's alike), so that an archive declaring too little decodes still: for development.
    static DECLARED_LIMIT: Opt<bool> =
        Opt::flag("declared-limit", true, "hold applications to their declared memory limits (no-declared-limit: none)");
}

/// Fails (a resource failure) where the minimal bound of application `a` of module block
/// `module` is over the limit of the process ([`aqr_formula::set_application_limit`], 512 MiB by
/// default), before its module is applied. Not for the earlier Apply, whose limit was an estimate.
pub(crate) fn within_limit(a: &Apply, module: usize) -> Decoded<()> {
    if a.old {
        return Ok(());
    }
    let (needed, limit) =
        (aqr_formula::minimal_bound(a.memory_limit, &a.task_limits), aqr_formula::application_limit());
    if needed > limit {
        let mib = needed.div_ceil(1 << 20);
        return Err(Failure::Resource(format!(
            "module block {module}: an application needs at least {needed} bytes of memory ({mib} MiB) \
             but is limited to {limit}; allow it with --application-bound={mib}M"
        )));
    }
    Ok(())
}

/// The outputs of application `a` of module block `module`.
pub(crate) fn apply(
    env: &Env,
    module: usize,
    a: &Apply,
    inputs: &[&[u8]],
    resources: &[Resource],
) -> Decoded<Vec<Vec<u8>>> {
    let wasm = env.modules[module].src.wasm(env.runner)?;
    let loaded = env.loaded[module].get_or_init(|| env.runner.load(wasm));
    let loaded = loaded.as_ref().map_err(Failure::clone)?;
    let classes = task_classes(wasm);
    if a.old {
        // (the memory limit was an estimate of all of the application's memories: not enforced)
        if !released(wasm) {
            return invalid(format!("module block {module}: the reserved Apply instruction of a module not released"));
        }
        let outputs = loaded.apply(a.params, resources, inputs, &a.output_sizes, aqr_formula::NO_LIMIT, &[])?;
        return checked_outputs(outputs, a, module);
    }
    if a.task_limits.len() != classes {
        return invalid(format!(
            "module block {module}: {} task limits for {classes} classes of tasks",
            a.task_limits.len()
        ));
    }
    within_limit(a, module)?;
    let outputs = loaded.apply(a.params, resources, inputs, &a.output_sizes, a.memory_limit, &a.task_limits)?;
    checked_outputs(outputs, a, module)
}

/// `outputs` of application `a` of module block `module`, if they are of the sizes declared.
fn checked_outputs(outputs: Vec<Vec<u8>>, a: &Apply, module: usize) -> Decoded<Vec<Vec<u8>>> {
    if outputs.len() != a.output_sizes.len() || outputs.iter().zip(&a.output_sizes).any(|(o, &n)| o.len() as u64 != n) {
        return invalid(format!("module block {module}: outputs of other sizes than declared"));
    }
    Ok(outputs)
}
