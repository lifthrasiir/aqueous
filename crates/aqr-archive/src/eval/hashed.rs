use super::*;

/// The content hashes of the outputs of program `p` (each with the checksums Checksum
/// instructions take of it), running a module only where they are not told otherwise: of
/// literals and slices by their bytes (the blocks decoded a few at a time, each once), of
/// concatenations, packed byte sequences and splits by those of their items, and of applications
/// by `records` (of their modules as `identify` tells them, of the hashes of their inputs). A
/// value whose hash is not told so, but is needed (an input of an application, an output), is
/// evaluated (the blocks it slices decoded again, of `raw`), its hash made as it is pulled, and
/// an application evaluated so told to `records` ([`Records::learn`]). None where a value but an
/// output has a checksum.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hashed(
    p: &Program,
    env: &Env,
    contents: &Contents,
    raw: &[(&[u8], bool, Option<usize>)],
    dictionaries: &[dict::Dictionary],
    records: &dyn Records,
    identify: &dyn Fn(&[u8]) -> Option<String>,
    threads: usize,
) -> Decoded<Option<Vec<Hashed>>> {
    let g = Graph::of(p, contents)?;
    if g.sums.keys().any(|v| !g.roots.contains(v)) {
        return Ok(None);
    }
    // the slices hashed by block: those of blocks stored as they are in place, on up to
    // `threads` threads; then the others', each block decoded once and let go of as its slices
    // are hashed, `eval:ahead-blocks` at once
    let mut by_block: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (n, op) in g.ops.iter().enumerate() {
        if let Op::Slice { block, .. } = *op {
            by_block.entry(block).or_default().push(n);
        }
    }
    let by_block: Vec<(usize, Vec<usize>)> = by_block.into_iter().collect();
    let of_block = |k: usize, d: &[u8]| -> Decoded<Vec<(usize, Ch)>> {
        let (block, ref nodes) = by_block[k];
        let mut out = Vec::with_capacity(nodes.len());
        for &n in nodes {
            let Op::Slice { start, len, .. } = g.ops[n] else { unreachable!("a slice") };
            contents.release(block);
            let r = slice_range(start, len, d.len())?;
            out.push((n, Ch::of(&d[r])));
        }
        Ok(out)
    };
    let stored = aqr_common::pool::par_map(by_block.len(), threads.max(1), |k| {
        let d = contents.stored(by_block[k].0)?;
        Some(d.and_then(|d| {
            let out = of_block(k, d);
            contents.read(d);
            out
        }))
    });
    let rest: Vec<usize> = (0..by_block.len()).filter(|&k| stored[k].is_none()).collect();
    let decoded = aqr_common::pool::par_map(rest.len(), threads.clamp(1, AHEAD_BLOCKS.get() + 1), |i| {
        let k = rest[i];
        of_block(k, &contents.block(by_block[k].0)?)
    });
    let mut sliced: HashMap<usize, Ch> = HashMap::new();
    for h in stored.into_iter().flatten().chain(decoded) {
        sliced.extend(h?);
    }
    // what the hashes do not tell, evaluated as decoding does (the blocks decoded again)
    let runs = Runs { p, env };
    let apply = |a: Ap<'_, '_>, inputs: &[&[u8]]| runs.apply(a, inputs);
    let part = |a: Ap<'_, '_>| runs.part(a);
    let apply_part =
        |a: Ap<'_, '_>, ins: &mut [&mut dyn PartIn], outs: &mut [&mut dyn PartOut]| runs.apply_part(a, ins, outs);
    let fresh = Fresh { raw, dictionaries, cache: Mutex::default(), decoded: Condvar::new() };
    let ev = Eval {
        g: &g,
        apply: &apply,
        part: &part,
        apply_part: &apply_part,
        blocks: &fresh,
        // (none: each value evaluated is of an evaluation of its own, [`apart`])
        fans: Vec::new(),
        threads: Threads::default(),
        kept: None,
    };
    let names: Vec<Option<String>> =
        p.modules.iter().map(|&m| env.modules[m].src.wasm(env.runner).ok().and_then(identify)).collect();
    let key = |a: &Apply, ins: &[Ch]| -> Option<u128> {
        let name = names[a.module].as_deref()?;
        let res: Vec<Ch> = a.resources.iter().map(|&i| Ch::of(&env.resources[p.resources[i]].resource)).collect();
        Some(record_key(name, a.params, &res, ins, &a.output_sizes))
    };
    let told = |p: &[Ch], sizes: &[u64]| -> Option<Vec<Vec<Ch>>> {
        let pieces = records.outputs(crate::chash::split_key(joined(p), sizes))?;
        (pieces.len() == sizes.len() && pieces.iter().zip(sizes).all(|(c, &n)| c.len() == n))
            .then(|| pieces.into_iter().map(|c| vec![c]).collect())
    };
    let mut h = Hashing {
        at: At { ev: &ev, ahead: None },
        vals: Vec::with_capacity(g.ops.len()),
        records,
        key: &key,
        made: HashMap::new(),
        pieces: HashMap::new(),
    };
    for (n, op) in g.ops.iter().enumerate() {
        let outs = match *op {
            Op::Apply(_, _, Some(_)) | Op::Split(..) => g.out_count(n),
            _ => 1,
        };
        let get = |vals: &[Vec<Option<Vec<Ch>>>], v: Val| vals[v.node][v.out].clone();
        let made: Vec<Option<Vec<Ch>>> = match *op {
            Op::Literal(l) => vec![Some(vec![Ch::of(l)])],
            Op::Slice { .. } => vec![Some(vec![sliced[&n]])],
            // (a patch of no bytes, whatever its source: a value dropped, no part of any output)
            Op::Patch(_, _, 0) => vec![Some(Vec::new())],
            Op::Absent | Op::Patch(..) => vec![None],
            Op::Concat(ref items) => {
                vec![items.iter().map(|&v| get(&h.vals, v)).collect::<Option<Vec<_>>>().map(|p| p.concat())]
            }
            Op::Pack(ref items) => {
                let mut head = Vec::new();
                packed::put_header(&mut head, items.iter().map(|&v| g.len(v)));
                let items = items.iter().map(|&v| get(&h.vals, v)).collect::<Option<Vec<_>>>();
                vec![items.map(|p| [vec![Ch::of(&head)], p.concat()].concat())]
            }
            // (cut where its pieces are, else as the records tell of a Split of its hash)
            Op::Split(x, sizes, _) => match get(&h.vals, x).and_then(|p| cut(&p, sizes).or_else(|| told(&p, sizes))) {
                Some(pieces) => pieces.into_iter().map(Some).collect(),
                None => vec![None; outs],
            },
            Op::Apply(Ap::One(_) | Ap::Shared(_), ..) => vec![None; outs],
            Op::Apply(Ap::Block(a), ref inputs, fan) => {
                h.vals.push(vec![None; outs]);
                // (the inputs' hashes, made where they are not told)
                let mut ins = Vec::with_capacity(inputs.len());
                for &v in inputs {
                    ins.push(h.need(v)?);
                }
                h.vals.pop();
                let told = key(a, &ins).and_then(|k| records.told(k, a.memory_limit, &a.task_limits));
                match (told, fan) {
                    (Some(pieces), Some(_))
                        if pieces.len() == outs && pieces.iter().zip(&a.output_sizes).all(|(c, &n)| c.len() == n) =>
                    {
                        pieces.into_iter().map(|c| Some(vec![c])).collect()
                    }
                    (Some(pieces), None) if joined(&pieces).len() == a.output_sizes[0] => vec![Some(pieces)],
                    _ => vec![None; outs],
                }
            }
        };
        h.vals.push(made);
    }
    h.ahead(threads);
    let roots = g.roots.iter().map(|&r| Ok((h.need(r)?, g.sums.get(&r).cloned().unwrap_or_default())));
    roots.collect::<Decoded<Vec<_>>>().map(Some)
}

/// The hash of pieces of hashes put together.
fn joined(pieces: &[Ch]) -> Ch {
    pieces.iter().fold(Ch::EMPTY, |h, &c| h.cat(c))
}

impl Graph<'_, '_> {
    /// The outputs of node `n`.
    fn out_count(&self, n: usize) -> usize {
        match self.ops[n] {
            Op::Apply(a, _, Some(_)) => a.sizes().len(),
            Op::Split(_, sizes, _) => sizes.len(),
            _ => 1,
        }
    }

    /// The slices of each block that values `from` pull, evaluated (at most: a Split's input is
    /// pulled only as far as its outputs pulled reach), each node of several outputs pulling its
    /// inputs once.
    fn slices_of(&self, from: &[Val]) -> HashMap<usize, usize> {
        let mut out = HashMap::new();
        let mut fans = HashSet::new();
        let mut todo: Vec<usize> = from.iter().map(|v| v.node).collect();
        while let Some(n) = todo.pop() {
            match self.ops[n] {
                Op::Slice { block, .. } => *out.entry(block).or_insert(0) += 1,
                Op::Literal(_) | Op::Absent => {}
                Op::Concat(ref items) | Op::Pack(ref items) => todo.extend(items.iter().map(|v| v.node)),
                Op::Apply(_, ref inputs, None) => todo.extend(inputs.iter().map(|v| v.node)),
                Op::Apply(_, ref inputs, Some(_)) if fans.insert(n) => todo.extend(inputs.iter().map(|v| v.node)),
                Op::Split(x, ..) if fans.insert(n) => todo.push(x.node),
                Op::Apply(..) | Op::Split(..) => {}
                Op::Patch(x, y, _) => todo.extend([x.node, y.node]),
            }
        }
        out
    }
}

/// The hashes of the values of a graph as they are known ([`hashed`]): each node's outputs' (as
/// pieces), those not told none, and how they are evaluated where they are needed.
struct Hashing<'r, 'e, 'a> {
    at: At<'r, 'e, 'a>,
    vals: Vec<Vec<Option<Vec<Ch>>>>,
    records: &'r dyn Records,
    key: &'r dyn Fn(&Apply, &[Ch]) -> Option<u128>,
    /// The hashes of values made beforehand, on threads ([`Hashing::ahead`]): of a value, and of
    /// a Split's outputs (by its node).
    made: HashMap<Val, Decoded<Ch>>,
    pieces: HashMap<usize, Decoded<Vec<Ch>>>,
}

impl Hashing<'_, '_, '_> {
    /// The hash of value `v` (of a node told already), evaluated where it is not told: a
    /// concatenation or a packed byte sequence by its items, an application of a single output
    /// by its inputs' hashes and its output (told to the records), anything else by its bytes.
    fn need(&mut self, v: Val) -> Decoded<Ch> {
        if let Some(p) = &self.vals[v.node][v.out] {
            return Ok(joined(p));
        }
        let g = self.at.ev.g;
        let h = match g.ops[v.node] {
            Op::Concat(ref items) => {
                items.iter().try_fold(Ch::EMPTY, |h, &c| Ok::<_, Failure>(h.cat(self.need(c)?)))?
            }
            Op::Pack(ref items) => {
                let mut head = Vec::new();
                packed::put_header(&mut head, items.iter().map(|&v| g.len(v)));
                items.iter().try_fold(Ch::of(&head), |h, &c| Ok::<_, Failure>(h.cat(self.need(c)?)))?
            }
            Op::Apply(Ap::Block(a), ref inputs, None) => {
                let ins = inputs.iter().map(|&i| self.need(i)).collect::<Decoded<Vec<Ch>>>()?;
                let out = match self.made.remove(&v) {
                    Some(made) => made?,
                    None => stream_at(self.at, v)?,
                };
                if let Some(k) = (self.key)(a, &ins) {
                    self.records.learn(k, &[out]);
                }
                out
            }
            Op::Split(x, sizes, _) => {
                // (all its outputs at once, by one pass over its input: pulled one by one, each
                // would hold the pieces before it, of a file in pieces all over an image)
                let pieces = match self.pieces.remove(&v.node) {
                    Some(made) => made?,
                    None => split_at(self.at, x, sizes)?,
                };
                self.records.learn(crate::chash::split_key(joined(&pieces), sizes), &pieces);
                let h = pieces[v.out];
                self.vals[v.node] = pieces.into_iter().map(|c| Some(vec![c])).collect();
                return Ok(h);
            }
            Op::Apply(_, _, Some(_)) => {
                // (all its outputs at once, by one run: pulled one by one, each would run it)
                let outs = fanned_at(self.at, v.node)?;
                let h = outs[v.out];
                self.vals[v.node] = outs.into_iter().map(|c| Some(vec![c])).collect();
                return Ok(h);
            }
            _ => match self.made.remove(&v) {
                Some(made) => made?,
                None => stream_at(self.at, v)?,
            },
        };
        self.vals[v.node][v.out] = Some(vec![h]);
        Ok(h)
    }

    /// The values the outputs need evaluated ([`Hashing::need`]: those whose hashes are not
    /// told), evaluated at once beforehand on up to `threads` threads, their hashes kept for
    /// `need` to take: an image's applications, thousands in a leaf of its own, took the verify's
    /// time one after another. (Not the outputs of an application of several: those are pulled
    /// of its state, in turn.)
    fn ahead(&mut self, threads: usize) {
        if threads < 2 {
            return;
        }
        let g = self.at.ev.g;
        let mut heavy = Vec::new();
        let mut seen = HashSet::new();
        let mut todo: Vec<Val> = g.roots.iter().rev().copied().collect();
        while let Some(v) = todo.pop() {
            if self.vals[v.node][v.out].is_some() || !seen.insert(v) {
                continue;
            }
            match g.ops[v.node] {
                Op::Concat(ref items) | Op::Pack(ref items) => todo.extend(items.iter().rev()),
                Op::Apply(Ap::Block(_), ref inputs, None) => {
                    todo.extend(inputs.iter().rev());
                    heavy.push(v);
                }
                Op::Split(..) if seen.insert(Val { node: v.node, out: usize::MAX }) => heavy.push(v),
                Op::Split(..) | Op::Apply(_, _, Some(_)) => {}
                _ => heavy.push(v),
            }
        }
        if heavy.len() < 2 {
            return;
        }
        // (by the first block each slices, so that those made at once share the blocks they decode)
        let first = |v: Val| -> usize {
            let mut todo = vec![v];
            let mut seen = HashSet::new();
            while let Some(v) = todo.pop() {
                if !seen.insert(v.node) {
                    continue;
                }
                match g.ops[v.node] {
                    Op::Slice { block, .. } => return block,
                    Op::Concat(ref items) | Op::Pack(ref items) => todo.extend(items.iter().rev()),
                    Op::Apply(_, ref inputs, _) => todo.extend(inputs.iter().rev()),
                    Op::Split(x, ..) => todo.push(x),
                    Op::Patch(x, y, _) => todo.extend([y, x]),
                    _ => {}
                }
            }
            usize::MAX
        };
        heavy.sort_by_cached_key(|&v| first(v));
        // (in batches of `eval:hash-ahead` of output at most, as each holds its output and
        // its inputs while it is made)
        let at = self.at;
        let hashed_bytes = AHEAD_HASHED_BYTES.get() as u64;
        let mut rest = &heavy[..];
        while !rest.is_empty() {
            let (mut n, mut bytes) = (0, 0);
            while n < rest.len() && (n == 0 || bytes + g.len(rest[n]) <= hashed_bytes) {
                bytes += g.len(rest[n]);
                n += 1;
            }
            let (batch, after) = rest.split_at(n);
            rest = after;
            let made = aqr_common::pool::par_map(batch.len(), threads, |k| {
                let v = batch[k];
                match g.ops[v.node] {
                    Op::Split(x, sizes, _) => Err(split_at(at, x, sizes)),
                    _ => Ok(stream_at(at, v)),
                }
            });
            for (&v, m) in batch.iter().zip(made) {
                match m {
                    Ok(h) => _ = self.made.insert(v, h),
                    Err(p) => _ = self.pieces.insert(v.node, p),
                }
            }
        }
    }
}

/// `f` run on an evaluation of its own, as `at`'s but of states of nodes of several outputs not
/// pulled yet, and of threads of its own (joined as it ends): the hashes of values evaluated in
/// turn, or at once on threads, each pulls what it is made of anew, where those of `at` would give
/// what another value pulled of them already (a Split of a value of another Split's outputs, of a
/// disk of fragmented files cut into a DMG's chunks, pulled the second again).
///
/// The blocks are kept for it while slices of them are left to be pulled of `from` (the values it
/// pulls): of a block cache of its own, the evaluation of a disk's Split decoded the blocks of
/// its files' classes again and again, in the order of the disk (50 GB of a DMG of 1.3 GB), and
/// the pieces held of them (a Split's outputs pulled out of turn) kept the copies.
fn apart<T>(at: At, from: &[Val], f: impl FnOnce(At) -> T) -> T {
    let ev = Eval {
        g: at.ev.g,
        apply: at.ev.apply,
        part: at.ev.part,
        apply_part: at.ev.apply_part,
        blocks: at.ev.blocks,
        fans: (0..at.ev.g.fans).map(|_| Mutex::new(Fan::Idle)).collect(),
        threads: Threads::default(),
        kept: Some(Mutex::new(at.ev.g.slices_of(from).into_iter().map(|(b, n)| (b, (n, None))).collect())),
    };
    let _joined = Joined(&ev);
    f(At { ev: &ev, ahead: at.ahead })
}

/// The hashes of value `x` of `at` cut into pieces of `sizes`, evaluated, as it is pulled.
fn split_at(at: At, x: Val, sizes: &[u64]) -> Decoded<Vec<Ch>> {
    apart(at, &[x], |at| {
        let mut s = at.ev.source(x);
        let mut out = Vec::with_capacity(sizes.len());
        let (mut h, mut left) = (Ch::EMPTY, sizes.first().copied().unwrap_or(0));
        let next = |h: &mut Ch, left: &mut u64, out: &mut Vec<Ch>| {
            while *left == 0 && out.len() < sizes.len() {
                out.push(std::mem::replace(h, Ch::EMPTY));
                *left = sizes.get(out.len()).copied().unwrap_or(0);
            }
        };
        next(&mut h, &mut left, &mut out);
        while let Some(c) = s.next(at)? {
            let mut c: &[u8] = &c;
            while !c.is_empty() {
                if out.len() == sizes.len() {
                    return invalid("a split of a value longer than declared");
                }
                let n = c.len().min(left as usize);
                h = h.then(&c[..n]);
                (left, c) = (left - n as u64, &c[n..]);
                next(&mut h, &mut left, &mut out);
            }
        }
        match out.len() == sizes.len() {
            true => Ok(out),
            false => invalid("a split of a value shorter than declared"),
        }
    })
}

/// The hash of value `v` of `at`, evaluated, as it is pulled.
fn stream_at(at: At, v: Val) -> Decoded<Ch> {
    apart(at, &[v], |at| hash_of(at, v))
}

/// The hashes of the outputs of application `node` of several (of `at`), evaluated, as they are
/// pulled in turn (the module run once).
fn fanned_at(at: At, node: usize) -> Decoded<Vec<Ch>> {
    let outs: Vec<Val> = (0..at.ev.g.out_count(node)).map(|out| Val { node, out }).collect();
    apart(at, &outs, |at| outs.iter().map(|&v| hash_of(at, v)).collect())
}

/// The hash of value `v`, pulled of the states of `at`.
fn hash_of(at: At, v: Val) -> Decoded<Ch> {
    let mut s = at.ev.source(v);
    let mut h = Ch::EMPTY;
    while let Some(c) = s.next(at)? {
        h = h.then(&c);
    }
    Ok(h)
}

aqr_common::zopt! {
    /// Bytes of the blocks [`Fresh`] keeps decoded (but `eval:ahead-blocks` and one, whatever their
    /// size): an image's applications on threads take their inputs of several blocks each, of many
    /// small ones (thousands, of the classes of its files), which a few were decoded again for each.
    pub(super) static FRESH_BYTES: Opt<usize> = Opt::size("eval:fresh", 512 << 20, "bytes of decoded blocks kept; no-fresh keeps only those ahead").off(0);

    /// Bytes of output at most of the values [`Hashing::ahead`] makes at once.
    pub(super) static AHEAD_HASHED_BYTES: Opt<usize> = Opt::size("eval:hash-ahead", 128 << 20, "bytes of output hashed ahead at once");
}

/// The non-leaf blocks of an archive decoded as they are asked for, again where they were let go
/// of: `raw` (data as stored, whether of Zstandard, and of a dictionary), the last few kept.
struct Fresh<'c> {
    raw: &'c [(&'c [u8], bool, Option<usize>)],
    dictionaries: &'c [dict::Dictionary],
    /// The blocks kept, the last used last, each None while it is decoded (those asking for it
    /// then waiting for it, rather than decoding it as well: of values made on threads,
    /// [`Hashing::ahead`]).
    cache: Mutex<Kept>,
    decoded: Condvar,
}

/// The blocks [`Fresh`] keeps: each its index and its data (None while it is decoded).
type Kept = VecDeque<(usize, Option<Arc<Vec<u8>>>)>;

impl Blocks for Fresh<'_> {
    fn block(&self, o: usize) -> Decoded<Arc<Vec<u8>>> {
        let mut cache = self.cache.lock().unwrap();
        while let Some(k) = cache.iter().position(|(b, _)| *b == o) {
            match cache[k].1.clone() {
                Some(d) => {
                    let hit = cache.remove(k).expect("there");
                    cache.push_back(hit);
                    return Ok(d);
                }
                None => cache = self.decoded.wait(cache).unwrap(),
            }
        }
        cache.push_back((o, None));
        drop(cache);
        let (d, zstd, dict) = self.raw[o];
        let d = decoded_with(d, zstd, true, dict.map(|d| &self.dictionaries[d])).map(Arc::new);
        let mut cache = self.cache.lock().unwrap();
        let k = cache.iter().position(|(b, _)| *b == o).expect("being decoded");
        match &d {
            Ok(d) => cache[k].1 = Some(d.clone()),
            // (asked for again: decoded again, to fail there too)
            Err(_) => _ = cache.remove(k),
        }
        // (the oldest decoded let go of, those being decoded kept: past `eval:fresh` and
        // `eval:ahead-blocks` and one)
        let (ahead_blocks, fresh) = (AHEAD_BLOCKS.get(), FRESH_BYTES.get());
        let bytes = |c: &Kept| c.iter().filter_map(|e| e.1.as_ref()).map(|d| d.len()).sum::<usize>();
        while cache.iter().filter(|e| e.1.is_some()).count() > ahead_blocks + 1 && bytes(&cache) > fresh {
            let k = cache.iter().position(|e| e.1.is_some()).expect("one decoded");
            cache.remove(k);
        }
        drop(cache);
        self.decoded.notify_all();
        d
    }

    fn release(&self, _: usize) {}

    fn add(&self, _: usize, _: usize) {}
}

/// The pieces of hashes `pieces` cut into `sizes`, where they are cut there.
fn cut(pieces: &[Ch], sizes: &[u64]) -> Option<Vec<Vec<Ch>>> {
    let mut out = Vec::with_capacity(sizes.len());
    let mut it = pieces.iter().copied().filter(|c| !c.is_empty()).peekable();
    for &n in sizes {
        let (mut got, mut these) = (0, Vec::new());
        while got < n {
            let c = it.next()?;
            got += c.len();
            these.push(c);
        }
        if got != n {
            return None;
        }
        out.push(these);
    }
    it.next().is_none().then_some(out)
}
