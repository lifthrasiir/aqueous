//! Formula blocks written ([`Emit`]): a formula's nodes as the instructions of the stack
//! machine, and the bound of their bytes ([`description_bound`]).

use super::*;

/// The end of an archive without a metadata block whose blocks take `blocks` bytes.
pub fn footer_bytes(blocks: usize) -> Vec<u8> {
    let mut out = Vec::new();
    footer(&mut out, blocks);
    out
}

/// [`Encoder::how`] of a stream of `class` and `kind` at `level`.
pub(crate) fn how_of(level: Level, class: &str, kind: Kind) -> How {
    let at = match level {
        Level::Of(n) => dense_level(n),
        Level::Zstd(_) => None,
    };
    // (the stream of all of a batch's classes at its level from the dense level on only)
    let from = matches!(level, Level::Of(n) if n.clamp(1, Level::MAX) >= DENSE_FROM.get());
    let dense = at.is_some()
        && DENSE_CLASSES.get().iter().any(|&c| match c {
            "text" => kind.is_text(),
            _ => match c.strip_suffix('/') {
                Some(_) => class.starts_with(c),
                None => class == c,
            },
        });
    match kind {
        Kind::Compressed => How::Light,
        Kind::Patch => How::Stored,
        _ if from && class == TOGETHER => How::Dense(TOGETHER_LEVEL.get()),
        _ if dense => How::Dense(at.expect("a dense level")),
        _ => How::Usual,
    }
}

/// Instructions as nodes push their values, with the stack they leave: the outputs of
/// applications of several outputs not taken yet by (application, output), the rest `None`.
pub(crate) struct Emit<'a> {
    /// The index of each block of each stream in the formula block's list ([`listed`]).
    pub(crate) ordinals: &'a [Vec<Option<u64>>],
    /// The bytes of each stream whose slices are literals ([`literals`]), in pieces; `None` (or
    /// past the end) for those sliced.
    pub(crate) literals: &'a [Option<&'a [&'a [u8]]>],
    pub(crate) modules: &'a [Module],
    /// The classes of tasks of each module (by index; those past the end have none): a
    /// application declaring fewer task limits is written with [`aqr_formula::NO_LIMIT`] for the rest.
    pub(crate) classes: &'a [usize],
    pub(crate) resources: &'a [&'a Resource],
    pub(crate) out: &'a mut Vec<u8>,
    pub(crate) stack: Vec<Option<(usize, usize)>>,
}

impl Emit<'_> {
    /// The instructions pushing node `n`, its streams' blocks at `ordinals` and its modules and
    /// resources at their indices in `modules` and `resources`.
    pub(crate) fn node(&mut self, n: &Node) {
        match n {
            // (nothing of a block: an empty concatenation)
            Node::Slice { len: 0, .. } => {
                self.out.push(CONCAT);
                varint::put(self.out, 0);
                self.stack.push(None);
            }
            &Node::Slice { stream, start, len } if self.literals.get(stream).is_some_and(Option::is_some) => {
                let data = self.literals[stream].unwrap();
                self.out.push(LITERAL);
                varint::put(self.out, len);
                cut(data, start as usize, len as usize).into_iter().for_each(|p| self.out.extend_from_slice(p));
                self.stack.push(None);
            }
            &Node::Slice { stream, start, len } => {
                // (a slice of each block it is over, concatenated)
                let pieces = slice_blocks(start, len);
                let n = pieces.len();
                for (k, at, n) in pieces {
                    self.out.push(SLICE);
                    varint::put(self.out, self.ordinals[stream][k as usize].unwrap());
                    varint::put(self.out, at);
                    varint::put(self.out, n);
                    self.stack.push(None);
                }
                if n > 1 {
                    self.concat(CONCAT, n);
                }
            }
            Node::Concat(ns) => {
                // (before a part taking an output, the items so far put together as a counter
                // of base [`FOLD`] counts, so that the Swaps bringing the output up pass few
                // items of each concatenation open, and each byte is copied into few
                // concatenations: a concatenation of concatenations is the same; a part
                // dropped is no item of it)
                let mut levels: Vec<u32> = Vec::new();
                for n in ns {
                    if takes_output(n) {
                        self.fold(&mut levels);
                    }
                    match n {
                        Node::Drop(d) => self.dropped(d),
                        n => {
                            self.node(n);
                            levels.push(0);
                        }
                    }
                }
                self.concat(CONCAT, levels.len());
            }
            // (no bytes, outside a concatenation: an empty one)
            Node::Drop(d) => {
                self.dropped(d);
                self.concat(CONCAT, 0);
            }
            Node::Pack(ns) => {
                ns.iter().for_each(|n| self.node(n));
                self.concat(PACK, ns.len());
            }
            Node::Apply(a) => {
                a.inputs.iter().for_each(|n| self.node(n));
                self.apply(a, &[a.len]);
            }
            &Node::Output { shared, index, .. } => {
                // up from where it is, the outputs not taken yet (all below the other items,
                // which are together at the top) going anywhere below the others: the other
                // items each a place down, the output nearest them to its place. The top swapped
                // with each of those items below it in turn, from the top down, then with that
                // output, then with the one taken.
                let at = self.stack.iter().rposition(|&o| o == Some((shared, index))).unwrap();
                let top = self.stack.len() - 1;
                if at < top {
                    let first = (at + 1..=top).find(|&p| self.stack[p].is_none());
                    debug_assert!(first.is_none_or(|f| self.stack[f..].iter().all(Option::is_none)));
                    let mut seq: Vec<usize> = first.map_or(Vec::new(), |f| (f..top).rev().collect());
                    if let Some(f) = first.filter(|&f| f > at + 1) {
                        seq.push(f - 1);
                    }
                    for p in seq.into_iter().chain([at]) {
                        self.out.push(SWAP);
                        varint::put(self.out, (top - p) as u64);
                        self.stack.swap(p, top);
                    }
                }
                debug_assert_eq!(self.stack[top], Some((shared, index)));
                self.stack[top] = None;
            }
            Node::ModuleBytes(m, d) => {
                self.out.push(MODULE_BYTES);
                varint::put(self.out, self.modules.iter().position(|n| n == m).unwrap() as u64);
                varint::put(self.out, d.len() as u64);
                self.stack.push(None);
            }
            Node::ResourceBytes(r) => {
                self.out.push(RESOURCE_BYTES);
                varint::put(self.out, self.resources.iter().position(|&s| s == r).unwrap() as u64);
                varint::put(self.out, n.len());
                self.stack.push(None);
            }
            Node::Patch(p) => {
                self.node(&p.source);
                self.patch(&p.patch, p.len);
            }
            Node::Either(_) => unreachable!("an alternative not resolved, refused by formula_data"),
        }
    }

    /// The instructions making node `n` and dropping it (a Drop instruction).
    fn dropped(&mut self, n: &Node) {
        self.node(n);
        self.out.push(DROP);
        self.stack.pop();
    }

    /// The PatchSlice instruction of `patch` (slices of streams of blocks stored as they are:
    /// [`check_patches`]) making `len` bytes against the item at the top.
    fn patch(&mut self, patch: &Node, len: u64) {
        let parts = match patch {
            Node::Concat(ns) => &ns[..],
            n => std::slice::from_ref(n),
        };
        let mut slices = Vec::new();
        for n in parts {
            let &Node::Slice { stream, start, len: n @ 1.. } = n else { continue };
            for (k, at, n) in slice_blocks(start, n) {
                slices.push((self.ordinals[stream][k as usize].expect("a patch's block listed"), at, n));
            }
        }
        self.out.push(PATCH);
        varint::put(self.out, slices.len() as u64);
        for (o, at, n) in slices {
            [o, at, n].into_iter().for_each(|x| varint::put(self.out, x));
        }
        varint::put(self.out, len);
        // (the source taken, the output pushed)
        self.stack.pop();
        self.stack.push(None);
    }

    /// Puts the item at the top, the `k`-th output of a formula block of several, in its place
    /// `k`, below the outputs of applications not taken yet (where they are, the lowest of them
    /// brought up in its stead): so that taking one of them passes only the items of the output
    /// being made, not the outputs made before it (a formula block of a thousand files taking
    /// pieces of a Split, say, the Swaps would otherwise grow as their square).
    pub(crate) fn sink(&mut self, k: usize) {
        let top = self.stack.len() - 1;
        debug_assert!(self.stack[..k].iter().all(Option::is_none) && self.stack[top].is_none());
        if top > k {
            debug_assert!(self.stack[k].is_some(), "the outputs not taken yet right above those made");
            self.out.push(SWAP);
            varint::put(self.out, (top - k) as u64);
            self.stack.swap(k, top);
        }
    }

    /// Puts together the items of a concatenation at the top of the stack, of `levels` (each
    /// the number of times [`FOLD`] items were put together into it), [`FOLD`] of the same
    /// level at a time from the top.
    pub(crate) fn fold(&mut self, levels: &mut Vec<u32>) {
        while let Some(&top) = levels.last() {
            let n = levels.iter().rev().take_while(|&&l| l == top).count();
            if n < FOLD {
                break;
            }
            self.concat(CONCAT, n);
            levels.truncate(levels.len() - n);
            levels.push(top + 1);
        }
    }

    /// The Concat or Pack instruction `op` of the top `n` items.
    pub(crate) fn concat(&mut self, op: u8, n: usize) {
        self.out.push(op);
        varint::put(self.out, n as u64);
        self.stack.truncate(self.stack.len() - n);
        self.stack.push(None);
    }

    /// The instructions pushing the outputs of `s`, the `i`-th application of several outputs.
    pub(crate) fn shared(&mut self, i: usize, s: &aqr_formula::Shared) {
        match &s.of {
            aqr_formula::Of::Patch { inputs: [source, patch], len } => {
                self.node(source);
                self.patch(patch, *len);
            }
            _ => s.inputs().iter().for_each(|n| self.node(n)),
        }
        if let Some(a) = s.apply().filter(|_| !s.split) {
            self.apply(a, &s.sizes);
        } else {
            if let Some(a) = s.apply() {
                self.apply(a, &[a.len]);
            }
            self.out.push(SPLIT);
            varint::put(self.out, s.sizes.len() as u64);
            s.sizes.iter().for_each(|&n| varint::put(self.out, n));
            self.stack.pop();
            self.stack.extend(s.sizes.iter().map(|_| None));
        }
        let k = self.stack.len() - s.sizes.len();
        (0..s.sizes.len()).for_each(|j| self.stack[k + j] = Some((i, j)));
    }

    /// The Apply instruction of `a` (its inputs pushed), of outputs of `sizes`.
    pub(crate) fn apply(&mut self, a: &aqr_formula::Apply, sizes: &[u64]) {
        let at = self.modules.iter().position(|&m| m == a.module).unwrap();
        let out = &mut *self.out;
        out.push(APPLY);
        varint::put(out, at as u64);
        varint::put(out, a.resources.len() as u64);
        for r in &a.resources {
            varint::put(out, self.resources.iter().position(|&s| s == r).unwrap() as u64);
        }
        varint::put(out, a.params.len() as u64);
        out.extend_from_slice(&a.params);
        varint::put(out, a.memory_limit);
        let own = self.classes.get(at).copied().unwrap_or(0);
        // (the bound counts the limits given and those of a module's classes up to its own; more
        // limits than the module's classes are a formula the decoder turns down)
        debug_assert!(own <= TASK_CLASSES, "{own} classes of tasks, past the description bound's");
        let classes = own.max(a.task_limits.len());
        varint::put(out, classes as u64);
        let limits = a.task_limits.iter().copied().chain(std::iter::repeat(aqr_formula::NO_LIMIT));
        limits.take(classes).for_each(|n| varint::put(out, n));
        varint::put(out, a.inputs.len() as u64);
        varint::put(out, sizes.len() as u64);
        sizes.iter().for_each(|&n| varint::put(out, n));
        self.stack.truncate(self.stack.len() - a.inputs.len());
        self.stack.extend(sizes.iter().map(|_| None));
    }
}

/// Whether the patches of `f` are slices of its streams of [`Kind::Patch`] alone (some bytes of
/// them), the spec's PatchSlice instruction taking a patch from uncompressed non-leaf blocks
/// only: their blocks are stored as they are ([`How::Stored`]), and never literals.
pub(crate) fn check_patches(f: &Formula, nodes: &mut dyn Iterator<Item = &Node>) -> Result<()> {
    let of = |patch: &Node| -> Result<()> {
        let parts = match patch {
            Node::Concat(ns) => &ns[..],
            n => std::slice::from_ref(n),
        };
        let fits = |n: &Node| matches!(*n, Node::Slice { stream, .. } if f.streams.get(stream).is_some_and(|s| s.kind == Kind::Patch));
        if patch.is_empty() || !parts.iter().all(fits) {
            return Err(Error::new("a patch not of slices of streams of patches"));
        }
        Ok(())
    };
    for s in &f.shared {
        if let aqr_formula::Of::Patch { inputs: [_, patch], .. } = &s.of {
            of(patch)?;
        }
    }
    let mut checked = Ok(());
    for n in nodes {
        n.visit(&mut |n| {
            if let Node::Patch(p) = n
                && checked.is_ok()
            {
                checked = of(&p.patch);
            }
        });
    }
    checked
}

/// Items of a level of a concatenation put together at a time ([`Emit::fold`]).
const FOLD: usize = 8;

/// Whether node `n` takes an output of an application of several outputs.
fn takes_output(n: &Node) -> bool {
    match n {
        Node::Output { .. } => true,
        Node::Slice { .. } | Node::ModuleBytes(..) | Node::ResourceBytes(_) => false,
        Node::Concat(ns) | Node::Pack(ns) => ns.iter().any(takes_output),
        Node::Apply(a) => a.inputs.iter().any(takes_output),
        Node::Patch(p) => takes_output(&p.source) || takes_output(&p.patch),
        Node::Drop(n) => takes_output(n),
        Node::Either(e) => takes_output(&e.kept) || takes_output(&e.made),
    }
}

/// The formula work and the formula basis (spec, F57) of formula `f`, its root's parts the
/// outputs of a formula block, at most as the instructions written of it make them (a slice
/// over several blocks as a concatenation of their slices, the concatenations of parts taking an
/// outputs of several as folded, every output checked): for an encoder to give up a formula
/// whose formula block would be past the floor ([`formula_over`]).
pub fn formula_work(f: &Formula) -> (u64, u64) {
    fn work(n: &Node, w: &mut u64, spans: &mut Vec<(usize, u64, u64)>, own: &mut u64) {
        let add = |w: &mut u64, n: u64| *w = w.saturating_add(n);
        match n {
            &Node::Slice { stream, start, len } => {
                add(w, if slice_blocks(start, len).len() > 1 { len.saturating_mul(2) } else { len });
                spans.push((stream, start, start.saturating_add(len)));
            }
            Node::Concat(ns) => {
                ns.iter().for_each(|n| work(n, w, spans, own));
                let levels = match ns.iter().any(takes_output) {
                    true => 1 + (ns.len().max(1) as f64).log(FOLD as f64).ceil() as u64,
                    false => 1,
                };
                add(w, n.len().saturating_mul(levels));
            }
            Node::Pack(ns) => {
                ns.iter().for_each(|n| work(n, w, spans, own));
                add(w, n.len());
            }
            Node::Apply(a) => {
                a.inputs.iter().for_each(|n| work(n, w, spans, own));
                add(w, a.inputs.iter().map(Node::len).fold(0, u64::saturating_add).saturating_add(a.len));
            }
            Node::Output { .. } => {}
            Node::Patch(p) => {
                work(&p.source, w, spans, own);
                let mut patch = 0;
                work(&p.patch, &mut patch, spans, own);
                add(w, p.patch.len().saturating_add(p.source.len()).saturating_add(p.len));
            }
            Node::Drop(d) => work(d, w, spans, own),
            Node::ModuleBytes(..) | Node::ResourceBytes(_) => {
                add(w, n.len());
                add(own, n.len());
            }
            // (not resolved: the larger)
            Node::Either(e) => {
                let (mut a, mut b) = (0, 0);
                work(&e.kept, &mut a, spans, own);
                work(&e.made, &mut b, spans, own);
                add(w, a.max(b));
            }
        }
    }
    let (mut w, mut spans, mut own) = (0u64, Vec::new(), 0u64);
    for s in &f.shared {
        match &s.of {
            aqr_formula::Of::Patch { inputs: [source, patch], len } => {
                work(source, &mut w, &mut spans, &mut own);
                let mut ignored = 0;
                work(patch, &mut ignored, &mut spans, &mut own);
                w = w.saturating_add(patch.len().saturating_add(source.len()).saturating_add(*len));
            }
            aqr_formula::Of::Apply(a) => {
                a.inputs.iter().for_each(|n| work(n, &mut w, &mut spans, &mut own));
                let ins = a.inputs.iter().map(Node::len).fold(0, u64::saturating_add);
                w = w.saturating_add(ins).saturating_add(a.len);
            }
            aqr_formula::Of::Node(n) => work(n, &mut w, &mut spans, &mut own),
        }
        // (a Split of all of it, but of an application of several outputs)
        if s.split || s.apply().is_none() {
            w = w.saturating_add(s.bytes());
        }
    }
    work(&f.root, &mut w, &mut spans, &mut own);
    // (every output checked)
    let out = f.root.len();
    w = w.saturating_add(out);
    spans.sort_unstable();
    let mut distinct = 0u64;
    let mut last: Option<(usize, u64, u64)> = None;
    for (st, a, b) in spans {
        match &mut last {
            Some(l) if l.0 == st && a <= l.2 => l.2 = l.2.max(b),
            _ => {
                distinct = distinct.saturating_add(last.map_or(0, |l| l.2 - l.1));
                last = Some((st, a, b));
            }
        }
    }
    distinct = distinct.saturating_add(last.map_or(0, |l| l.2 - l.1));
    (w, out.saturating_add(distinct).saturating_add(own))
}

/// Whether formula `f` may be past the spec's floor of formula work (F57) once written
/// ([`formula_work`]).
pub fn formula_over(f: &Formula) -> bool {
    let (w, b) = formula_work(f);
    w > b.saturating_mul(crate::WORK_PER_BASIS).saturating_add(crate::WORK_FREE)
}

/// The classes of tasks that [`description_bound`] allows an application's module, of task limits
/// not yet declared (each as large as a memory limit): no module has more (checked as
/// instructions are written).
const TASK_CLASSES: usize = 2;

/// Bytes of the instructions pushing node `n` at most, wherever the streams of its formula are
/// among others (up to 2^21 of them, and 2^14 modules and resources each): the bounds of
/// formulas put together ([`Formula::embed`]) add up, with the nodes around them. An output of
/// an application of several outputs ([`Node::Output`]) is counted as one Swap: the Swaps
/// bringing it up to the top of the stack depend on the formula around it.
pub fn description_bound(n: &Node) -> usize {
    match n {
        Node::Output { .. } => 1 + 3,
        Node::ModuleBytes(..) | Node::ResourceBytes(_) => 1 + 2 + varint::len(n.len()),
        // (the patch's slices as operands, as many as their instructions at most, and their count)
        Node::Patch(p) => description_bound(&p.source) + description_bound(&p.patch) + 1 + 3 + varint::len(p.len),
        Node::Drop(n) => description_bound(n) + 1 + 2,
        // (whichever is chosen)
        Node::Either(e) => description_bound(&e.kept).max(description_bound(&e.made)),
        &Node::Slice { start, len, .. } => {
            let sliced = match slice_blocks(start, len)[..] {
                [(_, at, n)] => 1 + 3 + varint::len(at) + varint::len(n),
                ref pieces => {
                    let each = 1 + 3 + 2 * varint::len(BLOCK as u64);
                    pieces.len() * each + 1 + varint::len(pieces.len() as u64)
                }
            };
            // (or a literal: [`literals`])
            match len <= LITERAL_MAX.get() as u64 {
                true => sliced.max(1 + varint::len(len) + len as usize),
                false => sliced,
            }
        }
        Node::Concat(ns) | Node::Pack(ns) => {
            ns.iter().map(description_bound).sum::<usize>() + 1 + varint::len(ns.len() as u64)
        }
        Node::Apply(a) => {
            let inputs: usize = a.inputs.iter().map(description_bound).sum();
            inputs
                + 1
                + 2
                + varint::len(a.resources.len() as u64)
                + 2 * a.resources.len()
                + varint::len(a.params.len() as u64)
                + a.params.len()
                + varint::len(MEMORY_LIMIT)
                + varint::len(TASK_CLASSES as u64)
                + a.task_limits.iter().map(|&n| varint::len(n)).sum::<usize>()
                + varint::len(MEMORY_LIMIT) * TASK_CLASSES.saturating_sub(a.task_limits.len())
                + varint::len(a.inputs.len() as u64)
                + 1
                + varint::len(a.len)
        }
    }
}
