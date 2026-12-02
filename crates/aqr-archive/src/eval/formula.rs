use super::*;

impl<'f> Graph<'f, 'f> {
    /// The graph of formula `f` (its outputs checked to be taken once): its slices literals of the
    /// bytes of its streams; each application of several outputs a node before what takes them,
    /// one of a single output split as a formula block has it (a Split instruction).
    fn of_formula(f: &'f aqr_formula::Formula) -> aqr_formula::Result<Self> {
        f.check_outputs()?;
        let mut g = Graph { ops: Vec::new(), lens: Vec::new(), fans: 0, sums: HashMap::new(), roots: Vec::new() };
        let mut outputs: Vec<Vec<Val>> = Vec::with_capacity(f.shared.len());
        for s in &f.shared {
            let inputs = s.inputs().iter().map(|n| g.node(f, n, &outputs)).collect::<aqr_formula::Result<Vec<_>>>()?;
            let n = s.sizes.len();
            let vals = match (s.split, &s.of) {
                (_, aqr_formula::Of::Patch { len, .. }) => {
                    let p = g.push(Op::Patch(inputs[0], inputs[1], *len), *len);
                    g.push_fan(|fan| Op::Split(p, &s.sizes, fan), n)
                }
                (_, aqr_formula::Of::Node(_)) => g.push_fan(|fan| Op::Split(inputs[0], &s.sizes, fan), n),
                (true, aqr_formula::Of::Apply(a)) => {
                    let a = g.push(Op::Apply(Ap::Shared(s), inputs, None), a.len);
                    g.push_fan(|fan| Op::Split(a, &s.sizes, fan), n)
                }
                (false, aqr_formula::Of::Apply(_)) => g.push_fan(|fan| Op::Apply(Ap::Shared(s), inputs, Some(fan)), n),
            };
            outputs.push(vals);
        }
        let root = g.node(f, &f.root, &outputs)?;
        g.roots = vec![root];
        Ok(g)
    }

    /// The value of node `n` of formula `f`, of the `outputs` of its applications of several.
    fn node(
        &mut self,
        f: &'f aqr_formula::Formula,
        n: &'f aqr_formula::Node,
        outputs: &[Vec<Val>],
    ) -> aqr_formula::Result<Val> {
        use aqr_formula::{Error, Node};
        Ok(match n {
            &Node::Slice { stream, start, len } => {
                let s = f.streams.get(stream).ok_or_else(|| Error::new(format!("no stream #{stream}")))?;
                if s.data.sunk_in().is_some() || s.data.is_lazy() {
                    return Ok(self.push(Op::Absent, len));
                }
                let d = usize::try_from(start)
                    .ok()
                    .zip(usize::try_from(len).ok())
                    .and_then(|(a, l)| s.data.get(a..a.checked_add(l)?))
                    .ok_or_else(|| Error::new(format!("slice [{start}, +{len}) out of stream #{stream}")))?;
                self.push(Op::Literal(d), len)
            }
            Node::Concat(ns) => {
                let items = ns.iter().map(|n| self.node(f, n, outputs)).collect::<aqr_formula::Result<Vec<_>>>()?;
                let len = self.sum(&items, 0).ok_or_else(|| Error::new("a length past 2^64"))?;
                self.push(Op::Concat(items), len)
            }
            Node::Pack(ns) => {
                let items = ns.iter().map(|n| self.node(f, n, outputs)).collect::<aqr_formula::Result<Vec<_>>>()?;
                let len = self
                    .sum(&items, packed::header_len(items.len()))
                    .ok_or_else(|| Error::new("a length past 2^64"))?;
                self.push(Op::Pack(items), len)
            }
            Node::Apply(a) => {
                let inputs =
                    a.inputs.iter().map(|n| self.node(f, n, outputs)).collect::<aqr_formula::Result<Vec<_>>>()?;
                self.push(Op::Apply(Ap::One(a), inputs, None), a.len)
            }
            &Node::Output { shared, index, .. } => outputs[shared][index],
            Node::ModuleBytes(_, d) => self.push(Op::Literal(d), d.len() as u64),
            Node::ResourceBytes(r) => {
                let d = r.stored_data().ok_or_else(|| Error::new("the bytes of a resource not stored"))?;
                self.push(Op::Literal(d), d.len() as u64)
            }
            Node::Patch(p) => {
                let (source, patch) = (self.node(f, &p.source, outputs)?, self.node(f, &p.patch, outputs)?);
                self.push(Op::Patch(source, patch, p.len), p.len)
            }
            Node::Drop(n) => {
                let x = self.node(f, n, outputs)?;
                let empty = self.push(Op::Literal(&EMPTY_PATCH), EMPTY_PATCH.len() as u64);
                self.push(Op::Patch(x, empty, 0), 0)
            }
            // (chosen before the formula is evaluated: [`aqr_formula::Formula::resolve`])
            Node::Either(_) => return Err(Error::new("an alternative not resolved")),
        })
    }
}

/// What takes the output of a formula as it is evaluated ([`eval_formula`]).
pub(crate) type FormulaSink<'s> = dyn FnMut(&[u8]) -> aqr_formula::Result<()> + 's;

/// No blocks: a formula's graph slices none.
struct NoBlocks;

impl Blocks for NoBlocks {
    fn block(&self, _: usize) -> Decoded<Arc<Vec<u8>>> {
        invalid("a block of a formula")
    }

    fn release(&self, _: usize) {}

    fn add(&self, _: usize, _: usize) {}
}

/// `go` given the graph of formula `f` and its evaluation, its modules run by `m` (whole: of an
/// application of several outputs split, by [`crate::Modules::apply_shared`], its pieces put
/// together, so that what records them has their pieces), its threads joined after.
fn with_formula<M: crate::Modules + Sync, R>(
    f: &aqr_formula::Formula,
    m: &M,
    go: impl FnOnce(&Eval) -> aqr_formula::Result<R>,
) -> aqr_formula::Result<R> {
    use aqr_formula::Error;
    let g = Graph::of_formula(f)?;
    let failed = |e: Error| Failure::Invalid(e.0);
    let apply = |a: Ap<'_, '_>, inputs: &[&[u8]]| -> Decoded<Vec<Vec<u8>>> {
        match a {
            Ap::One(a) => m.apply(a, inputs).map(|o| vec![o]).map_err(failed),
            Ap::Shared(s) if s.split => m.apply_shared(s, inputs).map(|p| vec![p.concat()]).map_err(failed),
            Ap::Shared(s) => m.apply_shared(s, inputs).map_err(failed),
            Ap::Block(_) => unreachable!("of a formula"),
        }
        .and_then(|outs| {
            match outs.len() == a.sizes().len() && outs.iter().zip(a.sizes()).all(|(o, &n)| o.len() as u64 == n) {
                true => Ok(outs),
                false => invalid("outputs of other sizes than declared"),
            }
        })
    };
    // (an application of a single output that `m` applies as a part module: its inputs pulled and
    // its output queued, on a thread of its own, none of them gathered)
    let part_module = |a: Ap<'_, '_>| matches!(a, Ap::One(a) if m.is_part(a));
    let apply_part = |a: Ap<'_, '_>, ins: &mut [&mut dyn PartIn], outs: &mut [&mut dyn PartOut]| -> Decoded<()> {
        match (a, outs) {
            (Ap::One(a), [out]) => m.apply_part(a, ins, &mut **out).map_err(failed),
            _ => unreachable!("an application of a single output of a formula"),
        }
    };
    let ev = Eval {
        g: &g,
        apply: &apply,
        part: &part_module,
        apply_part: &apply_part,
        blocks: &NoBlocks,
        fans: (0..g.fans).map(|_| Mutex::new(Fan::Idle)).collect(),
        threads: Threads::default(),
        kept: None,
    };
    let _joined = Joined(&ev);
    go(&ev)
}

/// A failure of the evaluation as a formula's.
fn formula_error(f: Failure) -> aqr_formula::Error {
    match f {
        Failure::Invalid(m) | Failure::Resource(m) | Failure::Decryption(m) => aqr_formula::Error::new(m),
        f => aqr_formula::Error::new(format!("{f:?}")),
    }
}

/// The output of formula `f`, its modules run by `m` ([`with_formula`]), written to `part` in
/// pieces as it is pulled where given (and none returned), its applications among what its
/// output concatenates made ahead on up to `threads` threads.
pub(crate) fn eval_formula<M: crate::Modules + Sync>(
    f: &aqr_formula::Formula,
    m: &M,
    part: Option<&mut FormulaSink<'_>>,
    threads: usize,
) -> aqr_formula::Result<Vec<u8>> {
    with_formula(f, m, |ev| match part {
        None => emit(ev.g, ev, None, None, threads).map_err(formula_error).map(|mut o| o.pop().unwrap_or_default()),
        Some(part) => {
            // (the callback's failure told apart from the evaluation's)
            let mut given: Option<aqr_formula::Error> = None;
            let mut take = |d: &[u8]| part(d).map_err(|e| Failure::Invalid(given.insert(e).0.clone()));
            match emit(ev.g, ev, None, Some(&mut take), threads) {
                Ok(_) => Ok(Vec::new()),
                Err(f) => Err(given.take().unwrap_or_else(|| formula_error(f))),
            }
        }
    })
}

/// What `limit` gives of each application of formula `f` in `order`, given its outputs' sizes as
/// the decoder has them (one output of an application split) and its inputs made (by `m`) only as
/// it asks for them: None where it gives none, or an input asked for cannot be made.
pub(crate) fn limits_of<M: crate::Modules + Sync>(
    f: &aqr_formula::Formula,
    m: &M,
    order: &[&aqr_formula::Apply],
    limit: &crate::evaluate::Limit<'_>,
) -> aqr_formula::Result<Vec<Option<aqr_formula::Plan>>> {
    with_formula(f, m, |ev| {
        let g = ev.g;
        // (the node of each application, by its address)
        let mut node_of: HashMap<usize, usize> = HashMap::new();
        for (n, op) in g.ops.iter().enumerate() {
            match *op {
                Op::Apply(Ap::One(a), ..) => _ = node_of.insert(a as *const aqr_formula::Apply as usize, n),
                Op::Apply(Ap::Shared(s), ..) => {
                    _ = node_of.insert(s.apply().map_or(0, |a| a as *const aqr_formula::Apply as usize), n)
                }
                _ => {}
            }
        }
        let at = At { ev, ahead: None };
        Ok(order
            .iter()
            .map(|&a| {
                let n = *node_of.get(&(a as *const aqr_formula::Apply as usize))?;
                let Op::Apply(ap, ref inputs, _) = g.ops[n] else { unreachable!("an application") };
                let made: Vec<std::cell::OnceCell<Option<Vec<u8>>>> =
                    inputs.iter().map(|_| Default::default()).collect();
                limit(a, ap.sizes(), &Asked { at, inputs, made })
            })
            .collect())
    })
}

/// The inputs of an application made as they are asked for ([`limits_of`]).
struct Asked<'r, 'e, 'a> {
    at: At<'r, 'e, 'a>,
    inputs: &'r [Val],
    made: Vec<std::cell::OnceCell<Option<Vec<u8>>>>,
}

impl aqr_formula::Contents for Asked<'_, '_, '_> {
    fn input(&self, k: usize) -> Option<&[u8]> {
        let v = *self.inputs.get(k)?;
        self.made[k].get_or_init(|| whole(self.at, v).ok().map(Whole::into_vec)).as_deref()
    }
}
