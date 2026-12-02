//! Modules run as WebAssembly, as the spec's "Module execution" defines (with the
//! engine linked): the module checked against the profile, the memories of an application
//! created and the entry point invoked, with the host functions.
//!
//! A trap, or a violation of a host function, is an invalid archive. Exceeding the memory
//! limit or the stack is a resource failure. The last `aqr_log` message before a failure is
//! part of it.
//!
//! Tasks (`aqr_spawn`) are instances of their own, of a copy of the working memory at the
//! spawn and empty other memories, which channels (`aqr_chan`) link. Every instance runs on a
//! fiber (`call_async`), and the instances waiting (joining a task, sending to a full channel or
//! receiving from an empty one) leave their threads to the others: those of [`Exec`], the thread
//! applying the module and workers of aqr-common's pool. Where every instance waits, the
//! application is an invalid archive (a deadlock). The memory limit is over all the memories of
//! the application, and the messages queued in its channels.

use super::*;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use crate::cow::Snapshot;
use crate::exec::{Exec, Stopped};

use aqr_archive::{Failure, Loaded, PartIn, PartOut};
use aqr_formula::Resource;
use wasmparser::{
    Validator, WasmFeatures, {self as wp},
};

pub(crate) const WHOLE: &str = "aqr_apply_whole";
pub(crate) const PART: &str = "aqr_apply_part";
pub(crate) const TASK: &str = "aqr_task";

fn invalid<T>(msg: impl Into<String>) -> Decoded<T> {
    Err(Failure::Invalid(msg.into()))
}

/// What an engine gives the code here, which is the same for all: its types, and the few things
/// to do with them that no common code can (making a store and instances, calling an exported
/// function, telling what an error is). Static dispatch only: each engine's code is its own
/// instance of the generic code.
pub(crate) trait Backend: Sized + Send + Sync + 'static {
    /// What the engine makes of a module, kept with it.
    type Native: Send + Sync;
    type Memory: Copy + Send + Sync + 'static;
    type Instance: Send + Sync;
    /// The store of an instance, holding its [`State`].
    type Store: Access<B = Self> + Send;
    type Error: std::fmt::Display + Send + Sync + 'static;

    /// The modules compiled, by their hashes, kept for the process.
    fn compiled() -> &'static Mutex<HashMap<[u8; 32], Shared<Self>>>;

    /// `wasm` compiled, `imports` being those of it (already checked against the profile) and
    /// `working` the working memory's minimum and maximum.
    fn native(wasm: &[u8], working: (u64, Option<u64>), imports: &[Import]) -> Decoded<Self::Native>;

    /// A store of `state`, its memories limited by it.
    fn store(state: State<Self>) -> Self::Store;

    /// Instantiates `c` in `store` with the memories `mem` gives, and the host functions; returns the
    /// instance and the memories of the outputs.
    fn instantiate<'a>(
        store: &'a mut Self::Store,
        c: &'a Compiled<Self>,
        mem: &'a mut (dyn FnMut(Mem) -> MemSpec<'a> + Send),
    ) -> impl Future<Output = Instantiated<Self>> + Send;

    /// Calls the entry point (`aqr_apply_part` if `part`, else `aqr_apply_whole`) with `args`.
    fn call_entry<'a>(
        store: &'a mut Self::Store,
        instance: &'a Self::Instance,
        part: bool,
        args: &'a [i64],
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Calls `aqr_task(arg, i)`.
    fn call_task<'a>(
        store: &'a mut Self::Store,
        instance: &'a Self::Instance,
        arg: i32,
        i: i32,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// What the error `e` of the engine is.
    fn cause(e: &Self::Error) -> Cause<'_>;
}

/// An instance, and the memories of the outputs (of those the module imports).
pub(crate) type Instantiated<B> = Decoded<(<B as Backend>::Instance, Vec<Option<<B as Backend>::Memory>>)>;

/// What an error of an engine is, for the failure it makes.
pub(crate) enum Cause<'a> {
    /// A host function's, or the limiter's.
    Host(&'a HostErr),
    StackOverflow,
    /// A trap, as it is described.
    Trap(String),
    Other,
}

/// The memories and the state of an instance, in a store or as a host function is called: the
/// same of every engine.
pub(crate) trait Access {
    type B: Backend;
    fn state(&self) -> &State<Self::B>;
    fn state_mut(&mut self) -> &mut State<Self::B>;
    /// The size of `m` in bytes.
    fn mem_len(&self, m: <Self::B as Backend>::Memory) -> usize;
    fn mem(&self, m: <Self::B as Backend>::Memory) -> &[u8];
    fn mem_mut(&mut self, m: <Self::B as Backend>::Memory) -> &mut [u8];
    /// The bytes of `m` and the state at once.
    fn mem_and_state(&mut self, m: <Self::B as Backend>::Memory) -> (&mut [u8], &mut State<Self::B>);
}

/// The type of a memory to make, with its initial data.
pub(crate) struct MemSpec<'a> {
    pub min: u64,
    pub max: Option<u64>,
    /// 64-bit addresses (of every memory but the working memory).
    pub wide: bool,
    pub init: Option<&'a [u8]>,
}

impl<'a> MemSpec<'a> {
    /// A 64-bit memory of exactly `pages` pages.
    fn fixed(pages: u64, init: Option<&'a [u8]>) -> Self {
        MemSpec { min: pages, max: Some(pages), wide: true, init }
    }
}

/// A module compiled, as [`load`] gives it.
pub(crate) struct Shared<B: Backend>(pub(crate) Arc<Compiled<B>>, pub(crate) Option<u64>);

impl<B: Backend> Clone for Shared<B> {
    fn clone(&self) -> Self {
        Shared(self.0.clone(), self.1)
    }
}

/// A function imported by a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostFn {
    Request,
    Release,
    Commit,
    Heartbeat,
    Log,
    /// `aqr_spawn` of five parameters, or (of a released module) of two, which spawns tasks of
    /// class 0 from all of the working memory.
    Spawn,
    SpawnEarlier,
    Result,
    Join,
    Take,
    Chan,
    Send,
    Recv,
    Close,
}

pub(crate) enum Import {
    Memory(Mem),
    Func(HostFn),
}

/// A module of the profile, compiled.
pub(crate) struct Compiled<B: Backend> {
    pub(crate) native: B::Native,
    /// The imports, in order.
    pub(crate) imports: Vec<Import>,
    /// The working memory's minimum and maximum, in pages.
    pub(crate) working: (u64, Option<u64>),
    /// Where the working memory is of zeros from once instantiated: the end of the data
    /// segments written into it (`u64::MAX` where not known).
    pub(crate) clean: u64,
    /// The ranges the data segments write into the working memory (none where any is not
    /// known): what a task's memory is poisoned around (`-Z wasm:poison`).
    segments: Option<Vec<std::ops::Range<u64>>>,
    part: bool,
    /// The windows of the memories of the inputs and outputs whose import types have a maximum
    /// (of a part module), in pages.
    windows: Vec<(Mem, u64)>,
    /// The number of parameters of the entry point.
    arity: usize,
    /// The task slots of each class of its tasks (none without tasks), and whether each is a gang
    /// class.
    slots: Vec<usize>,
    gang: Vec<bool>,
    /// Whether it is a module of a release, run by the rules before the current ones: an
    /// `aqr_spawn` of two parameters, and applications with no task limits.
    pub(crate) released: bool,
    /// SHA-512/256 of the module.
    hash: [u8; 32],
}

/// `wasm`, of SHA-512/256 `hash`, checked against the profile and compiled (once a process).
pub(crate) fn load<B: Backend>(wasm: &[u8], hash: [u8; 32]) -> Decoded<Box<dyn Loaded>> {
    Ok(Box::new(compiled::<B>(wasm, hash)?))
}

/// [`load`] with the bound of the application's memories `bound` ([`set_application_bound`])
/// of its own, for tests.
pub(crate) fn load_bounded<B: Backend>(wasm: &[u8], hash: [u8; 32], bound: u64) -> Decoded<Box<dyn Loaded>> {
    Ok(Box::new(Shared(compiled::<B>(wasm, hash)?.0, Some(bound))))
}

/// [`load`] of a module as if it were of a release (not kept), for tests of the earlier rules.
pub(crate) fn load_released<B: Backend>(wasm: &[u8]) -> Decoded<Box<dyn Loaded>> {
    Ok(Box::new(Shared(Arc::new(compile::<B>(wasm, true, [0; 32])?), None)))
}

/// [`load`], of the module itself (for [`Shared::apply_into`]).
pub(crate) fn compiled<B: Backend>(wasm: &[u8], hash: [u8; 32]) -> Decoded<Shared<B>> {
    if let Some(c) = B::compiled().lock().unwrap().get(&hash) {
        return Ok(c.clone());
    }
    let released = aqr_archive::is_released(&hash);
    let c = Shared(Arc::new(compile::<B>(wasm, released, hash)?), None);
    B::compiled().lock().unwrap().insert(hash, c.clone());
    Ok(c)
}

/// The host function `name`, of its parameters and results.
#[allow(clippy::type_complexity)]
pub(crate) fn func_of(name: &str, released: bool) -> Option<(HostFn, &'static [wp::ValType], &'static [wp::ValType])> {
    use wp::ValType::{I32, I64};
    Some(match name {
        "aqr_request" => (HostFn::Request, &[I32, I64], &[]),
        "aqr_release" => (HostFn::Release, &[I32, I64], &[]),
        "aqr_commit" => (HostFn::Commit, &[I32, I64], &[]),
        "aqr_heartbeat" => (HostFn::Heartbeat, &[], &[]),
        "aqr_log" => (HostFn::Log, &[I32, I32], &[]),
        "aqr_spawn" if released => (HostFn::SpawnEarlier, &[I32, I32], &[I32]),
        "aqr_spawn" => (HostFn::Spawn, &[I32, I32, I32, I32, I32], &[I32]),
        "aqr_result" => (HostFn::Result, &[I32, I32], &[]),
        "aqr_join" => (HostFn::Join, &[I32, I32], &[I32]),
        "aqr_take" => (HostFn::Take, &[I32, I32, I32, I32], &[]),
        "aqr_chan" => (HostFn::Chan, &[I32], &[I32]),
        "aqr_send" => (HostFn::Send, &[I32, I32, I32], &[]),
        "aqr_recv" => (HostFn::Recv, &[I32, I32, I32], &[I32]),
        "aqr_close" => (HostFn::Close, &[I32], &[]),
        _ => return None,
    })
}

/// Checks `wasm` against the profile (the spec, "Module execution"), and compiles it; `released`
/// if it is a module of a release, which may import the earlier `aqr_spawn`. `hash` is its own.
fn compile<B: Backend>(wasm: &[u8], released: bool, hash: [u8; 32]) -> Decoded<Compiled<B>> {
    let bad = |e: wp::BinaryReaderError| Failure::Invalid(format!("not a module of the profile: {e}"));
    Validator::new_with_features(WasmFeatures::WASM2 | WasmFeatures::MULTI_MEMORY | WasmFeatures::MEMORY64)
        .validate_all(wasm)
        .map_err(bad)?;
    let (mut types, mut funcs) = (Vec::new(), Vec::new());
    let (mut imports, mut working, mut entry, mut task) = (Vec::new(), None, None, None);
    let mut memories: Vec<Mem> = Vec::new();
    let mut windows: Vec<(Mem, u64)> = Vec::new();
    let mut grows_other = false;
    let mut clean = 0u64;
    let mut segments = Some(Vec::new());
    let mut slots = Vec::new();
    for payload in wp::Parser::new(0).parse_all(wasm) {
        match payload.map_err(bad)? {
            wp::Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types() {
                    types.push(t.map_err(bad)?);
                }
            }
            wp::Payload::ImportSection(r) => {
                for i in r.into_imports() {
                    let i = i.map_err(bad)?;
                    if i.module != "aqr" {
                        return invalid(format!("an import from {}", i.module));
                    }
                    match i.ty {
                        wp::TypeRef::Memory(m) => {
                            let Some(mem) = memory_of(i.name) else { return invalid(format!("an import {}", i.name)) };
                            if memories.contains(&mem) {
                                return invalid(format!("{} imported twice", i.name));
                            }
                            if m.shared {
                                return invalid("a shared memory");
                            }
                            if mem == Mem::Working {
                                if m.memory64 {
                                    return invalid("a 64-bit working memory");
                                }
                                working = Some((m.initial, m.maximum));
                            } else if !m.memory64 || m.initial != 0 {
                                return invalid(format!("{} not 64-bit of minimum 0", i.name));
                            } else if let Some(max) = m.maximum {
                                if !matches!(mem, Mem::Input(_) | Mem::Output(_)) || max == 0 {
                                    return invalid(format!("{} of a maximum", i.name));
                                }
                                windows.push((mem, max));
                            }
                            memories.push(mem);
                            imports.push(Import::Memory(mem));
                        }
                        wp::TypeRef::Func(t) => {
                            let Some((f, params, results)) = func_of(i.name, released) else {
                                return invalid(format!("an import {}", i.name));
                            };
                            let ft = types.get(t as usize).ok_or_else(|| Failure::Invalid("a bad type".into()))?;
                            if ft.params() != params || ft.results() != results {
                                return invalid(format!("{} of another type", i.name));
                            }
                            funcs.push(t);
                            imports.push(Import::Func(f));
                        }
                        _ => return invalid(format!("an import {} of a table, global or tag", i.name)),
                    }
                }
            }
            wp::Payload::FunctionSection(r) => {
                for t in r {
                    funcs.push(t.map_err(bad)?);
                }
            }
            wp::Payload::MemorySection(r) if r.count() > 0 => return invalid("a memory defined"),
            wp::Payload::TableSection(r) => {
                // (64-bit tables come with 64-bit memories in wasmparser, but are not of the
                // profile: M58)
                for t in r {
                    if t.map_err(bad)?.ty.table64 {
                        return invalid("a 64-bit table");
                    }
                }
            }
            wp::Payload::StartSection { .. } => return invalid("a start function"),
            wp::Payload::ExportSection(r) => {
                for e in r {
                    let e = e.map_err(bad)?;
                    if (e.name == WHOLE || e.name == PART) && e.kind == wp::ExternalKind::Func {
                        if entry.is_some() {
                            return invalid("two entry points");
                        }
                        entry = Some((e.name == PART, e.index));
                    } else if e.name == TASK && e.kind == wp::ExternalKind::Func {
                        task = Some(e.index);
                    }
                }
            }
            wp::Payload::DataSection(r) => {
                for d in r {
                    let d = d.map_err(bad)?;
                    let wp::DataKind::Active { memory_index, offset_expr } = d.kind else { continue };
                    if memories.get(memory_index as usize) != Some(&Mem::Working) {
                        continue;
                    }
                    let mut ops = offset_expr.get_operators_reader();
                    let end = match (ops.read(), ops.read()) {
                        (Ok(wp::Operator::I32Const { value }), Ok(wp::Operator::End)) => {
                            let at = value as u32 as u64;
                            if let Some(s) = &mut segments {
                                s.push(at..at + d.data.len() as u64);
                            }
                            at + d.data.len() as u64
                        }
                        _ => {
                            segments = None;
                            u64::MAX
                        }
                    };
                    clean = clean.max(end);
                }
            }
            wp::Payload::CustomSection(c) if c.name() == TASK_SLOTS => slots.push(c.data().to_vec()),
            wp::Payload::CodeSectionEntry(body) => {
                let mut ops = body.get_operators_reader().map_err(bad)?;
                while !ops.eof() {
                    if let wp::Operator::MemoryGrow { mem } = ops.read().map_err(bad)? {
                        grows_other |= memories.get(mem as usize) != Some(&Mem::Working);
                    }
                }
            }
            _ => {}
        }
    }
    let Some(working) = working else { return invalid("no working memory") };
    if grows_other {
        return invalid("memory.grow of a memory other than the working memory");
    }
    let Some((part, f)) = entry else { return invalid("no entry point") };
    let ft = funcs.get(f as usize).and_then(|&t| types.get(t as usize));
    let ft = ft.ok_or_else(|| Failure::Invalid("a bad entry point".into()))?;
    if ft.params().iter().any(|&p| p != wp::ValType::I64) || !ft.results().is_empty() {
        return invalid("an entry point of other than i64 parameters, or of results");
    }
    let parts = imports.iter().any(|i| matches!(i, Import::Func(HostFn::Request | HostFn::Release | HostFn::Commit)));
    if parts && !part {
        return invalid("a whole module importing functions of part modules");
    }
    if !windows.is_empty() && !part {
        return invalid("a whole module of a memory of a maximum");
    }
    let spawns = imports.iter().any(|i| matches!(i, Import::Func(HostFn::Spawn | HostFn::SpawnEarlier)));
    if spawns {
        let ft = task.and_then(|f| funcs.get(f as usize)).and_then(|&t| types.get(t as usize));
        let Some(ft) = ft else { return invalid(format!("tasks spawned without {TASK}")) };
        if ft.params() != [wp::ValType::I32, wp::ValType::I32] || !ft.results().is_empty() {
            return invalid(format!("{TASK} of another type"));
        }
    }
    let slots: Vec<(usize, bool)> = match (spawns, &slots[..]) {
        (true, [d]) if !d.is_empty() && d.iter().all(|n| (1..=64).contains(&(n & 0x7f))) => {
            d.iter().map(|&n| ((n & 0x7f) as usize, n & 0x80 != 0)).collect()
        }
        (true, [_]) => return invalid(format!("{TASK_SLOTS} not bytes of 1 to 64 slots")),
        (true, []) => return invalid(format!("tasks spawned without {TASK_SLOTS}")),
        (true, _) => return invalid(format!("{TASK_SLOTS} more than once")),
        (false, []) => Vec::new(),
        (false, _) => return invalid(format!("{TASK_SLOTS} without tasks")),
    };
    let native = B::native(wasm, working, &imports)?;
    let arity = ft.params().len();
    Ok(Compiled {
        native,
        imports,
        working,
        clean,
        segments,
        part,
        windows,
        arity,
        slots: slots.iter().map(|s| s.0).collect(),
        gang: slots.iter().map(|s| s.1).collect(),
        released,
        hash,
    })
}

/// The failure of an application over its memory limit.
fn over_limit() -> Failure {
    Failure::Resource("memory limit exceeded".into())
}

/// What a host function or the limiter fails with, whichever engine runs the module.
#[derive(Debug)]
pub(crate) enum HostErr {
    /// The memory limit of an application, as the memories are made and grown.
    OverLimit,
    /// A limit of the host exceeded by a host function ([`aqr_api::MAX_TASKS`],
    /// [`aqr_api::MAX_CHANNELS`]): a resource failure.
    Exceeded(String),
    /// A violation of a host function.
    Violation(String),
    /// The failure of a task, which is the application's as the task is joined.
    TaskFailed(Failure),
}

impl std::fmt::Display for HostErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostErr::OverLimit => f.write_str("memory limit exceeded"),
            HostErr::Exceeded(m) | HostErr::Violation(m) => f.write_str(m),
            HostErr::TaskFailed(x) => write!(f, "a task failed: {x:?}"),
        }
    }
}

impl std::error::Error for HostErr {}

pub(crate) type HostResult<T> = Result<T, HostErr>;

fn exceeded<T>(msg: String) -> HostResult<T> {
    Err(HostErr::Exceeded(msg))
}

pub(crate) fn violation<T>(msg: String) -> HostResult<T> {
    Err(HostErr::Violation(msg))
}

/// What the instances of an application share.
struct App {
    limit: u64,
    /// The task limits (none: the earlier Apply, all of the application under `limit`), the
    /// units of each class pending and running over the application, and the concurrency of
    /// each class (from 1 to its slots).
    task_limits: Vec<u64>,
    classes: Vec<Arc<Slots>>,
    concurrency: Vec<usize>,
    /// The identity of the next gang.
    gangs: AtomicU64,
    /// The size of the memories of all the instances and of the messages queued.
    total: Mutex<u64>,
    /// The largest `total` so far, and the most the application's instance and any one task of
    /// each class held (their working memories, the instance's other memories with it).
    peak: AtomicU64,
    instance_peak: AtomicU64,
    /// The most a unit of each class held at once (the tasks' memories and, of a gang, the
    /// messages queued), and the most the memories of the tasks of a unit came to in all (as each
    /// ended: what a gang's plan adds up, whether or not its tasks were all there at once).
    task_peaks: Vec<AtomicU64>,
    memory_peaks: Vec<AtomicU64>,
    exec: Arc<Exec>,
    chans: Mutex<Vec<Chan>>,
    /// The tasks spawned and not yet taken ([`aqr_api::MAX_TASKS`] at most).
    tasks: AtomicU64,
    /// The identity of the next task (0 is the application's instance).
    next: AtomicU64,
    /// The failure of a task, which ends the application.
    failed: Mutex<Option<Failure>>,
}

impl App {
    /// Adds `add` bytes to the total and takes `sub` from it, unless it would exceed the limit.
    fn account(&self, add: u64, sub: u64) -> HostResult<()> {
        let mut total = self.total.lock().unwrap();
        let t = (*total - sub).checked_add(add).filter(|&t| t <= self.limit);
        *total = t.ok_or(HostErr::OverLimit)?;
        self.peak.fetch_max(*total, Ordering::Relaxed);
        Ok(())
    }
}

/// A channel: its messages queued, and the instances at its ends (by identity), as they first
/// use them.
struct Chan {
    cap: usize,
    msgs: VecDeque<Vec<u8>>,
    closed: bool,
    sender: Option<u64>,
    receiver: Option<u64>,
    /// The gang it belongs to, once a spawn gave it (always, but for the earlier Apply's).
    owner: Option<Owner>,
    /// The instances waiting to send (a message taken) and to receive (one sent, or closing).
    sending: Vec<Waker>,
    receiving: Vec<Waker>,
}

/// The gang a channel belongs to: its identity, the instance that spawned it, and its unit, which
/// the messages queued count toward.
#[derive(Clone)]
struct Owner {
    gang: u64,
    spawner: u64,
    unit: Arc<Unit>,
}

/// What a limit of a class is for: a task, or a gang with its channels' messages. The memories
/// of its tasks and the bytes of its messages queued together stay within the limit.
struct Unit {
    class: usize,
    limit: u64,
    /// The bytes of memories and of messages.
    held: Mutex<(u64, u64)>,
    /// The memories of the tasks of the unit that ended, added up.
    ended: AtomicU64,
}

impl Unit {
    fn new(class: usize, limit: u64) -> Arc<Unit> {
        Arc::new(Unit { class, limit, held: Mutex::new((0, 0)), ended: AtomicU64::new(0) })
    }

    /// Adds `add` bytes of memories and takes `sub` from them, unless it would exceed the limit.
    fn memory(&self, app: &App, add: u64, sub: u64) -> HostResult<()> {
        self.hold(app, |h| (h.0 - sub + add, h.1))
    }

    /// The same for messages.
    fn message(&self, app: &App, add: u64, sub: u64) -> HostResult<()> {
        self.hold(app, |h| (h.0, h.1 - sub + add))
    }

    fn hold(&self, app: &App, f: impl FnOnce((u64, u64)) -> (u64, u64)) -> HostResult<()> {
        let mut h = self.held.lock().unwrap();
        let n = f(*h);
        if n.0.checked_add(n.1).is_none_or(|t| t > self.limit) {
            return Err(HostErr::OverLimit);
        }
        *h = n;
        app.task_peaks[self.class].fetch_max(n.0 + n.1, Ordering::Relaxed);
        Ok(())
    }

    /// A task of the unit ends with memories of `mine` bytes (which never shrink).
    fn ended(&self, app: &App, mine: u64) {
        let sum = self.ended.fetch_add(mine, Ordering::Relaxed) + mine;
        app.memory_peaks[self.class].fetch_max(sum, Ordering::Relaxed);
    }
}

/// A task, as the instance that spawned it sees it, and the hold of its unit on a slot of its
/// class (with task limits).
struct Cell(Mutex<Spawned>, Option<Arc<Held>>, Option<Arc<Spawn>>);

/// A spawn of tasks with task limits: its class, and its tasks not taken yet.
struct Spawn {
    class: usize,
    left: AtomicU64,
}

/// A unit's hold on a task slot of its class (spec, "Tasks"): from its start until all of its
/// tasks are taken. Its class, its place among the units of the class in the order spawned; the
/// tasks of it not taken yet; whether it started.
struct Held {
    class: usize,
    seq: u64,
    left: AtomicU64,
    started: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
struct Spawned {
    /// Its result, once it is done (taken with it).
    result: Option<Decoded<Vec<u8>>>,
    joined: bool,
    /// The instances waiting for it.
    waiting: Vec<Waker>,
}

impl Cell {
    /// The task done, with `r`.
    fn finish(&self, r: Decoded<Vec<u8>>) {
        let mut c = self.0.lock().unwrap();
        c.result = Some(r);
        let waiting = std::mem::take(&mut c.waiting);
        drop(c);
        wake(waiting);
    }
}

/// Wakes `wakers`, with no lock held: waking or dropping a waker may drop an instance, which
/// closes its channels.
fn wake(wakers: Vec<Waker>) {
    wakers.into_iter().for_each(Waker::wake);
}

/// The units of a class (of the tasks an instance spawned, with the earlier Apply): how many are
/// running and how many hold a slot ([`Held`]), and those to start, in the order spawned: the
/// first starts once fewer than the concurrency run and fewer than the task slots are held. A
/// unit is a task, or the tasks of a gang, started together. A unit to start is not an instance
/// yet: it has no memory, and is not one that waits (so where those running all wait, it is a
/// deadlock).
#[derive(Default)]
struct Slots(Mutex<Units>);

#[derive(Default)]
struct Units {
    running: usize,
    held: usize,
    /// The concurrency and the task slots of the class.
    limits: (usize, usize),
    /// The place of the next unit spawned.
    next: u64,
    queue: VecDeque<(Vec<Boxed>, Option<Arc<Held>>)>,
}

type Boxed = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

impl Slots {
    /// A hold for the next unit of the class `class`, of `n` tasks.
    fn hold(&self, class: usize, n: u64) -> Arc<Held> {
        let mut s = self.0.lock().unwrap();
        s.next += 1;
        Arc::new(Held { class, seq: s.next - 1, left: AtomicU64::new(n), started: Default::default() })
    }

    /// Runs `unit` on `exec` once fewer than `concurrency` are running and (where it holds a slot)
    /// fewer than `slots` are held, after those before it.
    fn start(
        self: &Arc<Self>,
        exec: &Arc<Exec>,
        (concurrency, slots): (usize, usize),
        unit: Vec<Boxed>,
        held: Option<Arc<Held>>,
    ) {
        if unit.is_empty() {
            return;
        }
        {
            let mut s = self.0.lock().unwrap();
            s.limits = (concurrency, slots);
            s.queue.push_back((unit, held));
        }
        self.pump(exec);
    }

    /// Starts the units that may start now, in order.
    fn pump(self: &Arc<Self>, exec: &Arc<Exec>) {
        loop {
            let (unit, held) = {
                let mut s = self.0.lock().unwrap();
                let Some((_, held)) = s.queue.front() else { return };
                let holds = held.is_some();
                if s.running >= s.limits.0 || holds && s.held >= s.limits.1 {
                    return;
                }
                s.running += 1;
                s.held += holds as usize;
                s.queue.pop_front().unwrap()
            };
            if let Some(h) = held {
                h.started.store(true, Ordering::Release);
            }
            self.run(exec, unit);
        }
    }

    /// Runs `unit`, which runs in a slot, and then those that may start once all of its tasks
    /// have ended.
    fn run(self: &Arc<Self>, exec: &Arc<Exec>, unit: Vec<Boxed>) {
        let left = Arc::new(AtomicU64::new(unit.len() as u64));
        for task in unit {
            let (slots, ex, left) = (self.clone(), exec.clone(), left.clone());
            exec.spawn(async move {
                task.await;
                if left.fetch_sub(1, Ordering::AcqRel) != 1 {
                    return;
                }
                slots.0.lock().unwrap().running -= 1;
                slots.pump(&ex);
            });
        }
    }

    /// A unit's slot given back, its tasks all taken: those that may start.
    fn release(self: &Arc<Self>, exec: &Arc<Exec>) {
        self.0.lock().unwrap().held -= 1;
        self.pump(exec);
    }
}

/// `aqr_spawn`'s work for the instance of `c`: `n` tasks of class `class` starting as `start`
/// gives, appended to the handles; the index of their handle. The tasks are a unit each, or
/// one unit (a gang) of a gang class, which the channels made since the last spawn go to.
fn spawn<A: Access>(c: &mut A, class: usize, start: Start, arg: u32, n: u32) -> HostResult<i32> {
    let s = c.state_mut();
    let classes = s.c.0.slots.len();
    if class >= classes {
        return violation(format!("a task of class {class} of {classes}"));
    }
    let earlier = s.app.task_limits.is_empty();
    // (a task spawns only classes above its own: none waits holding a slot)
    if !earlier && s.task && class <= s.class {
        return violation(format!("a task of class {} spawning one of class {class}", s.class));
    }
    // (a pending task has no memory: its record is what the limit counts)
    let pending = s.app.tasks.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
    if pending > aqr_api::MAX_TASKS as u64 {
        return exceeded(format!("more than {} tasks spawned and not taken", aqr_api::MAX_TASKS));
    }
    let gang = s.c.0.gang[class];
    let limit = s.app.task_limits.get(class).copied().unwrap_or(u64::MAX);
    // the gang's channels, and its unit
    let owner = match (earlier, gang) {
        (false, true) => {
            let unit = Unit::new(class, limit);
            let owner = Owner { gang: s.app.gangs.fetch_add(1, Ordering::Relaxed), spawner: s.id, unit };
            let mut chans = s.app.chans.lock().unwrap();
            for ch in std::mem::take(&mut s.pending) {
                chans[ch].owner = Some(owner.clone());
            }
            Some(owner)
        }
        (false, false) if !s.pending.is_empty() => {
            return violation(format!("a spawn of tasks of class {class}, no gang, with channels made and not given"));
        }
        _ => None,
    };
    let slots = match earlier {
        true => {
            if s.slots.len() < classes {
                s.slots.resize_with(classes, Arc::default);
            }
            s.slots[class].clone()
        }
        false => s.app.classes[class].clone(),
    };
    let concurrency = if earlier { s.c.0.slots[class] } else { s.app.concurrency[class] };
    let limits = (concurrency, s.c.0.slots[class]);
    // (with task limits, each unit holds a slot until its tasks are taken: a gang one for all)
    let hold = |k: u64| (!earlier).then(|| slots.hold(class, k));
    if s.own.len() < classes {
        s.own.resize_with(classes, Default::default);
        s.spawns.resize(classes, 0);
    }
    // (as many spawns of a class not all taken as its task slots at most, each a snapshot)
    let this = (!earlier && n > 0).then(|| Arc::new(Spawn { class, left: AtomicU64::new(n as u64) }));
    if this.is_some() {
        let most = s.c.0.slots[class];
        if s.spawns[class] >= most {
            return violation(format!(
                "a spawn of tasks of class {class} with {} spawns of it not all taken, of {most} task slots",
                s.spawns[class]
            ));
        }
        s.spawns[class] += 1;
    }
    let gang_held = owner.as_ref().and_then(|_| hold(n as u64));
    let (mut cells, mut units) = (Vec::new(), Vec::new());
    for i in 0..n {
        let held = if owner.is_some() { gang_held.clone() } else { hold(1) };
        if let Some(h) = &held
            && (owner.is_none() || i == 0)
        {
            s.own[class].insert(h.seq);
        }
        let cell = Arc::new(Cell(Mutex::default(), held, this.clone()));
        // (a unit of its own for a task that is no gang's; none with the earlier Apply)
        let unit = match (&owner, earlier) {
            (Some(o), _) => Some(o.unit.clone()),
            (None, false) => Some(Unit::new(class, limit)),
            (None, true) => None,
        };
        let gang = owner.as_ref().map(|o| o.gang);
        let job = Job { c: s.c.clone(), app: s.app.clone(), class, unit, gang, start: start.clone(), arg, i };
        let (done, app) = (cell.clone(), s.app.clone());
        units.push(Box::pin(async move {
            let r = job.run().await;
            // (a task failing fails the application at once: those waiting for it through
            // channels would wait for ever)
            if let Err(f) = &r {
                app.failed.lock().unwrap().get_or_insert_with(|| f.clone());
                app.exec.stop();
            }
            done.finish(r)
        }) as Boxed);
        cells.push(Some(cell));
    }
    if owner.is_some() {
        // (the tasks of a gang start together)
        slots.start(&s.app.exec, limits, units, gang_held);
    } else {
        for (task, cell) in units.into_iter().zip(&cells) {
            let held = cell.as_ref().and_then(|c: &Arc<Cell>| c.1.clone());
            slots.start(&s.app.exec, limits, vec![task], held);
        }
    }
    s.spawned.push(cells);
    Ok((s.spawned.len() - 1) as i32)
}

/// Fills the bytes of `m` that none of `told` covers with 0xCC (`-Z wasm:poison`).
fn poison(m: &mut [u8], told: impl Iterator<Item = std::ops::Range<u64>>) {
    let mut told: Vec<std::ops::Range<u64>> = told.collect();
    told.sort_unstable_by_key(|r| r.start);
    let mut at = 0u64;
    for r in told.into_iter().chain(std::iter::once(m.len() as u64..m.len() as u64)) {
        let start = r.start.min(m.len() as u64);
        if start > at {
            m[at as usize..start as usize].fill(0xcc);
        }
        at = at.max(r.end.min(m.len() as u64));
    }
}

/// What a task runs: `aqr_task(arg, i)` in an instance of `c`, of class `class`, whose working
/// memory starts as `start` gives.
struct Job<B: Backend> {
    c: Shared<B>,
    app: Arc<App>,
    class: usize,
    /// The unit it counts toward (none with the earlier Apply), and its gang.
    unit: Option<Arc<Unit>>,
    gang: Option<u64>,
    start: Start,
    arg: u32,
    i: u32,
}

/// What a task's working memory starts as: a copy of the spawning instance's from 0 (one region
/// from 0 to past the data segments, the snapshot of its pages, of which the bytes up to the
/// second are the region's; or all of it, the earlier `aqr_spawn`), or regions of it, each
/// written at its offset.
#[derive(Clone)]
pub(crate) enum Start {
    Copy(Arc<Snapshot>, usize),
    Regions(Arc<Vec<(u64, Vec<u8>)>>),
}

/// An output of an application: where it goes, its memory, and (of a part module) the bytes
/// committed so far.
struct Output<B: Backend> {
    buf: Drain,
    memory: Option<B::Memory>,
    done: u64,
}

/// The data of an input of an application: whole, or pulled as a part module requests it.
enum Feed {
    Bytes(&'static [u8]),
    /// (under a lock only to be shared with the state, which is taken but by its owner)
    Pull(Mutex<&'static mut dyn PartIn>),
}

impl Feed {
    fn len(&self) -> u64 {
        match self {
            Feed::Bytes(d) => d.len() as u64,
            Feed::Pull(p) => p.lock().unwrap().len(),
        }
    }
}

/// Where an output of an application goes: the caller's buffer (of the size declared), or
/// pushed as a part module commits it (of so many bytes).
enum Drain {
    Buf(&'static mut [u8]),
    Push(Mutex<&'static mut dyn PartOut>, u64),
}

impl Drain {
    fn len(&self) -> u64 {
        match self {
            Drain::Buf(b) => b.len() as u64,
            Drain::Push(_, n) => *n,
        }
    }
}

/// Writes `d` to the ring buffer `m` of `w` bytes from offset `at`.
fn ring_write(m: &mut [u8], w: u64, mut at: u64, mut d: &[u8]) {
    while !d.is_empty() {
        let from = (at % w) as usize;
        let n = d.len().min(w as usize - from);
        m[from..from + n].copy_from_slice(&d[..n]);
        (at, d) = (at + n as u64, &d[n..]);
    }
}

/// An input of a part module: its data, its memory, and its visible range (the bytes before `lo`
/// released, those before `hi` requested).
struct Input<B: Backend> {
    feed: Feed,
    memory: Option<B::Memory>,
    lo: u64,
    hi: u64,
}

/// What the host functions of an instance work on.
pub(crate) struct State<B: Backend> {
    c: Shared<B>,
    app: Arc<App>,
    id: u64,
    /// The bytes of the memories of this instance (and of its tables, as counted), in the total of `app`.
    mine: u64,
    /// The elements of the tables of the instance (counted past the first 4,096: `tables_counted`).
    tables: u64,
    working: Option<B::Memory>,
    /// The inputs of a part module.
    inputs: Vec<Input<B>>,
    /// The outputs, their memories and (of a part module) the bytes committed so far.
    outputs: Vec<Output<B>>,
    last_log: Option<Vec<u8>>,
    /// Whether the instance is a task (and its class, unit and gang), and its result.
    task: bool,
    class: usize,
    unit: Option<Arc<Unit>>,
    gang: Option<u64>,
    /// The channels it made that no spawn has given to a gang yet.
    pending: Vec<usize>,
    result: Vec<u8>,
    /// The tasks spawned, by handle; taken where `None`.
    spawned: Vec<Vec<Option<Arc<Cell>>>>,
    /// Of each class, the tasks spawned running and those to start (without task limits; with
    /// them, the application's `classes`).
    slots: Vec<Arc<Slots>>,
    /// Of each class, the places of the units it spawned whose tasks are not all taken.
    own: Vec<std::collections::BTreeSet<u64>>,
    /// Of each class, its spawns whose tasks are not all taken.
    spawns: Vec<usize>,
}

/// What a task is: its class, the unit it counts toward and its gang.
struct Task {
    class: usize,
    unit: Option<Arc<Unit>>,
    gang: Option<u64>,
}

impl<B: Backend> State<B> {
    fn new(c: Shared<B>, app: Arc<App>, task: Option<Task>) -> State<B> {
        let (task, class, unit, gang) = match task {
            Some(t) => (true, t.class, t.unit, t.gang),
            None => (false, 0, None, None),
        };
        let id = if task { app.next.fetch_add(1, Ordering::Relaxed) } else { 0 };
        State {
            c,
            app,
            id,
            mine: 0,
            tables: 0,
            working: None,
            inputs: Vec::new(),
            outputs: Vec::new(),
            last_log: None,
            task,
            class,
            unit,
            gang,
            pending: Vec::new(),
            result: Vec::new(),
            spawned: Vec::new(),
            slots: Vec::new(),
            own: Vec::new(),
            spawns: Vec::new(),
        }
    }

    /// Why the instance may not end as it is: a task spawned is yet to be taken, or channels made
    /// are yet to be given to a gang.
    fn left_over<T>(&self) -> Option<Decoded<T>> {
        if self.spawned.iter().flatten().any(Option::is_some) {
            return Some(invalid("tasks not taken"));
        }
        if !self.pending.is_empty() {
            return Some(invalid("channels made and not given to a gang"));
        }
        None
    }

    /// The task `i` of handle `h`, not taken.
    fn cell(&self, h: i32, i: i32) -> Option<Arc<Cell>> {
        self.spawned.get(h as u32 as usize)?.get(i as u32 as usize)?.clone()
    }

    /// Why task `cell` can never start while this instance waits for it, if so: its unit is to
    /// start after as many units of its class that this instance spawned before it, not all
    /// taken, as the class has task slots, which hold them all (spec: the join traps at once).
    fn unstartable(&self, cell: &Cell) -> Option<String> {
        let h = cell.1.as_ref().filter(|h| !h.started.load(Ordering::Acquire))?;
        let (class, slots) = (h.class, self.c.0.slots[h.class]);
        let before = self.own.get(class)?.range(..h.seq).count();
        (before >= slots).then(|| {
            format!("a join of a task of class {class} after {before} units of it not taken, of {slots} task slots")
        })
    }

    /// Task `cell` taken: its unit's slot given back once all of its tasks are.
    fn taken(&mut self, cell: &Cell) {
        if let Some(sp) = &cell.2
            && sp.left.fetch_sub(1, Ordering::AcqRel) == 1
        {
            self.spawns[sp.class] -= 1;
        }
        if let Some(h) = &cell.1
            && h.left.fetch_sub(1, Ordering::AcqRel) == 1
        {
            self.own[h.class].remove(&h.seq);
            self.app.classes[h.class].release(&self.app.exec);
        }
    }
}

impl<B: Backend> Drop for State<B> {
    /// The memories given back, and the channels this instance sends to closed.
    fn drop(&mut self) {
        match &self.unit {
            Some(u) => {
                u.ended(&self.app, self.mine);
                drop(u.memory(&self.app, 0, self.mine))
            }
            None => drop(self.app.account(0, self.mine)),
        }
        let mut waiting = Vec::new();
        for ch in self.app.chans.lock().unwrap().iter_mut().filter(|ch| ch.sender == Some(self.id)) {
            ch.closed = true;
            waiting.append(&mut ch.receiving);
        }
        wake(waiting);
    }
}

impl<B: Backend> State<B> {
    /// What the instance counts toward its limit grown from `current` to `desired` bytes.
    pub(crate) fn grow(&mut self, current: u64, desired: u64) -> HostResult<()> {
        let mine = self.mine - current + desired;
        match &self.unit {
            // (a task under its class's limit, with the other tasks of its gang and its channels)
            Some(u) => u.memory(&self.app, desired, current)?,
            None => self.app.account(desired, current)?,
        }
        self.mine = mine;
        match self.task {
            true => self.app.task_peaks[self.class].fetch_max(self.mine, Ordering::Relaxed),
            false => self.app.instance_peak.fetch_max(self.mine, Ordering::Relaxed),
        };
        Ok(())
    }

    /// What the instance counts toward its limit of its tables grown from `current` to `desired`
    /// elements.
    pub(crate) fn grow_tables(&mut self, current: u64, desired: u64) -> HostResult<()> {
        let tables = self.tables - current + desired;
        self.grow(tables_counted(self.tables), tables_counted(tables))?;
        self.tables = tables;
        Ok(())
    }

    /// The number of outputs.
    pub(crate) fn outputs_len(&self) -> usize {
        self.outputs.len()
    }

    /// The memory `memory` made as the import `m`, of the instance's `outputs` (to give back where
    /// it is an output's).
    pub(crate) fn attach(&mut self, m: Mem, memory: B::Memory, outputs: &mut [Option<B::Memory>]) {
        match m {
            Mem::Working => self.working = Some(memory),
            Mem::Input(k) => {
                if let Some(i) = self.inputs.get_mut(k as usize) {
                    i.memory = Some(memory);
                }
            }
            Mem::Output(j) => {
                if let Some(o) = self.outputs.get_mut(j as usize) {
                    o.memory = Some(memory);
                    outputs[j as usize] = Some(memory);
                }
            }
            _ => {}
        }
    }
}

/// The failure of an invocation of the instance of `store`, with its last `aqr_log` message.
fn failure<B: Backend>(store: &B::Store, e: B::Error) -> Failure {
    let f = match B::cause(&e) {
        Cause::Host(HostErr::OverLimit) => over_limit(),
        Cause::Host(HostErr::Exceeded(m)) => Failure::Resource(m.clone()),
        Cause::Host(HostErr::Violation(m)) => Failure::Invalid(m.clone()),
        // (with the task's message already)
        Cause::Host(HostErr::TaskFailed(f)) => return f.clone(),
        Cause::StackOverflow => Failure::Resource("call stack exhausted".into()),
        Cause::Trap(t) => Failure::Invalid(format!("trap: {t}")),
        Cause::Other => Failure::Invalid(format!("{e}")),
    };
    match (f, &store.state().last_log) {
        (Failure::Invalid(m), Some(log)) => Failure::Invalid(format!("{m}: {}", String::from_utf8_lossy(log))),
        (f, _) => f,
    }
}

/// The failure of making a memory or instantiating's host functions.
pub(crate) fn over<B: Backend>(e: B::Error) -> Failure {
    match B::cause(&e) {
        Cause::Host(HostErr::OverLimit) => over_limit(),
        _ => Failure::Resource(format!("{e}")),
    }
}

/// The failure of instantiating.
pub(crate) fn not_instantiated<B: Backend>(e: B::Error) -> Failure {
    match B::cause(&e) {
        Cause::Host(HostErr::OverLimit) => over_limit(),
        _ => Failure::Invalid(format!("not instantiated: {e}")),
    }
}

/// The lengths of `inputs`.
fn lens(inputs: &[&[u8]]) -> Vec<u64> {
    inputs.iter().map(|i| i.len() as u64).collect()
}

impl<B: Backend> Loaded for Shared<B> {
    fn is_part(&self) -> bool {
        self.0.part
    }

    fn apply_part(
        &self,
        params: &[u8],
        resources: &[Resource],
        inputs: &mut [&mut dyn PartIn],
        outputs: &mut [&mut dyn PartOut],
        sizes: &[u64],
        memory_limit: u64,
        task_limits: &[u64],
    ) -> Decoded<()> {
        let _s = aqr_common::trace::span("wasm");
        if !self.0.part {
            return Err(Failure::Resource("a whole module applied as a part module".into()));
        }
        if outputs.len() != sizes.len() {
            return invalid("outputs of other sizes than declared");
        }
        let lens: Vec<u64> = inputs.iter().map(|i| i.len()).collect();
        self.check(params, resources, &lens, sizes, memory_limit, task_limits)?;
        let concurrency = self.concurrency(memory_limit, task_limits)?;
        // SAFETY: the inputs and outputs outlive the store, which is dropped within `run_fed`,
        // and are not reached but by it meanwhile
        let feeds = (inputs.iter_mut()).map(|i| {
            Feed::Pull(Mutex::new(unsafe { std::mem::transmute::<&mut dyn PartIn, &'static mut dyn PartIn>(&mut **i) }))
        });
        let drains = outputs.iter_mut().zip(sizes).map(|(o, &n)| {
            Drain::Push(
                Mutex::new(unsafe { std::mem::transmute::<&mut dyn PartOut, &'static mut dyn PartOut>(&mut **o) }),
                n,
            )
        });
        let b = Bounds { memory_limit, task_limits, concurrency: &concurrency };
        self.run_fed(params, resources, feeds.collect(), drains.collect(), b)
    }

    fn apply(
        &self,
        params: &[u8],
        resources: &[Resource],
        inputs: &[&[u8]],
        sizes: &[u64],
        memory_limit: u64,
        task_limits: &[u64],
    ) -> Decoded<Vec<Vec<u8>>> {
        let _s = aqr_common::trace::span("wasm");
        let concurrency = self.concurrency(memory_limit, task_limits)?;
        self.apply_with(
            params,
            resources,
            inputs,
            sizes,
            Bounds { memory_limit, task_limits, concurrency: &concurrency },
        )
    }
}

impl<B: Backend> Shared<B> {
    /// [`Loaded::apply`] at the `concurrency` chosen.
    pub(crate) fn apply_with(
        &self,
        params: &[u8],
        resources: &[Resource],
        inputs: &[&[u8]],
        sizes: &[u64],
        b: Bounds,
    ) -> Decoded<Vec<Vec<u8>>> {
        // (checked, as `apply_into` is, by the caller that is not `apply`: here again, cheaply)
        self.check(params, resources, &lens(inputs), sizes, b.memory_limit, b.task_limits)?;
        // (zeroed by the system as they are written, as a copy out of the memories would be; where
        // the heap does not hold the sizes declared, a failure of resources, not an abort)
        let mut outs: Vec<Vec<u8>> = (sizes.iter())
            .map(|&s| usize::try_from(s).ok().and_then(aqr_common::mem::try_zeroed))
            .collect::<Option<_>>()
            .ok_or_else(|| Failure::Resource("outputs past the memory".into()))?;
        let mut bufs: Vec<&mut [u8]> = outs.iter_mut().map(|o| &mut o[..]).collect();
        self.run(params, resources, inputs, &mut bufs, b)?;
        Ok(outs)
    }

    /// The concurrency of each class of an application of memory limit `memory_limit` and task
    /// limits `task_limits` ([`choose_concurrency`] under the bound of the process or this module's).
    fn concurrency(&self, memory_limit: u64, task_limits: &[u64]) -> Decoded<Vec<usize>> {
        let bound = self.1.unwrap_or_else(|| BOUND.load(Ordering::Relaxed));
        choose_concurrency(&self.0.slots, memory_limit, task_limits, bound)
    }

    /// [`Loaded::apply`], the outputs written into `outs` (of the sizes declared), every byte
    /// of them where it succeeds.
    #[cfg(feature = "sandbox")]
    pub(crate) fn apply_into(
        &self,
        params: &[u8],
        resources: &[Resource],
        inputs: &[&[u8]],
        outs: &mut [&mut [u8]],
        b: Bounds,
    ) -> Decoded<()> {
        let sizes: Vec<u64> = outs.iter().map(|o| o.len() as u64).collect();
        self.check(params, resources, &lens(inputs), &sizes, b.memory_limit, b.task_limits)?;
        self.run(params, resources, inputs, outs, b)
    }

    /// The application checked against the module and the memory limit, before anything of it
    /// is made.
    fn check(
        &self,
        params: &[u8],
        resources: &[Resource],
        inputs: &[u64],
        sizes: &[u64],
        memory_limit: u64,
        task_limits: &[u64],
    ) -> Decoded<()> {
        let c = &*self.0;
        if sizes.is_empty() {
            return invalid("no output");
        }
        if c.arity != 1 + resources.len() + inputs.len() + sizes.len() {
            return invalid(format!("an entry point of {} parameters", c.arity));
        }
        for i in &c.imports {
            let n = match *i {
                Import::Memory(Mem::Resource(i)) => i as usize >= resources.len(),
                Import::Memory(Mem::Input(k)) => k as usize >= inputs.len(),
                Import::Memory(Mem::Output(j)) => j as usize >= sizes.len(),
                _ => false,
            };
            if n {
                return invalid("a memory imported beyond those given");
            }
        }
        // (no limits for a module with classes: the earlier Apply, of the modules of releases)
        if task_limits.len() != c.slots.len() && !(task_limits.is_empty() && c.released) {
            return invalid(format!("{} task limits for {} classes of tasks", task_limits.len(), c.slots.len()));
        }
        let total = self.imported(params, resources, inputs, sizes) + c.working.0 as u128 * 65536;
        if total > memory_limit as u128 {
            return Err(over_limit());
        }
        Ok(())
    }

    /// The bytes of the memories imported but the working memory, as the application makes them.
    fn imported(&self, params: &[u8], resources: &[Resource], inputs: &[u64], sizes: &[u64]) -> u128 {
        let pages = |len: u64| len.div_ceil(65536) as u128;
        let pages: u128 = (self.0.imports.iter())
            .map(|i| match *i {
                Import::Memory(Mem::Params) => pages(params.len() as u64),
                Import::Memory(Mem::Resource(i)) => pages(resources[i as usize].len() as u64),
                Import::Memory(m @ Mem::Input(k)) => self.0.pages(m, inputs[k as usize]) as u128,
                Import::Memory(m @ Mem::Output(j)) => self.0.pages(m, sizes[j as usize]) as u128,
                Import::Memory(Mem::Working) | Import::Func(_) => 0,
            })
            .sum();
        pages * 65536
    }

    /// The application [`check`](Shared::check)ed, its outputs into `outs`.
    fn run(
        &self,
        params: &[u8],
        resources: &[Resource],
        inputs: &[&[u8]],
        outs: &mut [&mut [u8]],
        b: Bounds,
    ) -> Decoded<()> {
        // SAFETY: the inputs and outputs outlive the store, which is dropped within `run_fed`,
        // and so do the references to them in it; the outputs are not reached but by it
        // meanwhile. (Tasks have none of them.)
        let feeds = inputs.iter().map(|i| Feed::Bytes(unsafe { std::slice::from_raw_parts(i.as_ptr(), i.len()) }));
        let drains =
            (outs.iter_mut()).map(|o| Drain::Buf(unsafe { std::slice::from_raw_parts_mut(o.as_mut_ptr(), o.len()) }));
        self.run_fed(params, resources, feeds.collect(), drains.collect(), b)
    }

    /// [`Shared::run`] of the inputs and outputs as the instance takes them, which outlive it.
    fn run_fed(
        &self,
        params: &[u8],
        resources: &[Resource],
        feeds: Vec<Feed>,
        drains: Vec<Drain>,
        b: Bounds,
    ) -> Decoded<()> {
        let Bounds { memory_limit, task_limits, concurrency } = b;
        let c = &*self.0;
        let sizes: Vec<u64> = drains.iter().map(Drain::len).collect();
        let sizes = &sizes[..];
        let lens: Vec<u64> = feeds.iter().map(Feed::len).collect();
        // (the data of the inputs given whole, for a whole module's memories, and to record)
        let data: Vec<Option<&'static [u8]>> = (feeds.iter())
            .map(|f| match f {
                Feed::Bytes(d) => Some(*d),
                Feed::Pull(_) => None,
            })
            .collect();
        let (lens, data) = (&lens, &data);
        let exec = Exec::new();
        let app = Arc::new(App {
            limit: memory_limit,
            task_limits: task_limits.to_vec(),
            classes: c.slots.iter().map(|_| Arc::default()).collect(),
            concurrency: concurrency.to_vec(),
            gangs: AtomicU64::new(0),
            total: Mutex::new(0),
            peak: AtomicU64::new(0),
            instance_peak: AtomicU64::new(0),
            task_peaks: c.slots.iter().map(|_| AtomicU64::new(0)).collect(),
            memory_peaks: c.slots.iter().map(|_| AtomicU64::new(0)).collect(),
            exec: exec.clone(),
            chans: Mutex::default(),
            tasks: AtomicU64::new(0),
            next: AtomicU64::new(1),
            failed: Mutex::default(),
        });
        let mut state = State::new(self.clone(), app.clone(), None);
        state.inputs = feeds.into_iter().map(|feed| Input { feed, memory: None, lo: 0, hi: 0 }).collect();
        state.outputs = drains.into_iter().map(|buf| Output { buf, memory: None, done: 0 }).collect();
        let mut store = B::store(state);

        let run = async move {
            // the memories, holding their data
            let (instance, outputs) = B::instantiate(&mut store, c, &mut |m| match m {
                Mem::Working => MemSpec { min: c.working.0, max: c.working.1, wide: false, init: None },
                Mem::Params => sized(params.len() as u64, Some(params)),
                Mem::Resource(i) => sized(resources[i as usize].len() as u64, Some(&resources[i as usize])),
                Mem::Input(k) => MemSpec::fixed(c.pages(m, lens[k as usize]), data[k as usize].filter(|_| !c.part)),
                Mem::Output(j) => MemSpec::fixed(c.pages(m, sizes[j as usize]), None),
            })
            .await?;
            let mut args = vec![params.len() as i64];
            args.extend(resources.iter().map(|r| r.len() as i64));
            args.extend(lens.iter().map(|&n| n as i64));
            args.extend(sizes.iter().map(|&s| s as i64));
            if let Err(e) = B::call_entry(&mut store, &instance, c.part, &args).await {
                return Err(failure::<B>(&store, e));
            }
            if let Some(e) = store.state().left_over() {
                return e;
            }
            if c.part {
                if store.state().outputs.iter().any(|o| o.done != o.buf.len()) {
                    return invalid("outputs of other sizes than declared");
                }
            } else {
                for (j, m) in outputs.iter().enumerate() {
                    match m {
                        Some(m) => {
                            let (m, state) = store.mem_and_state(*m);
                            let Drain::Buf(buf) = &mut state.outputs[j].buf else { unreachable!("pushed") };
                            buf.copy_from_slice(&m[..buf.len()]);
                        }
                        None => {
                            let Drain::Buf(buf) = &mut store.state_mut().outputs[j].buf else { unreachable!("pushed") };
                            buf.fill(0)
                        }
                    }
                }
            }
            Ok(())
        };
        let r = match exec.block_on(run) {
            Ok(r) => r,
            Err(Stopped::Stopped) => Err(app.failed.lock().unwrap().take().expect("a task failed")),
            Err(Stopped::Deadlock) => invalid("a deadlock: every instance waits"),
        };
        if let Some(log) = APPLIED.lock().unwrap().as_mut() {
            let imported = self.imported(params, resources, lens, sizes) as u64;
            log.push(Applied {
                hash: c.hash,
                params: params.len() as u64,
                params_data: params.to_vec(),
                resources: resources.iter().map(|r| r.len() as u64).collect(),
                inputs: lens.clone(),
                contents: data.iter().map(|d| d.map_or_else(Vec::new, <[u8]>::to_vec)).collect(),
                sizes: sizes.to_vec(),
                imported,
                limit: memory_limit,
                working: app.peak.load(Ordering::Relaxed).saturating_sub(imported),
                instance: app.instance_peak.load(Ordering::Relaxed).saturating_sub(imported),
                tasks: app.task_peaks.iter().map(|p| p.load(Ordering::Relaxed)).collect(),
                task_memories: app.memory_peaks.iter().map(|p| p.load(Ordering::Relaxed)).collect(),
                concurrency: app.concurrency.clone(),
                ok: r.is_ok(),
            });
        }
        r
    }
}

impl<B: Backend> Job<B> {
    /// Runs the task, giving its result.
    async fn run(self) -> Decoded<Vec<u8>> {
        let c = &*self.c.0;
        let task = Task { class: self.class, unit: self.unit.clone(), gang: self.gang };
        let mut store = B::store(State::new(self.c.clone(), self.app.clone(), Some(task)));
        let pages = match &self.start {
            Start::Copy(s, _) => (s.as_slice().len() / 65536).max(c.working.0 as usize),
            // (the minimum, and the regions within it)
            Start::Regions(r) => {
                let end = r.iter().map(|(d, b)| d + b.len() as u64).max().unwrap_or(0);
                (end.div_ceil(65536) as usize).max(c.working.0 as usize)
            }
        } as u32;
        // every memory but the working one empty
        let (instance, _) = B::instantiate(&mut store, c, &mut |m| match m {
            Mem::Working => MemSpec { min: pages as u64, max: c.working.1, wide: false, init: None },
            _ => MemSpec::fixed(0, None),
        })
        .await?;
        // the working memory a copy of the snapshot (on write where the system can), over
        // what the data segments wrote
        let w = store.state().working.expect("a working memory");
        let m = store.mem_mut(w);
        let mut told: Vec<std::ops::Range<u64>> = Vec::new();
        match &self.start {
            Start::Copy(s, upto) => {
                let n = s.as_slice().len();
                s.copy_to(&mut m[..n], usize::try_from(c.clean).unwrap_or(usize::MAX));
                // (the bytes of its last page past the region as instantiated: zeros, past the
                // data segments)
                m[*upto..n].fill(0);
                told.push(0..*upto as u64);
            }
            Start::Regions(r) => {
                for (d, b) in r.iter() {
                    m[*d as usize..][..b.len()].copy_from_slice(b);
                    told.push(*d..*d + b.len() as u64);
                }
            }
        }
        if crate::wasm::POISON.get()
            && let Some(segments) = &c.segments
        {
            poison(m, told.into_iter().chain(segments.iter().cloned()));
        }
        if let Err(e) = B::call_task(&mut store, &instance, self.arg as i32, self.i as i32).await {
            return Err(failure::<B>(&store, e));
        }
        if let Some(e) = store.state().left_over() {
            return e;
        }
        Ok(std::mem::take(&mut store.state_mut().result))
    }
}

impl<B: Backend> Compiled<B> {
    /// The pages of memory `m` sized to fit `len` bytes, within its window where it has one.
    fn pages(&self, m: Mem, len: u64) -> u64 {
        let window = self.windows.iter().find(|w| w.0 == m).map_or(u64::MAX, |w| w.1);
        len.div_ceil(65536).min(window)
    }
}

/// The type of a memory sized to fit `len` bytes, with its data.
fn sized(len: u64, data: Option<&[u8]>) -> MemSpec<'_> {
    MemSpec::fixed(len.div_ceil(65536), data)
}

/// The memory of an [`Access`].
type Mm<A> = <<A as Access>::B as Backend>::Memory;

/// The range `at..at + len` of the working memory of `c`, if within it.
fn working_range<A: Access>(c: &A, at: i32, len: i32) -> Option<(Mm<A>, std::ops::Range<usize>)> {
    let w = c.state().working?;
    let (at, len) = (at as u32 as usize, len as u32 as usize);
    (at.checked_add(len)? <= c.mem_len(w)).then_some((w, at..at + len))
}

/// The channel `c` of the application, with `f`, which leaves the wakers to wake once the
/// channels are unlocked in its second argument: a violation if there is none.
fn with_chan<A: Access, R>(
    c: &A,
    ch: i32,
    f: impl FnOnce(&mut Chan, &mut Vec<Waker>) -> HostResult<R>,
) -> HostResult<R> {
    let mut waiting = Vec::new();
    let mut chans = c.state().app.chans.lock().unwrap();
    let r = match chans.get_mut(ch as u32 as usize) {
        Some(chan) => f(chan, &mut waiting),
        None => violation(format!("channel {ch} not made")),
    };
    drop(chans);
    wake(waiting);
    r
}

/// Takes the sender's end of a channel (the receiver's, if not `send`) for the instance of
/// state `st`: a violation if another has it. Where the application has task limits, the
/// channel must belong to a gang, the instance a task of it or the one that spawned it, and
/// it must not have the other end.
fn take_end<B: Backend>(chan: &mut Chan, send: bool, st: &State<B>) -> HostResult<()> {
    let (id, what) = (st.id, if send { "sending" } else { "receiving" });
    if !st.app.task_limits.is_empty() {
        let Some(o) = &chan.owner else {
            return violation(format!("{what} on a channel before a spawn of a gang gave it"));
        };
        if st.gang != Some(o.gang) && o.spawner != id {
            return violation(format!("{what} on a channel by an instance outside its gang"));
        }
        if (if send { chan.receiver } else { chan.sender }) == Some(id) {
            return violation("both ends of a channel taken by one instance".into());
        }
    }
    let end = if send { &mut chan.sender } else { &mut chan.receiver };
    match *end.get_or_insert(id) == id {
        true => Ok(()),
        false => violation(format!("{what} by two instances")),
    }
}

/// What a message queued counts for toward its limit: its bytes, and at least one (a queue of
/// empty messages holds memory of its own, and would grow with no end under a channel's
/// capacity of the greatest number).
fn queued(msg: &[u8]) -> u64 {
    (msg.len() as u64).max(1)
}

/// A violation where the instance of `c` is a task: functions of part modules.
fn part_only<A: Access>(c: &A, name: &str) -> HostResult<()> {
    match c.state().task {
        true => violation(format!("{name} in a task")),
        false => Ok(()),
    }
}

/// `aqr_request`.
pub(crate) fn request<A: Access>(c: &mut A, k: i32, hi: i64) -> HostResult<()> {
    part_only(c, "aqr_request")?;
    let (k, hi) = (k as u32 as usize, hi as u64);
    let Some((len, Some(mem), lo_k, hi_k)) = c.state().inputs.get(k).map(|i| (i.feed.len(), i.memory, i.lo, i.hi))
    else {
        return violation(format!("aqr_request({k}) of an input not imported"));
    };
    let w = c.mem_len(mem) as u64;
    if !(hi_k..=len).contains(&hi) || hi - lo_k > w {
        return violation(format!("aqr_request({k}, {hi}) outside [{hi_k}, {len}] or window {w}"));
    }
    let (m, state) = c.mem_and_state(mem);
    match &mut state.inputs[k].feed {
        Feed::Bytes(data) => ring_write(m, w, hi_k, &data[hi_k as usize..hi as usize]),
        Feed::Pull(p) => {
            let mut at = hi_k;
            p.get_mut()
                .unwrap()
                .pull(hi, &mut |d| {
                    ring_write(m, w, at, d);
                    at += d.len() as u64;
                })
                .map_err(HostErr::TaskFailed)?;
        }
    }
    state.inputs[k].hi = hi;
    Ok(())
}

/// `aqr_release`.
pub(crate) fn release<A: Access>(c: &mut A, k: i32, lo: i64) -> HostResult<()> {
    part_only(c, "aqr_release")?;
    let (k, lo) = (k as u32 as usize, lo as u64);
    let Some((Some(_), lo_k, hi_k)) = c.state().inputs.get(k).map(|i| (i.memory, i.lo, i.hi)) else {
        return violation(format!("aqr_release({k}) of an input not imported"));
    };
    if !(lo_k..=hi_k).contains(&lo) {
        return violation(format!("aqr_release({k}, {lo}) outside [{lo_k}, {hi_k}]"));
    }
    c.state_mut().inputs[k].lo = lo;
    Ok(())
}

/// `aqr_commit`.
pub(crate) fn commit<A: Access>(c: &mut A, j: i32, hi: i64) -> HostResult<()> {
    part_only(c, "aqr_commit")?;
    let (j, hi) = (j as u32 as usize, hi as u64);
    let Some((done, Some(mem), size)) = c.state().outputs.get(j).map(|o| (o.done, o.memory, o.buf.len())) else {
        return violation(format!("aqr_commit({j}) of an output not imported"));
    };
    let w = c.mem_len(mem) as u64;
    if !(done..=size).contains(&hi) || hi - done > w {
        return violation(format!("aqr_commit({j}, {hi}) outside [{done}, {size}] or window {w}"));
    }
    let (m, state) = c.mem_and_state(mem);
    let out = &mut state.outputs[j];
    // the window's bytes from `done`, wrapping at its end
    let mut at = done;
    while at < hi {
        let from = (at % w) as usize;
        let n = (hi - at).min(w - from as u64) as usize;
        match &mut out.buf {
            Drain::Buf(buf) => buf[at as usize..][..n].copy_from_slice(&m[from..from + n]),
            Drain::Push(p, _) => p.get_mut().unwrap().push(&m[from..from + n]).map_err(HostErr::TaskFailed)?,
        }
        at += n as u64;
    }
    out.done = hi;
    Ok(())
}

/// `aqr_log`.
pub(crate) fn log<A: Access>(c: &mut A, ptr: i32, len: i32) {
    let (ptr, len) = (ptr as u32 as usize, len as u32 as usize);
    if let Some(w) = c.state().working {
        let msg = c.mem(w).get(ptr..ptr.saturating_add(len)).map(<[u8]>::to_vec);
        c.state_mut().last_log = msg;
    }
}

/// `aqr_spawn` of a released module: class 0 and all of the working memory at offset 0.
pub(crate) fn spawn_earlier<A: Access>(c: &mut A, arg: i32, n: i32) -> HostResult<i32> {
    let w = c.state().working.expect("a working memory");
    let m = c.mem(w);
    let start = Start::Copy(Arc::new(Snapshot::new(m)), m.len());
    spawn(c, 0, start, arg as u32, n as u32)
}

/// `aqr_spawn`.
pub(crate) fn spawn_tasks<A: Access>(
    c: &mut A,
    class: i32,
    count: i32,
    records: i32,
    arg: i32,
    n: i32,
) -> HostResult<i32> {
    let (count, records) = (count as u32 as usize, records as u32 as usize);
    let w = c.state().working.expect("a working memory");
    let m = c.mem(w);
    let Some(recs) = count.checked_mul(12).and_then(|l| m.get(records..records.checked_add(l)?)) else {
        return violation(format!("aqr_spawn's {count} records at {records} out of bounds"));
    };
    // (the working memory from 0 past the data segments, as aqr-api's tasks start:
    // a snapshot of its pages, copied on write where the system can)
    let word = |k: usize| u32::from_le_bytes(recs.get(k..k + 4).unwrap_or(&[1; 4]).try_into().unwrap());
    let len = word(4) as usize;
    if count == 1 && word(0) == 0 && word(8) == 0 && len <= m.len() && len as u64 >= c.state().c.0.clean {
        let pages = len.div_ceil(65536) * 65536;
        let start = Start::Copy(Arc::new(Snapshot::new(&m[..pages])), len);
        return spawn(c, class as u32 as usize, start, arg as u32, n as u32);
    }
    let mut regions = Vec::with_capacity(count);
    for r in recs.as_chunks::<12>().0 {
        let u = |k: usize| u32::from_le_bytes(r[k..k + 4].try_into().unwrap()) as usize;
        let (src, len, dst) = (u(0), u(4), u(8));
        let Some(b) = src.checked_add(len).and_then(|e| m.get(src..e)) else {
            return violation(format!("aqr_spawn's region {src}+{len} out of bounds"));
        };
        if dst as u64 + len as u64 > 1 << 32 {
            return violation(format!("aqr_spawn's region to {dst}+{len} past 4 GiB"));
        }
        regions.push((dst as u64, b.to_vec()));
    }
    // (the task's memory has the module's maximum: regions reaching past it fit no memory)
    let end = regions.iter().map(|(d, b)| d + b.len() as u64).max().unwrap_or(0);
    if let Some(max) = c.state().c.0.working.1.filter(|&max| end.div_ceil(65536) > max) {
        return violation(format!("aqr_spawn's regions to {end} past the memory's maximum of {max} pages"));
    }
    spawn(c, class as u32 as usize, Start::Regions(Arc::new(regions)), arg as u32, n as u32)
}

/// `aqr_result`.
pub(crate) fn result<A: Access>(c: &mut A, ptr: i32, len: i32) -> HostResult<()> {
    if !c.state().task {
        return violation("aqr_result outside a task".into());
    }
    let Some((w, r)) = working_range(c, ptr, len) else {
        return violation(format!("aqr_result({ptr}, {len}) out of bounds"));
    };
    let bytes = c.mem(w)[r].to_vec();
    c.state_mut().result = bytes;
    Ok(())
}

/// One poll of `aqr_join`: the instance waits, woken as the task is done.
pub(crate) fn join<A: Access>(c: &A, cx: &mut Context<'_>, h: i32, i: i32) -> Poll<HostResult<i32>> {
    let Some(cell) = c.state().cell(h, i) else {
        return Poll::Ready(violation(format!("aqr_join({h}, {i}) of no task, or one taken")));
    };
    if let Some(why) = c.state().unstartable(&cell) {
        return Poll::Ready(violation(why));
    }
    let mut st = cell.0.lock().unwrap();
    match &st.result {
        None => {
            st.waiting.push(cx.waker().clone());
            Poll::Pending
        }
        Some(Ok(r)) => {
            let len = r.len() as i32;
            st.joined = true;
            Poll::Ready(Ok(len))
        }
        Some(Err(f)) => Poll::Ready(Err(HostErr::TaskFailed(f.clone()))),
    }
}

/// `aqr_take`.
pub(crate) fn take<A: Access>(c: &mut A, h: i32, i: i32, dst: i32, len: i32) -> HostResult<()> {
    let joined = c.state().cell(h, i).filter(|cell| cell.0.lock().unwrap().joined);
    let Some(cell) = joined else {
        return violation(format!("aqr_take({h}, {i}) of a task not joined, or taken"));
    };
    let r = match &mut *cell.0.lock().unwrap() {
        Spawned { result: r @ Some(Ok(_)), .. } => r.take().unwrap().unwrap(),
        _ => unreachable!("joined"),
    };
    let Some((w, range)) = working_range(c, dst, len).filter(|_| len as u32 as usize <= r.len()) else {
        return violation(format!("aqr_take({h}, {i}, {dst}, {len}) out of bounds"));
    };
    c.mem_mut(w)[range].copy_from_slice(&r[..len as u32 as usize]);
    c.state_mut().spawned[h as u32 as usize][i as u32 as usize] = None;
    c.state().app.tasks.fetch_sub(1, Ordering::Relaxed);
    c.state_mut().taken(&cell);
    Ok(())
}

/// `aqr_chan`.
pub(crate) fn chan<A: Access>(c: &mut A, cap: i32) -> HostResult<i32> {
    if cap <= 0 {
        return violation(format!("aqr_chan({cap})"));
    }
    let mut chans = c.state().app.chans.lock().unwrap();
    if chans.len() >= aqr_api::MAX_CHANNELS {
        return exceeded(format!("more than {} channels made", aqr_api::MAX_CHANNELS));
    }
    chans.push(Chan {
        cap: cap as usize,
        msgs: VecDeque::new(),
        closed: false,
        sender: None,
        receiver: None,
        owner: None,
        sending: Vec::new(),
        receiving: Vec::new(),
    });
    let index = chans.len() - 1;
    drop(chans);
    // (the earlier Apply's channels belong to no gang: no task limits, of a module of classes;
    // a module of none has no task limits either, and its channels are to be given all the same)
    if !c.state().app.task_limits.is_empty() || c.state().c.0.slots.is_empty() {
        c.state_mut().pending.push(index);
    }
    Ok(index as i32)
}

/// One poll of `aqr_send`, called again with the same parameters as the instance waits: the
/// message is copied from the memory as it is queued, not before.
pub(crate) fn send<A: Access>(c: &A, cx: &mut Context<'_>, ch: i32, ptr: i32, len: i32) -> Poll<HostResult<()>> {
    let Some((w, range)) = working_range(c, ptr, len) else {
        return Poll::Ready(violation(format!("aqr_send({ch}, {ptr}, {len}) out of bounds")));
    };
    let app = c.state().app.clone();
    let r = with_chan(c, ch, |chan, waiting| {
        take_end(chan, true, c.state())?;
        if chan.closed {
            return violation(format!("aqr_send({ch}) after closing"));
        }
        if chan.msgs.len() >= chan.cap {
            chan.sending.push(cx.waker().clone());
            return Ok(false);
        }
        let m = c.mem(w)[range].to_vec();
        match &chan.owner {
            Some(o) => o.unit.message(&app, queued(&m), 0)?,
            None => app.account(queued(&m), 0)?,
        }
        chan.msgs.push_back(m);
        waiting.append(&mut chan.receiving);
        Ok(true)
    });
    match r {
        Ok(false) => Poll::Pending,
        Ok(true) => Poll::Ready(Ok(())),
        Err(e) => Poll::Ready(Err(e)),
    }
}

/// One poll of `aqr_recv`.
pub(crate) fn recv<A: Access>(c: &mut A, cx: &mut Context<'_>, ch: i32, dst: i32, cap: i32) -> Poll<HostResult<i32>> {
    let app = c.state().app.clone();
    let r = with_chan(c, ch, |chan, waiting| {
        take_end(chan, false, c.state())?;
        let Some(m) = chan.msgs.front() else {
            if chan.closed {
                return Ok(Some(Err(-1)));
            }
            chan.receiving.push(cx.waker().clone());
            return Ok(None);
        };
        if m.len() > cap as u32 as usize {
            return Ok(Some(Err(m.len() as i32)));
        }
        let m = chan.msgs.pop_front().unwrap();
        match &chan.owner {
            Some(o) => o.unit.message(&app, 0, queued(&m))?,
            None => app.account(0, queued(&m))?,
        }
        waiting.append(&mut chan.sending);
        Ok(Some(Ok(m)))
    });
    // (too long a message left queued, or none to come)
    let m = match r {
        Ok(None) => return Poll::Pending,
        Ok(Some(Ok(m))) => m,
        Ok(Some(Err(n))) => return Poll::Ready(Ok(n)),
        Err(e) => return Poll::Ready(Err(e)),
    };
    let Some((w, range)) = working_range(c, dst, m.len() as i32) else {
        return Poll::Ready(violation(format!("aqr_recv({ch}, {dst}) out of bounds")));
    };
    c.mem_mut(w)[range].copy_from_slice(&m);
    Poll::Ready(Ok(m.len() as i32))
}

/// `aqr_close`.
pub(crate) fn close<A: Access>(c: &A, ch: i32) -> HostResult<()> {
    with_chan(c, ch, |chan, waiting| {
        take_end(chan, true, c.state())?;
        chan.closed = true;
        waiting.append(&mut chan.receiving);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The concurrency is lowered one at a time in the class of the largest limit, each to 1 before the
    /// next; the earlier Apply, no bound and unknown limits leave the slots.
    #[test]
    fn concurrency_chosen() {
        let (m, t) = (1000, [100, 400, 50]);
        let slots = [8, 4, 8];
        let at = |bound| choose_concurrency(&slots, m, &t, bound);
        // 1000 + 800 + 1600 + 400
        assert_eq!(at(3800).unwrap(), [8, 4, 8]);
        assert_eq!(at(u64::MAX).unwrap(), [8, 4, 8]);
        assert_eq!(at(3799).unwrap(), [8, 3, 8]);
        assert_eq!(at(2600).unwrap(), [8, 1, 8]);
        // then the next largest
        assert_eq!(at(2599).unwrap(), [7, 1, 8]);
        assert_eq!(at(2200).unwrap(), [4, 1, 8]);
        assert_eq!(at(1900).unwrap(), [1, 1, 8]);
        assert_eq!(at(1899).unwrap(), [1, 1, 7]);
        assert_eq!(at(1000 + 100 + 400 + 50).unwrap(), [1, 1, 1]);
        // short of one each
        assert!(matches!(at(1549), Err(Failure::Resource(_))));
        // no limits (the earlier Apply), and a class of unknown limit (it counts for nothing)
        assert_eq!(choose_concurrency(&slots, m, &[], 10).unwrap(), [8, 4, 8]);
        let unknown = [100, aqr_formula::NO_LIMIT, 50];
        assert_eq!(choose_concurrency(&slots, m, &unknown, 2000).unwrap(), [6, 4, 8]);
        assert!(choose_concurrency(&slots, aqr_formula::NO_LIMIT, &unknown, 100).is_err());
        assert_eq!(choose_concurrency(&slots, aqr_formula::NO_LIMIT, &unknown, 150).unwrap(), [1, 4, 1]);
    }
}
