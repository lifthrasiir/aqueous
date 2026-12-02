use super::*;

/// The outputs of formula block `p`, with the non-leaf blocks in `contents`. Where `sink` is
/// given, they are written to it in turn as they are pulled, rather than held whole, and none
/// is returned.
pub(crate) fn run<'a>(
    p: Program<'a>,
    env: &Env,
    contents: &Contents,
    sink: Option<&mut Taker<'_>>,
    threads: usize,
) -> Decoded<Vec<Vec<u8>>> {
    let g = Graph::of(&p, contents)?;
    let runs = Runs { p: &p, env };
    let apply = |a: Ap<'_, 'a>, inputs: &[&[u8]]| runs.apply(a, inputs);
    let part = |a: Ap<'_, 'a>| runs.part(a);
    let apply_part =
        |a: Ap<'_, 'a>, ins: &mut [&mut dyn PartIn], outs: &mut [&mut dyn PartOut]| runs.apply_part(a, ins, outs);
    let ev = Eval {
        g: &g,
        apply: &apply,
        part: &part,
        apply_part: &apply_part,
        blocks: contents,
        fans: (0..g.fans).map(|_| Mutex::new(Fan::Idle)).collect(),
        threads: Threads::default(),
        kept: None,
    };
    // (the threads of part modules let go of and joined before what they borrow goes)
    let _joined = Joined(&ev);
    emit(&g, &ev, Some(contents), sink, threads)
}

/// The outputs of graph `g` evaluated by `ev` (of the non-leaf blocks in `contents` where it
/// slices any), written to `sink` where given as [`run`] writes them.
pub(super) fn emit<'e, 'a>(
    g: &'e Graph<'e, 'a>,
    ev: &Eval<'e, 'a>,
    contents: Option<&Contents>,
    sink: Option<&mut Taker<'_>>,
    threads: usize,
) -> Decoded<Vec<Vec<u8>>> {
    let Some(sink) = sink else {
        return blocks_ahead(g, contents, |ahead| {
            let at = At { ev, ahead };
            g.roots.iter().map(|&r| whole(at, r).map(Whole::into_vec)).collect()
        });
    };
    // the parts of each output, through its concatenations (but those a Checksum instruction
    // covers, which are pulled as they are: the output's own hashed as it is written), and the
    // applications among them, made ahead
    let roots: Vec<(Vec<Val>, bool)> = g.roots.iter().map(|&r| parts_of(g, r)).collect();
    let heavy: Vec<(Val, u64)> = roots
        .iter()
        .flat_map(|(parts, _)| parts)
        .filter(|&&v| ev.made_whole(v) || ev.made_streamed(v))
        .map(|&v| (v, g.len(v)))
        .collect();
    let slots: Vec<Waited<Option<Decoded<Ahead>>>> = heavy.iter().map(|_| Waited::new(None)).collect();
    let mut emit = |parts: Option<&PartsAhead<'_, '_, '_, 'a>>| -> Decoded<Vec<Vec<u8>>> {
        blocks_ahead(g, contents, |ahead| {
            let at = At { ev, ahead };
            let mut k = 0;
            for (&r, (of, own)) in g.roots.iter().zip(&roots) {
                write(at, r, of, *own, &mut *sink, parts, &mut k)?;
            }
            Ok(Vec::new())
        })
    };
    if threads < 2 || heavy.len() < 2 {
        return emit(None);
    }
    aqr_common::pool::scope(threads.min(AHEAD_PARTS.get()), |s| {
        let parts = (s.workers() > 0).then(|| PartsAhead {
            scope: s,
            ev,
            heavy: &heavy,
            slots: &slots,
            spawned: Cell::new(0),
            running: Arc::default(),
            queues: RefCell::default(),
        });
        emit(parts.as_ref())
    })
}

/// The parts of output `r`, through its concatenations but those a Checksum instruction covers,
/// in order: and whether its own checksum is to be checked as they are written (where it is a
/// concatenation gone through).
fn parts_of(g: &Graph, r: Val) -> (Vec<Val>, bool) {
    let through = |v: Val| matches!(g.ops[v.node], Op::Concat(_));
    if !through(r) {
        return (vec![r], false);
    }
    let (mut parts, mut todo) = (Vec::new(), vec![r]);
    while let Some(v) = todo.pop() {
        match &g.ops[v.node] {
            Op::Concat(items) if v == r || (through(v) && !g.sums.contains_key(&v)) => todo.extend(items.iter().rev()),
            _ => parts.push(v),
        }
    }
    (parts, g.sums.contains_key(&r))
}

/// Output `r` written to `sink` by its `parts` ([`parts_of`]), its checksum checked where `own`:
/// the applications among them (the `k`th onwards of those of all outputs) taken of `ahead`
/// where given.
fn write(
    at: At,
    r: Val,
    parts: &[Val],
    own: bool,
    sink: &mut Taker,
    ahead: Option<&PartsAhead>,
    k: &mut usize,
) -> Decoded<()> {
    let mut hash = own.then(|| Xxh64::new(0));
    let mut put = |d: &[u8]| {
        if let Some(h) = &mut hash {
            h.update(d);
        }
        sink(d)
    };
    for &v in parts {
        if at.ev.made_whole(v) || at.ev.made_streamed(v) {
            *k += 1;
            if let Some(a) = ahead {
                match a.take(*k - 1)? {
                    Ahead::Bytes(d) => put(&d)?,
                    Ahead::Queue(q) => {
                        while let Some(c) = q.pop()? {
                            put(&c)?;
                        }
                    }
                    Ahead::Here => {
                        let mut s = at.ev.source(v);
                        while let Some(c) = s.next(at)? {
                            put(&c)?;
                        }
                    }
                }
                continue;
            }
        }
        let mut s = at.ev.source(v);
        while let Some(c) = s.next(at)? {
            put(&c)?;
        }
    }
    match hash {
        Some(h) if at.ev.g.sums[&r].iter().any(|&s| !sum_holds(h.digest(), s)) => invalid("output checksum mismatch"),
        _ => Ok(()),
    }
}

/// The applications among the parts of the outputs, evaluated ahead ([`run`]): each its value
/// and length, its bytes once made (a whole module's on a worker of `scope`; a part module's
/// output queued whole as it is made, on a thread of its own), and those spawned so far.
struct PartsAhead<'s, 'env, 'e, 'a> {
    scope: &'s aqr_common::pool::Scope<'s, 'env>,
    ev: &'s Eval<'e, 'a>,
    heavy: &'s [(Val, u64)],
    /// Each told of its part made ahead.
    slots: &'s [Waited<Option<Decoded<Ahead>>>],
    spawned: Cell<usize>,
    running: Arc<AtomicUsize>,
    /// The queues of the part modules started, to count those still at work.
    queues: RefCell<Vec<Arc<Queue>>>,
}

/// A part made ahead of its turn to be written.
enum Ahead {
    /// A whole module's output.
    Bytes(Vec<u8>),
    /// A part module's output, as it is made.
    Queue(Arc<Queue>),
    /// Not made ahead: to be pulled now.
    Here,
}

impl PartsAhead<'_, '_, '_, '_> {
    /// Part `k` (taken in order): made ahead and waited for, else to be made now; the parts
    /// after it started while the pool's workers are free and what they hold is within
    /// `eval:ahead-part-bytes`.
    fn take(&self, k: usize) -> Decoded<Ahead> {
        let here = k >= self.spawned.get();
        let mut next = self.spawned.get().max(k + 1);
        // (the bytes of those made ahead and not yet taken)
        let mut held: u64 = self.heavy[k + 1..next].iter().map(|h| h.1).sum();
        let part_bytes = AHEAD_PART_BYTES.get() as u64;
        while next < self.heavy.len()
            && self.running() < self.scope.workers()
            && (next == k + 1 || held + self.heavy[next].1 <= part_bytes)
        {
            let (v, len) = self.heavy[next];
            held += len;
            if self.ev.made_streamed(v) {
                // (its queue holds all of it, in memory as the bound above goes: it never waits)
                let q = start(At { ev: self.ev, ahead: None }, v.node, (len as usize).max(1), len as usize).pop();
                let q = q.expect("an output");
                self.queues.borrow_mut().push(q.clone());
                *self.slots[next].lock().unwrap() = Some(Ok(Ahead::Queue(q)));
            } else {
                let (ev, slot, running) = (self.ev, &self.slots[next], self.running.clone());
                running.fetch_add(1, Ordering::Relaxed);
                self.scope.spawn(move || {
                    let d = whole(At { ev, ahead: None }, v).map(|w| Ahead::Bytes(w.into_vec()));
                    *slot.lock().unwrap() = Some(d);
                    running.fetch_sub(1, Ordering::Relaxed);
                    slot.notify_all();
                });
            }
            next += 1;
        }
        self.spawned.set(next);
        if here {
            return match self.ev.made_streamed(self.heavy[k].0) {
                true => Ok(Ahead::Here),
                false => whole(At { ev: self.ev, ahead: None }, self.heavy[k].0).map(|w| Ahead::Bytes(w.into_vec())),
            };
        }
        let mut d = self.slots[k].lock().unwrap();
        loop {
            if let Some(d) = d.take() {
                return d;
            }
            d = self.slots[k].wait(d).unwrap();
        }
    }

    /// The applications ahead at work: whole modules' and part modules' not yet done.
    fn running(&self) -> usize {
        let mut queues = self.queues.borrow_mut();
        queues.retain(|q| !q.over());
        self.running.load(Ordering::Relaxed) + queues.len()
    }
}

/// `f` given what to tell of each block as it is first sliced, by which the blocks after it (in
/// the order `g` first slices them) are decoded ahead on workers of the pool where they are
/// free, `eval:ahead-blocks` at most at once.
fn blocks_ahead<R>(g: &Graph, contents: Option<&Contents>, f: impl FnOnce(Option<&(dyn Fn(usize) + Sync)>) -> R) -> R {
    let Some(contents) = contents else { return f(None) };
    let mut firsts: Vec<usize> = Vec::new();
    let mut first_at: HashMap<usize, usize> = HashMap::new();
    for op in &g.ops {
        if let &Op::Slice { block, .. } = op {
            first_at.entry(block).or_insert_with(|| {
                firsts.push(block);
                firsts.len() - 1
            });
        }
    }
    if firsts.len() < 2 {
        return f(None);
    }
    let (next, running) = (AtomicUsize::new(1), Arc::new(AtomicUsize::new(0)));
    let ahead = AHEAD_BLOCKS.get();
    aqr_common::pool::scope(ahead, |s| {
        if s.workers() == 0 {
            return f(None);
        }
        let tell = |o: usize| {
            let Some(&at) = first_at.get(&o) else { return };
            // (those after the block first sliced now, as workers are free)
            let mut n = next.load(Ordering::Relaxed).max(at + 1);
            while n < firsts.len() && n <= at + ahead && running.load(Ordering::Relaxed) < s.workers() {
                let (b, running) = (firsts[n], running.clone());
                running.fetch_add(1, Ordering::Relaxed);
                s.spawn(move || {
                    contents.ahead(b);
                    running.fetch_sub(1, Ordering::Relaxed);
                });
                n += 1;
            }
            next.store(n, Ordering::Relaxed);
        };
        f(Some(&tell))
    })
}

/// The default of `eval:held`.
#[cfg(not(test))]
const HELD_DEFAULT: usize = 64 << 20;
#[cfg(test)]
const HELD_DEFAULT: usize = 1 << 20;

aqr_common::zopt! {
    /// Bytes the queue of a part module's application's output holds at most before the module
    /// waits for them to be pulled, where it is its only output (else all: see [`Fan`]).
    pub(super) static QUEUE_BYTES: Opt<usize> = Opt::size("eval:queue", 16 << 20, "bytes a part module's output queue holds before the module waits");

    /// Bytes held at most in memory of what an output of several of a node is pulled out of its
    /// turn (a queue's, or a split's), the rest in a file ([`Spool`]).
    pub(super) static HELD_BYTES: Opt<usize> = Opt::size("eval:held", HELD_DEFAULT, "bytes of outputs pulled out of turn held in memory, the rest spooled");
}

/// The pieces of an output of a Split pulled out of its turn: shared, until they are more than
/// `eval:held`; the rest copied to a spool.
#[derive(Default)]
pub(super) struct Held<'a> {
    pieces: VecDeque<Chunk<'a>>,
    bytes: usize,
    spool: Option<Spool>,
}

impl<'a> Held<'a> {
    pub(super) fn push(&mut self, c: Chunk<'a>) -> Decoded<()> {
        match &mut self.spool {
            None if self.bytes + c.len() <= HELD_BYTES.get() => {
                self.bytes += c.len();
                self.pieces.push_back(c);
                Ok(())
            }
            s => s.get_or_insert_with(|| Spool::new(0)).push(&c).map_err(spooled),
        }
    }

    pub(super) fn pop(&mut self) -> Decoded<Option<Chunk<'a>>> {
        if let Some(c) = self.pieces.pop_front() {
            self.bytes -= c.len();
            return Ok(Some(c));
        }
        match &mut self.spool {
            Some(s) => s.pop().map(|p| p.map(Chunk::owned)).map_err(spooled),
            None => Ok(None),
        }
    }
}

/// A failure of a spool's file.
pub(super) fn spooled(e: std::io::Error) -> Failure {
    Failure::Resource(format!("a file of bytes held: {e}"))
}
