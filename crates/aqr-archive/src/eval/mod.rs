//! Formula blocks evaluated as streams of their values. A program is read as a graph of
//! values: each is taken once, as the stack machine has no Dup, so that only applications of
//! several outputs and Split instructions fork it. Each output is pulled from the graph a piece at a time, and each value is made as it is
//! first pulled:
//!
//! - a concatenation or a packed byte sequence is not made whole, its items pulled in turn;
//! - a slice is of its block, shared (a Split of a slice or a literal is cut where it is);
//! - an application takes its inputs whole and gives its outputs (of a whole module: the spec's
//!   part modules are applied the same way for now, their windows all of their data);
//! - the outputs of a node of several are each pulled by itself, those pulled out of turn held
//!   until they are (beyond a bound, in a file);
//! - a value a Checksum instruction covers is hashed as it is pulled, and checked at its end.
//!
//! Written out ([`run`] with a sink), the parts of each output, through its concatenations, are
//! written in turn, those made by applications made ahead (a whole module's on workers of the
//! pool, a part module's on a thread of its own, its output queued until written, within the
//! bound of the bytes held ahead); the blocks are decoded ahead of their first slice as they are.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Condvar;

use super::spool::Spool;
use super::*;
use crate::chash::{Ch, Hashed, Records, record_key};

/// A value of a program: output `out` of node `node`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Val {
    node: usize,
    out: usize,
}

/// An application of a graph: an Apply instruction of a formula block, or an application of a
/// [`aqr_formula::Formula`] (of a single output, or of several of its `shared`, as a Split of an
/// application of one where its outputs are split).
#[derive(Clone, Copy)]
enum Ap<'p, 'a> {
    Block(&'p Apply<'a>),
    One(&'p aqr_formula::Apply),
    Shared(&'p aqr_formula::Shared),
}

/// The Apply instruction of application `a` of a formula block.
fn block<'p, 'a>(a: Ap<'p, 'a>) -> &'p Apply<'a> {
    match a {
        Ap::Block(a) => a,
        _ => unreachable!("of a formula block"),
    }
}

/// How the Apply instructions of formula block `p` are run, in `env`.
struct Runs<'r, 'a, 'x, 'n> {
    p: &'r Program<'a>,
    env: &'r Env<'x, 'n>,
}

impl Runs<'_, '_, '_, '_> {
    /// The resources application `a` takes.
    fn resources(&self, a: &Apply) -> Vec<Resource> {
        a.resources.iter().map(|&i| self.env.resources[self.p.resources[i]].resource.clone()).collect()
    }

    /// The module application `a` runs, loaded once.
    fn loaded(&self, a: &Apply) -> Decoded<&dyn Loaded> {
        let (p, env) = (self.p, self.env);
        let m = p.modules[a.module];
        let w = env.modules[m].src.wasm(env.runner)?;
        env.loaded[m].get_or_init(|| env.runner.load(w)).as_ref().map(|l| &**l).map_err(Failure::clone)
    }

    fn apply(&self, a: Ap<'_, '_>, inputs: &[&[u8]]) -> Decoded<Vec<Vec<u8>>> {
        let a = block(a);
        super::apply(self.env, self.p.modules[a.module], a, inputs, &self.resources(a))
    }

    fn part(&self, a: Ap<'_, '_>) -> bool {
        let a = block(a);
        self.loaded(a).is_ok_and(|l| l.is_part_of(&a.output_sizes))
    }

    fn apply_part(&self, a: Ap<'_, '_>, ins: &mut [&mut dyn PartIn], outs: &mut [&mut dyn PartOut]) -> Decoded<()> {
        let a = block(a);
        super::within_limit(a, self.p.modules[a.module])?;
        let l = self.loaded(a)?;
        l.apply_part(a.params, &self.resources(a), ins, outs, &a.output_sizes, a.memory_limit, &a.task_limits)
    }
}

impl<'p> Ap<'p, '_> {
    /// The sizes of its outputs.
    fn sizes(&self) -> &'p [u64] {
        match *self {
            Ap::Block(a) => &a.output_sizes,
            Ap::One(a) => std::slice::from_ref(&a.len),
            Ap::Shared(s) if s.split => std::slice::from_ref(s.apply().map_or(&0, |a| &a.len)),
            Ap::Shared(s) => &s.sizes,
        }
    }
}

/// What a node of the graph makes: of an instruction, or a piece of a Split of a slice or a
/// literal. Of several outputs, it has the index of its state among the evaluation's ([`Fan`]).
enum Op<'p, 'a> {
    Literal(&'a [u8]),
    /// Of a formula's stream not at hand (sunk, or not made): failing where it is pulled.
    Absent,
    /// Of a non-leaf block, by its ordinal among all.
    Slice {
        block: usize,
        start: u64,
        len: u64,
    },
    Apply(Ap<'p, 'a>, Vec<Val>, Option<usize>),
    Concat(Vec<Val>),
    Pack(Vec<Val>),
    Split(Val, &'p [u64], usize),
    Patch(Val, Val, u64),
}

/// The patch of an empty output, a raw block of no bytes and the final one: what a dropped
/// value is patched with, made as the source of a patch whose output is part of nothing.
static EMPTY_PATCH: [u8; 3] = [1, 0, 0];

/// The non-leaf blocks a graph slices: [`Contents`] in decoding.
trait Blocks: Sync {
    /// The data of block `o`.
    fn block(&self, o: usize) -> Decoded<Arc<Vec<u8>>>;

    /// One slice of block `o` pulled: once none is left, it is let go of.
    fn release(&self, o: usize);

    /// `n` more slices of block `o` to be pulled.
    fn add(&self, o: usize, n: usize);
}

impl Blocks for Contents<'_, '_> {
    fn block(&self, o: usize) -> Decoded<Arc<Vec<u8>>> {
        Contents::block(self, o)
    }

    fn release(&self, o: usize) {
        Contents::release(self, o);
    }

    fn add(&self, o: usize, n: usize) {
        self.refs[o].fetch_add(n, Ordering::Relaxed);
    }
}

/// A piece of a value: of the formula block's data (a literal), or shared (of a block, or of
/// bytes made).
#[derive(Clone)]
enum Chunk<'a> {
    Borrowed(&'a [u8]),
    Shared(Arc<Vec<u8>>, Range<usize>),
}

impl Chunk<'_> {
    fn owned(d: Vec<u8>) -> Self {
        let n = d.len();
        Chunk::Shared(Arc::new(d), 0..n)
    }

    /// Its first `n` bytes, and the rest.
    fn split(self, n: usize) -> (Self, Self) {
        match self {
            Chunk::Borrowed(d) => (Chunk::Borrowed(&d[..n]), Chunk::Borrowed(&d[n..])),
            Chunk::Shared(d, r) => {
                let at = r.start + n;
                (Chunk::Shared(d.clone(), r.start..at), Chunk::Shared(d, at..r.end))
            }
        }
    }
}

impl std::ops::Deref for Chunk<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Chunk::Borrowed(d) => d,
            Chunk::Shared(d, r) => &d[r.clone()],
        }
    }
}

/// A value pulled a piece at a time.
trait Source<'a>: Send {
    /// The next piece of the value (not empty), none once it is all given.
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>>;
}

type Src<'a> = Box<dyn Source<'a> + 'a>;

/// The evaluation of a graph: how it applies a module (an application of the program, its
/// evaluated inputs), whether one is a part module and how it applies that, its blocks, the
/// states of its nodes of several outputs, and the threads applying part modules.
struct Eval<'e, 'a> {
    g: &'e Graph<'e, 'a>,
    #[allow(clippy::type_complexity)]
    apply: &'e (dyn Fn(Ap<'e, 'a>, &[&[u8]]) -> Decoded<Vec<Vec<u8>>> + Sync),
    part: &'e (dyn Fn(Ap<'e, 'a>) -> bool + Sync),
    #[allow(clippy::type_complexity)]
    apply_part: &'e (dyn Fn(Ap<'e, 'a>, &mut [&mut dyn PartIn], &mut [&mut dyn PartOut]) -> Decoded<()> + Sync),
    blocks: &'e dyn Blocks,
    pub(super) fans: Vec<Mutex<Fan<'a>>>,
    threads: Threads,
    /// Of an evaluation of a value of its own ([`apart`]): the slices of each block left to be
    /// pulled, and the block while any is (of `blocks`, which may let go of it before).
    kept: Option<Mutex<Counted>>,
}

/// Of each block, the slices left to be pulled and its data while any is ([`Eval::kept`]).
type Counted = HashMap<usize, (usize, Option<Arc<Vec<u8>>>)>;

/// Where values are pulled: of an evaluation, and (on the thread writing the outputs out) what
/// to tell of each block as it is first sliced, to decode those after it ahead.
#[derive(Clone, Copy)]
struct At<'r, 'e, 'a> {
    ev: &'r Eval<'e, 'a>,
    ahead: Option<&'r (dyn Fn(usize) + Sync)>,
}

/// The state of a node of several outputs.
enum Fan<'a> {
    /// Not pulled yet.
    Idle,
    /// An application's outputs, each until it is pulled.
    Made(Vec<Option<Vec<u8>>>),
    /// A part module's application running: the queues of its outputs, each until it is pulled.
    Part(Vec<Option<Arc<Queue>>>),
    /// A Split's input, pulled so far: the bytes of it pulled, the output they reach into (and
    /// where it starts), where each output ends in it, and those of each output not yet pulled of it.
    Split {
        input: Src<'a>,
        read: u64,
        out: usize,
        start: u64,
        ends: Vec<u64>,
        held: Vec<Held<'a>>,
    },
    Failed(Failure),
}

impl<'a> Eval<'_, 'a> {
    /// The data of block `o`: of [`Eval::kept`] where it is there, else of the blocks (kept then
    /// while slices of it are left to be pulled).
    fn block(&self, o: usize) -> Decoded<Arc<Vec<u8>>> {
        let Some(kept) = &self.kept else { return self.blocks.block(o) };
        if let Some((_, Some(d))) = kept.lock().unwrap().get(&o) {
            return Ok(d.clone());
        }
        let d = self.blocks.block(o)?;
        Ok(match kept.lock().unwrap().get_mut(&o) {
            Some((left, held)) if *left > 0 => held.get_or_insert(d).clone(),
            _ => d,
        })
    }

    /// One slice of block `o` pulled ([`Blocks::release`]).
    fn release(&self, o: usize) {
        self.blocks.release(o);
        if let Some(kept) = &self.kept
            && let Some(e) = kept.lock().unwrap().get_mut(&o)
        {
            e.0 = e.0.saturating_sub(1);
            if e.0 == 0 {
                e.1 = None;
            }
        }
    }

    /// Whether value `v` is made whole by an application, ahead where it is a part of an
    /// output written out ([`run`]): not a part module's ([`Eval::made_streamed`]).
    fn made_whole(&self, v: Val) -> bool {
        matches!(self.g.ops[v.node], Op::Apply(a, _, None) if !(self.part)(a))
    }

    /// Whether value `v` is an application of a part module of a single output, which is
    /// started ahead as well ([`run`]), its output queued whole until it is written.
    fn made_streamed(&self, v: Val) -> bool {
        matches!(self.g.ops[v.node], Op::Apply(a, _, None) if (self.part)(a))
    }

    /// The source of value `v`.
    fn source(&self, v: Val) -> Src<'a> {
        let s: Src<'a> = match self.g.ops[v.node] {
            Op::Literal(l) => Box::new(Once(Some(Chunk::Borrowed(l)).filter(|c| !c.is_empty()))),
            Op::Absent => Box::new(Absent),
            Op::Slice { block, start, len } => Box::new(SliceSource { block, start, len, done: false }),
            Op::Apply(a, _, None) if (self.part)(a) => Box::new(Queued { node: v.node, q: None }),
            Op::Apply(_, _, None) | Op::Patch(..) => Box::new(Made { node: v.node, done: false }),
            Op::Apply(..) | Op::Split(..) => Box::new(Fanned { v, q: None }),
            Op::Concat(_) => Box::new(Items { node: v.node, next: 0, cur: None, header: false }),
            Op::Pack(_) => Box::new(Items { node: v.node, next: 0, cur: None, header: true }),
        };
        match self.g.sums.contains_key(&v) {
            true => Box::new(Summed { inner: s, v, hash: Xxh64::new(0), done: false }),
            false => s,
        }
    }
}

mod formula;
mod graph;
use graph::*;
mod hashed;
mod queue;
use queue::*;
mod run;
mod sources;
use sources::*;

pub(crate) use formula::*;
pub(crate) use hashed::*;
pub(crate) use run::*;
