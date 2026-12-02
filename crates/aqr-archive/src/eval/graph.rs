use super::*;

/// A program as a graph of its values.
pub(super) struct Graph<'p, 'a> {
    pub(super) ops: Vec<Op<'p, 'a>>,
    /// The length of each node's output (of nodes of several outputs: 0).
    pub(super) lens: Vec<u64>,
    /// The nodes of several outputs.
    pub(super) fans: usize,
    /// The checksums of the values Checksum instructions cover.
    pub(super) sums: HashMap<Val, Vec<u64>>,
    /// The outputs, in order.
    pub(super) roots: Vec<Val>,
}

impl<'p, 'a> Graph<'p, 'a> {
    /// The graph of program `p` (read, so of a stack that never runs short), each slice cut by a
    /// Split counted among those of its block in `blocks`.
    pub(super) fn of(p: &'p Program<'a>, blocks: &dyn Blocks) -> Decoded<Self> {
        let mut g = Graph { ops: Vec::new(), lens: Vec::new(), fans: 0, sums: HashMap::new(), roots: Vec::new() };
        let mut stack: Vec<Val> = Vec::new();
        // (each value dropped as the source of a patch of no bytes, made before the first output)
        let mut dropped: Vec<Val> = Vec::new();
        for insn in &p.insns {
            match *insn {
                Insn::Nop | Insn::Concat(1) => {}
                Insn::Drop => {
                    let x = stack.pop().unwrap();
                    let empty = g.push(Op::Literal(&EMPTY_PATCH), EMPTY_PATCH.len() as u64);
                    dropped.push(g.push(Op::Patch(x, empty, 0), 0));
                }
                Insn::Literal(l) => stack.push(g.push(Op::Literal(l), l.len() as u64)),
                Insn::Swap(depth) => {
                    let top = stack.len() - 1;
                    stack.swap(top, top - depth);
                }
                Insn::Slice { block, start, len } => {
                    stack.push(g.push(Op::Slice { block: p.blocks[block], start, len }, len));
                }
                Insn::Apply(ref a) => {
                    let inputs = stack.split_off(stack.len() - a.num_inputs);
                    match a.output_sizes[..] {
                        [len] => stack.push(g.push(Op::Apply(Ap::Block(a), inputs, None), len)),
                        _ => {
                            let n = a.output_sizes.len();
                            stack.extend(g.push_fan(|fan| Op::Apply(Ap::Block(a), inputs, Some(fan)), n));
                        }
                    }
                }
                Insn::Concat(n) => {
                    let parts = stack.split_off(stack.len() - n);
                    let Some(len) = g.sum(&parts, 0) else { return invalid("a length past 2^64") };
                    stack.push(g.push(Op::Concat(parts), len));
                }
                Insn::Pack(n) => {
                    let parts = stack.split_off(stack.len() - n);
                    let Some(len) = g.sum(&parts, packed::header_len(n)) else { return invalid("a length past 2^64") };
                    stack.push(g.push(Op::Pack(parts), len));
                }
                Insn::Split(ref sizes) => {
                    let x = stack.pop().unwrap();
                    if sizes.iter().try_fold(0u64, |s, &n| s.checked_add(n)) != Some(g.len(x)) {
                        return invalid("a split into sizes not adding up");
                    }
                    // slices and literals cut where they are (a block's slices counted first, as
                    // any is let go of once pulled)
                    match g.ops[x.node] {
                        Op::Slice { start, .. } if start.checked_add(g.len(x)).is_none() => {
                            return invalid("a slice past 2^64");
                        }
                        Op::Slice { block, start, .. } if !g.sums.contains_key(&x) => {
                            match sizes.len() {
                                0 => blocks.release(block),
                                n => blocks.add(block, n - 1),
                            }
                            // (the slice cut is no value any more, the stack's only one of it
                            // popped: a node of no bytes, for what goes by every node, as
                            // `hashed` does, not to pull the block and let go of it once more)
                            (g.ops[x.node], g.lens[x.node]) = (Op::Literal(&[]), 0);
                            let mut at = start;
                            for &len in sizes {
                                stack.push(g.push(Op::Slice { block, start: at, len }, len));
                                at += len;
                            }
                        }
                        Op::Literal(l) if !g.sums.contains_key(&x) => {
                            let mut at = 0;
                            for &len in sizes {
                                let len = len as usize;
                                stack.push(g.push(Op::Literal(&l[at..at + len]), len as u64));
                                at += len;
                            }
                        }
                        _ => {
                            stack.extend(g.push_fan(|fan| Op::Split(x, sizes, fan), sizes.len()));
                        }
                    }
                }
                Insn::Patch(len) => {
                    let patch = stack.pop().unwrap();
                    let source = stack.pop().unwrap();
                    stack.push(g.push(Op::Patch(source, patch, len), len));
                }
                Insn::Checksum(sum) => g.sums.entry(*stack.last().unwrap()).or_default().push(sum),
            }
        }
        // (the first output made after what was dropped: the same bytes, its checksums its own)
        if !dropped.is_empty() {
            let first = stack[0];
            dropped.push(first);
            let w = g.push(Op::Concat(dropped), g.len(first));
            if let Some(sums) = g.sums.remove(&first) {
                g.sums.insert(w, sums);
            }
            stack[0] = w;
        }
        g.roots = stack;
        Ok(g)
    }

    /// A node of a single output of `len` bytes (or of several, then of none): its value.
    pub(super) fn push(&mut self, op: Op<'p, 'a>, len: u64) -> Val {
        self.ops.push(op);
        self.lens.push(len);
        Val { node: self.ops.len() - 1, out: 0 }
    }

    /// A node of `n` outputs, `op` of the state it gets for them: its outputs.
    pub(super) fn push_fan(&mut self, op: impl FnOnce(usize) -> Op<'p, 'a>, n: usize) -> Vec<Val> {
        let node = self.ops.len();
        self.fans += 1;
        self.push(op(self.fans - 1), 0);
        (0..n).map(|out| Val { node, out }).collect()
    }

    pub(super) fn len(&self, v: Val) -> u64 {
        match self.ops[v.node] {
            Op::Apply(a, _, Some(_)) => a.sizes()[v.out],
            Op::Split(_, sizes, _) => sizes[v.out],
            _ => self.lens[v.node],
        }
    }

    /// The lengths of `parts` and `base`, added up: None past 2^64 (lengths an archive tells).
    pub(super) fn sum(&self, parts: &[Val], base: u64) -> Option<u64> {
        parts.iter().try_fold(base, |n, &v| n.checked_add(self.len(v)))
    }
}
