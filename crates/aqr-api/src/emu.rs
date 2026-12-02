//! A native emulation of the host, following the spec's "apply a module".
//!
//! Every memory is created whether the module uses it or not, and the memory limit is not enforced.
//! A trap is a panic, which [`apply`] catches as a [`Failure`]; so are the violations of
//! the host functions, which the spec signals as errors to the invocation.
//! The last `aqr_log` message goes to the [`Failure`] (to stderr outside [`apply`]).
//!
//! Tasks (`crate::task`) run on threads of their own from their spawn, with every memory but
//! the working one empty to them and the functions of part modules a violation; a task's trap is
//! resumed where it is joined. Channels (`crate::chan`) are queues between them, whose ends
//! are threads; there is no telling a deadlock, but for a trap after 30 s of waiting.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Once, OnceLock};

use crate::stack::pages;

/// What a host that traces its threads (`aqr_common::trace`, which this crate cannot use: it is
/// a dependency of that one on Wasm) gives [`set_tracing`].
pub struct Tracing {
    /// Called on a thread spawning tasks: what the new thread takes of it (the item and spans
    /// of its work, say), a function the new thread calls first, which returns what it keeps
    /// until it ends.
    pub inherit: fn() -> Inherited,
    /// Called as the calling thread starts waiting for another (joining a task, a channel); what
    /// is returned is dropped as the wait ends.
    pub wait: fn(&'static str) -> Box<dyn Any>,
}

static TRACING: OnceLock<Tracing> = OnceLock::new();

/// Tells how threads are traced (the first call only).
pub fn set_tracing(t: Tracing) {
    _ = TRACING.set(t);
}

/// What a thread spawned takes of the one spawning it ([`Tracing::inherit`]): called first, it
/// returns what the thread keeps until it ends.
pub type Inherited = Box<dyn FnOnce() -> Box<dyn Any> + Send>;

/// What the calling thread gives the thread it spawns ([`Tracing::inherit`]).
#[cfg(feature = "alloc")]
fn inherit() -> Option<Inherited> {
    TRACING.get().map(|t| (t.inherit)())
}

/// The calling thread waiting for `what`, until the result is dropped.
#[cfg(feature = "alloc")]
pub(crate) fn waiting(what: &'static str) -> Option<Box<dyn Any>> {
    TRACING.get().map(|t| (t.wait)(what))
}

/// Whole or part module, after the exported entry point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Whole,
    Part,
}

/// An entry point, as defined by [`entry!`](crate::entry).
#[derive(Clone, Copy)]
pub struct Entry {
    pub kind: Kind,
    /// The windows of the memories of its inputs and outputs.
    pub windows: &'static [crate::Window],
    pub arity: usize,
    pub call: fn(&[u64]),
}

impl Entry {
    /// The entry point of a part module of `windows`, taking `arity` lengths.
    pub const fn part(windows: &'static [crate::Window], arity: usize, call: fn(&[u64])) -> Entry {
        Entry { kind: Kind::Part, windows, arity, call }
    }
}

/// A failure of an application, with what went wrong and the last `aqr_log` message before it:
/// an invalid archive's, or a resource failure's (a limit of the host exceeded: `resource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub what: String,
    pub log: Option<Vec<u8>>,
    pub resource: bool,
}

impl std::fmt::Display for Failure {
    /// What went wrong, then the module's last message before it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.log {
            Some(log) => write!(f, "{}: {}", self.what, String::from_utf8_lossy(log)),
            None => f.write_str(&self.what),
        }
    }
}

fn failure(what: String) -> Failure {
    Failure { what, log: None, resource: false }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemId {
    Params,
    Output(u32),
    Input(u32),
    Resource(u32),
}

/// The payload of a panic signalling an error to the invocation: a violation (an invalid
/// archive), or a limit of the host exceeded (a resource failure).
struct Trap {
    msg: String,
    resource: bool,
}

/// An input of a part module's application streamed ([`apply_streaming`]): pulled as the
/// module requests it.
pub trait Feed {
    fn len(&self) -> u64;

    /// Its bytes from where they were pulled to before up to `hi`, given to `put` in order.
    /// An error fails the application (as a trap, with its message).
    fn pull(&mut self, hi: u64, put: &mut dyn FnMut(&[u8])) -> Result<(), String>;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// An input given as a slice, pulled from it as the module asks (not copied whole).
pub struct SliceFeed<'a> {
    data: &'a [u8],
    at: u64,
}

impl<'a> SliceFeed<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        SliceFeed { data, at: 0 }
    }
}

impl Feed for SliceFeed<'_> {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn pull(&mut self, hi: u64, put: &mut dyn FnMut(&[u8])) -> Result<(), String> {
        put(&self.data[self.at as usize..hi as usize]);
        self.at = hi;
        Ok(())
    }
}

/// An output of a part module's application streamed ([`apply_streaming`]): taking its bytes
/// as the module commits them.
pub trait Drain {
    fn push(&mut self, d: &[u8]) -> Result<(), String>;
}

impl Drain for Vec<u8> {
    fn push(&mut self, d: &[u8]) -> Result<(), String> {
        self.extend_from_slice(d);
        Ok(())
    }
}

/// The data of an input: the memory of a whole module's (sized to fit, and the data's length),
/// or a part module's, pulled.
enum In {
    Whole(Vec<u8>, u64),
    Pull(&'static mut dyn Feed),
}

impl In {
    fn len(&self) -> u64 {
        match self {
            In::Whole(_, len) => *len,
            In::Pull(f) => f.len(),
        }
    }
}

/// The bytes of an output committed: kept, or pushed (so many of them).
enum Committed {
    Kept(Vec<u8>),
    Pushed(&'static mut dyn Drain, u64),
}

impl Committed {
    fn len(&self) -> u64 {
        match self {
            Committed::Kept(d) => d.len() as u64,
            Committed::Pushed(_, n) => *n,
        }
    }
}

struct Host {
    kind: Kind,
    params: Vec<u8>,
    resources: Vec<Vec<u8>>,
    inputs: Vec<Vec<u8>>,
    outputs: Vec<Vec<u8>>,
    /// The data of the inputs and their visible ranges, and the outputs so far (what a part
    /// module requests and commits).
    data: Vec<In>,
    visible: Vec<(u64, u64)>,
    committed: Vec<Committed>,
    sizes: Vec<u64>,
    last_log: Option<Vec<u8>>,
    /// The number of channels it made, and the ids of those of the application (shared with its tasks).
    #[cfg(feature = "alloc")]
    chans: usize,
    #[cfg(feature = "alloc")]
    made: Made,
    /// How deep within tasks the code runs, and the empty memory they see.
    task: u32,
    empty: Vec<u8>,
}

thread_local! {
    /// The host of the application this thread runs (null: none). A pointer, not a borrow: an
    /// application may pull its inputs from (or push its outputs to) another application run on
    /// the same thread within the call (a decoder's chain of part applications), which installs
    /// its own host for the while and puts this one back ([`run`]); and the host is off the
    /// thread while a call has it ([`current`]), so nothing reaches it twice.
    static HOST: std::cell::Cell<*mut Host> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    /// The channels this thread made that no spawn has given to a gang yet, and the gang it is a
    /// task of.
    static PENDING: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    static GANG: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn sized_to_fit(data: &[u8]) -> Vec<u8> {
    let mut mem = data.to_vec();
    mem.resize(pages(data.len() as u64) as usize, 0);
    mem
}

/// A memory of zeros sized to fit `len` bytes, within `window` pages where given.
fn zeros(len: usize, window: Option<u64>) -> Vec<u8> {
    vec![0; pages(len as u64).min(window.map_or(u64::MAX, |w| w * 65536)) as usize]
}

/// Applies the module `entry` to `inputs`, `resources` and `params` with the declared output sizes
/// `sizes`; returns the outputs.
/// For tests: the task (of each spawn of this thread) whose thread fails to start, as where the
/// system lets no more threads start (`usize::MAX`: none).
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub fn test_spawn_fails_at(task: usize) {
    SPAWN_FAILS_AT.set(task);
}

/// For tests: how many channels the process holds (made and not reclaimed).
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub fn test_channels_held() -> usize {
    CHANS.read().unwrap_or_else(|e| e.into_inner()).iter().flatten().count()
}

#[cfg(feature = "alloc")]
std::thread_local! {
    static SPAWN_FAILS_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

pub fn apply(
    entry: &Entry,
    inputs: &[&[u8]],
    resources: &[&[u8]],
    params: &[u8],
    sizes: &[u64],
) -> Result<Vec<Vec<u8>>, Failure> {
    if entry.kind == Kind::Part {
        let mut feeds: Vec<SliceFeed> = inputs.iter().map(|i| SliceFeed::new(i)).collect();
        let mut feeds: Vec<&mut dyn Feed> = feeds.iter_mut().map(|f| f as _).collect();
        let mut outputs: Vec<Vec<u8>> = sizes.iter().map(|_| Vec::new()).collect();
        let mut drains: Vec<&mut dyn Drain> = outputs.iter_mut().map(|o| o as _).collect();
        apply_streaming(entry, &mut feeds, resources, params, &mut drains, sizes)?;
        return Ok(outputs);
    }
    let data = inputs.iter().map(|i| In::Whole(sized_to_fit(i), i.len() as u64)).collect();
    let committed = sizes.iter().map(|_| Committed::Kept(Vec::new())).collect();
    let host = run(entry, data, committed, resources, params, sizes)?;
    let outputs: Vec<Vec<u8>> = host
        .outputs
        .into_iter()
        .zip(sizes)
        .map(|(mut o, &s)| {
            o.truncate(s as usize);
            o
        })
        .collect();
    for (j, (o, &size)) in outputs.iter().zip(sizes).enumerate() {
        if o.len() as u64 != size {
            return Err(failure(format!("output {j} of {} bytes, not {size}", o.len())));
        }
    }
    Ok(outputs)
}

/// [`apply`] of a part module, its inputs pulled from `inputs` as it requests them and its
/// outputs pushed to `outputs` as it commits them, on the calling thread: as the spec's
/// "apply a module" allows a host to.
pub fn apply_streaming(
    entry: &Entry,
    inputs: &mut [&mut dyn Feed],
    resources: &[&[u8]],
    params: &[u8],
    outputs: &mut [&mut dyn Drain],
    sizes: &[u64],
) -> Result<(), Failure> {
    if entry.kind != Kind::Part {
        return Err(failure("a whole module streamed".into()));
    }
    if outputs.len() != sizes.len() {
        return Err(failure("outputs of other sizes than declared".into()));
    }
    // SAFETY: the inputs and outputs outlive the host, which `run` takes back before it returns
    let data = (inputs.iter_mut())
        .map(|f| In::Pull(unsafe { std::mem::transmute::<&mut dyn Feed, &'static mut dyn Feed>(&mut **f) }))
        .collect();
    let committed = (outputs.iter_mut())
        .map(|d| {
            Committed::Pushed(unsafe { std::mem::transmute::<&mut dyn Drain, &'static mut dyn Drain>(&mut **d) }, 0)
        })
        .collect();
    let host = run(entry, data, committed, resources, params, sizes)?;
    for (j, (o, &size)) in host.committed.iter().zip(sizes).enumerate() {
        if o.len() != size {
            return Err(failure(format!("output {j} of {} bytes, not {size}", o.len())));
        }
    }
    Ok(())
}

/// Runs `entry` on the host of inputs `data` and outputs `committed`: the host once it returns.
fn run(
    entry: &Entry,
    mut data: Vec<In>,
    committed: Vec<Committed>,
    resources: &[&[u8]],
    params: &[u8],
    sizes: &[u64],
) -> Result<Host, Failure> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let prev = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if info.payload().downcast_ref::<Trap>().is_none() {
                prev(info)
            }
        }));
    });

    if sizes.is_empty() {
        return Err(failure("no output".into()));
    }
    let sizes_usize = sizes
        .iter()
        .map(|&s| usize::try_from(s).map_err(|_| failure("declared output size too large".into())))
        .collect::<Result<Vec<_>, _>>()?;
    let lens: Vec<u64> = data.iter().map(In::len).collect();
    let host = Host {
        kind: entry.kind,
        params: sized_to_fit(params),
        resources: resources.iter().map(|r| sized_to_fit(r)).collect(),
        inputs: (data.iter_mut().enumerate())
            .map(|(k, i)| match i {
                In::Whole(mem, _) => std::mem::take(mem),
                In::Pull(f) => zeros(f.len() as usize, crate::Window::of(entry.windows, false, k as u32)),
            })
            .collect(),
        outputs: (sizes_usize.iter().enumerate())
            .map(|(j, &s)| zeros(s, crate::Window::of(entry.windows, true, j as u32)))
            .collect(),
        data,
        visible: vec![(0, 0); lens.len()],
        committed,
        sizes: sizes.to_vec(),
        last_log: None,
        #[cfg(feature = "alloc")]
        chans: 0,
        #[cfg(feature = "alloc")]
        made: Made::default(),
        task: 0,
        empty: Vec::new(),
    };
    // (an application of the same thread's put back as this one ends: see HOST)
    let mut host = Box::new(host);
    let outer = HOST.replace(&mut *host);
    let pending_outer = PENDING.with_borrow_mut(std::mem::take);

    let mut args = vec![params.len() as u64];
    args.extend(resources.iter().map(|r| r.len() as u64));
    args.extend(&lens);
    args.extend(sizes);
    let result = if args.len() != entry.arity {
        Err(failure(format!("entry point takes {} arguments, not {}", entry.arity, args.len())))
    } else {
        panic::catch_unwind(AssertUnwindSafe(|| (entry.call)(&args))).map_err(|payload| {
            if let Some(Trap { msg, resource }) = payload.downcast_ref() {
                Failure { resource: *resource, ..failure(msg.clone()) }
            } else if let Some(msg) = payload.downcast_ref::<&str>() {
                failure(format!("trap: {msg}"))
            } else if let Some(msg) = payload.downcast_ref::<String>() {
                failure(format!("trap: {msg}"))
            } else {
                failure("trap".into())
            }
        })
    };
    HOST.set(outer);
    #[cfg(feature = "alloc")]
    reclaim(&host.made);
    let pending = PENDING.with_borrow_mut(|p| std::mem::replace(p, pending_outer));
    let result = result.and_then(|()| {
        // (no spawn gave the channels made last to a gang)
        match pending.is_empty() {
            true => Ok(()),
            false => Err(failure("channels made were not given to a gang".into())),
        }
    });
    result.map_err(|f| Failure { log: host.last_log.take(), ..f })?;
    Ok(*host)
}

fn trap(msg: String) -> ! {
    panic::panic_any(Trap { msg, resource: false })
}

/// Traps for a limit of the host exceeded: a resource failure.
#[cfg(feature = "alloc")]
fn exceeded(msg: String) -> ! {
    panic::panic_any(Trap { msg, resource: true })
}

/// The host of a task of an application of `kind`.
#[cfg(feature = "alloc")]
fn task_host(kind: Kind, made: Made) -> Host {
    Host {
        kind,
        params: Vec::new(),
        resources: Vec::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
        data: Vec::new(),
        visible: Vec::new(),
        committed: Vec::new(),
        sizes: Vec::new(),
        last_log: None,
        chans: 0,
        made,
        task: 1,
        empty: Vec::new(),
    }
}

/// A channel: its messages queued, the threads at its ends as they first use them, and the gang
/// it belongs to (its identity and the thread that spawned it) once a spawn gave it.
#[cfg(feature = "alloc")]
struct Chan {
    cap: usize,
    msgs: std::collections::VecDeque<Vec<u8>>,
    closed: bool,
    sender: Option<std::thread::ThreadId>,
    receiver: Option<std::thread::ThreadId>,
    owner: Option<(u64, std::thread::ThreadId)>,
}

/// The identity of the next gang.
#[cfg(feature = "alloc")]
static GANGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A channel as the threads share it: its state, and the threads waiting for a change of it,
/// each side on a condition variable of its own (under the state's lock, so that a change is
/// never missed). Only the events of the channel wake its waiters.
#[cfg(feature = "alloc")]
struct Shared {
    state: std::sync::Mutex<Chan>,
    /// Signalled as a message is queued or the channel closed: the receiver waits here.
    readable: std::sync::Condvar,
    /// Signalled as a message is taken: the sender waits here.
    writable: std::sync::Condvar,
}

/// What a thread does to a channel: the condition variable it waits on, and the one it wakes.
#[cfg(feature = "alloc")]
#[derive(Clone, Copy, PartialEq)]
enum Op {
    Send,
    Recv,
    Close,
}

/// The channels of the process (read for each use, written as one is made or reclaimed): a slot is
/// empty once the application that made its channel has ended, and made again for another.
#[cfg(feature = "alloc")]
static CHANS: std::sync::RwLock<Vec<Option<std::sync::Arc<Shared>>>> = std::sync::RwLock::new(Vec::new());

/// The channels of an application (its tasks' too), which are reclaimed as it ends.
#[cfg(feature = "alloc")]
type Made = std::sync::Arc<std::sync::Mutex<Vec<u32>>>;

/// Frees the channels of `made`.
#[cfg(feature = "alloc")]
fn reclaim(made: &Made) {
    let mut chans = CHANS.write().unwrap_or_else(|e| e.into_inner());
    for c in std::mem::take(&mut *made.lock().unwrap_or_else(|e| e.into_inner())) {
        chans[c as usize] = None;
    }
}

#[cfg(feature = "alloc")]
std::thread_local! {
    /// The channels this thread sent to or closed, which it closes as it ends.
    static SENT: RefCell<Vec<std::sync::Arc<Shared>>> = const { RefCell::new(Vec::new()) };
}

/// The channel `c`, with `f` (which may wait for a change of the channel and return `None` to wait
/// again) as `op`.
#[cfg(feature = "alloc")]
fn with_chan<R>(c: u32, op: Op, mut f: impl FnMut(&mut Chan) -> Result<Option<R>, String>) -> R {
    let shared = CHANS.read().unwrap_or_else(|e| e.into_inner()).get(c as usize).cloned().flatten();
    let Some(shared) = shared else { trap(format!("channel {c} not made")) };
    let mut ch = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match f(&mut ch) {
            Ok(Some(r)) => {
                let me = std::thread::current().id();
                let sent = op != Op::Recv && ch.sender == Some(me) && GANG.get().is_some();
                drop(ch);
                match op {
                    Op::Recv => shared.writable.notify_one(),
                    Op::Send | Op::Close => shared.readable.notify_one(),
                }
                if sent {
                    SENT.with_borrow_mut(|s| {
                        if !s.last().is_some_and(|l| std::sync::Arc::ptr_eq(l, &shared)) {
                            s.push(shared.clone())
                        }
                    });
                }
                return r;
            }
            Ok(None) => {
                let _w = waiting(if op == Op::Recv { "recv" } else { "send" });
                let cv = if op == Op::Recv { &shared.readable } else { &shared.writable };
                let (g, t) = cv.wait_timeout(ch, std::time::Duration::from_secs(30)).unwrap_or_else(|e| e.into_inner());
                if t.timed_out() {
                    drop(g);
                    trap(format!("channel {c} waited for 30 s: a deadlock?"));
                }
                ch = g;
            }
            Err(msg) => {
                drop(ch);
                trap(msg)
            }
        }
    }
}

/// Takes an end of the channel `ch` for the calling thread, its sender's if `send`: the channel
/// must belong to a gang, the thread a task of it or the one that spawned it, and not the other
/// end.
#[cfg(feature = "alloc")]
fn end_of(ch: &mut Chan, send: bool) -> Result<(), String> {
    let me = std::thread::current().id();
    let Some((gang, spawner)) = ch.owner else {
        return Err("a channel taken before a spawn of a gang gave it".into());
    };
    if GANG.get() != Some(gang) && spawner != me {
        return Err("a channel taken by an instance outside its gang".into());
    }
    let (end, other, what) =
        if send { (&mut ch.sender, ch.receiver, "sending") } else { (&mut ch.receiver, ch.sender, "receiving") };
    if other == Some(me) {
        return Err("both ends of a channel taken by one instance".into());
    }
    match *end.get_or_insert(me) == me {
        true => Ok(()),
        false => Err(format!("{what} by two instances")),
    }
}

/// `f` of the host of the application this thread runs, if any. The host is taken off the
/// thread while `f` has it, and put back after (however `f` ends): what `f` calls out to (a
/// feed's pull, a drain's push) may call the emulation again, which must not reach this host a
/// second time, as `f` holds it (an application run there installs its own and puts none back).
fn current<R>(f: impl FnOnce(&mut Host) -> R) -> Option<R> {
    struct Back(*mut Host);
    impl Drop for Back {
        fn drop(&mut self) {
            HOST.set(self.0);
        }
    }
    let back = Back(HOST.replace(std::ptr::null_mut()));
    // SAFETY: the host installed lives until it is taken off again (`run`, a task's thread),
    // is reached only from this thread, and (off the thread until `back` is dropped) only here
    let h = unsafe { back.0.as_mut() }?;
    Some(f(h))
}

fn with<R>(f: impl FnOnce(&mut Host) -> Result<R, String>) -> R {
    let r = current(f).expect("aqr_api used outside emu::apply");
    r.unwrap_or_else(|msg| trap(msg))
}

impl Host {
    fn mem(&mut self, id: MemId) -> Result<&mut Vec<u8>, String> {
        if self.task > 0 {
            self.empty.clear();
            return Ok(&mut self.empty);
        }
        match id {
            MemId::Params => Ok(&mut self.params),
            MemId::Output(j) => self.outputs.get_mut(j as usize).ok_or_else(|| format!("aqr_output{j} imported")),
            MemId::Input(k) => self.inputs.get_mut(k as usize).ok_or_else(|| format!("aqr_input{k} imported")),
            MemId::Resource(i) => self.resources.get_mut(i as usize).ok_or_else(|| format!("aqr_resource{i} imported")),
        }
    }

    fn part(&self, func: &str) -> Result<(), String> {
        if self.kind == Kind::Whole {
            Err(format!("whole module imports {func}"))
        } else if self.task > 0 {
            Err(format!("{func} in a task"))
        } else {
            Ok(())
        }
    }
}

fn range(size: usize, at: u64, len: u64) -> Result<std::ops::Range<usize>, String> {
    match at.checked_add(len) {
        Some(end) if end <= size as u64 => Ok(at as usize..end as usize),
        _ => Err(format!("out of bounds memory access at {at}+{len}")),
    }
}

pub(crate) mod sys {
    use super::{Committed, In, MemId, range, with};

    pub fn size(id: MemId) -> u64 {
        with(|h| Ok(h.mem(id)?.len() as u64))
    }

    pub fn read(id: MemId, src: u64, dst: &mut [u8]) {
        with(|h| {
            let mem = h.mem(id)?;
            dst.copy_from_slice(&mem[range(mem.len(), src, dst.len() as u64)?]);
            Ok(())
        })
    }

    pub fn copy_to_output(j: u32, id: MemId, dst: u64, src: u64, len: u64) {
        with(|h| {
            let from = range(h.mem(id)?.len(), src, len)?;
            if id == MemId::Output(j) {
                let out = h.mem(id)?;
                let to = range(out.len(), dst, len)?;
                out.copy_within(from, to.start);
                return Ok(());
            }
            // (the source taken out of its place, to read it while the output is written)
            let bytes = std::mem::take(h.mem(id)?);
            let copied = h.mem(MemId::Output(j)).and_then(|out| {
                let to = range(out.len(), dst, len)?;
                out[to].copy_from_slice(&bytes[from]);
                Ok(())
            });
            *h.mem(id)? = bytes;
            copied
        })
    }

    pub fn write_output(j: u32, dst: u64, src: &[u8]) {
        with(|h| {
            let out = h.mem(MemId::Output(j))?;
            let r = range(out.len(), dst, src.len() as u64)?;
            out[r].copy_from_slice(src);
            Ok(())
        })
    }

    pub fn request(k: u32, hi: u64) {
        with(|h| {
            h.part("aqr_request")?;
            let w = h.mem(MemId::Input(k))?.len() as u64;
            let len = h.data[k as usize].len();
            let (lo_k, hi_k) = h.visible[k as usize];
            if !(hi_k..=len).contains(&hi) || hi - lo_k > w {
                return Err(format!("aqr_request({k}, {hi}) outside [{hi_k}, {len}] or window {w}"));
            }
            let mem = &mut h.inputs[k as usize];
            let mut at = hi_k;
            let mut put = |mut d: &[u8]| {
                while !d.is_empty() {
                    let from = (at % w) as usize;
                    let n = d.len().min(w as usize - from);
                    mem[from..from + n].copy_from_slice(&d[..n]);
                    (at, d) = (at + n as u64, &d[n..]);
                }
            };
            match &mut h.data[k as usize] {
                In::Whole(..) => unreachable!("a whole module requests nothing"),
                In::Pull(f) => f.pull(hi, &mut put)?,
            }
            h.visible[k as usize].1 = hi;
            Ok(())
        })
    }

    pub fn release(k: u32, lo: u64) {
        with(|h| {
            h.part("aqr_release")?;
            h.mem(MemId::Input(k))?;
            let (lo_k, hi_k) = h.visible[k as usize];
            if !(lo_k..=hi_k).contains(&lo) {
                return Err(format!("aqr_release({k}, {lo}) outside [{lo_k}, {hi_k}]"));
            }
            h.visible[k as usize].0 = lo;
            Ok(())
        })
    }

    pub fn commit(j: u32, hi: u64) {
        with(|h| {
            h.part("aqr_commit")?;
            let w = h.mem(MemId::Output(j))?.len() as u64;
            let (len, size) = (h.committed[j as usize].len(), h.sizes[j as usize]);
            if !(len..=size).contains(&hi) || hi - len > w {
                return Err(format!("aqr_commit({j}, {hi}) outside [{len}, {size}] or window {w}"));
            }
            let mem = &h.outputs[j as usize];
            let mut at = len;
            while at < hi {
                let from = (at % w) as usize;
                let n = (hi - at).min(w - from as u64) as usize;
                match &mut h.committed[j as usize] {
                    Committed::Kept(d) => d.extend_from_slice(&mem[from..from + n]),
                    Committed::Pushed(p, done) => {
                        p.push(&mem[from..from + n])?;
                        *done += n as u64;
                    }
                }
                at += n as u64;
            }
            Ok(())
        })
    }

    pub fn heartbeat() {}

    /// Starts the `n` tasks of `rec`, each on a thread of its own, within the application if
    /// any.
    ///
    /// # Safety
    /// What `rec` refers to outlives the threads (joined as `Tasks` are dropped).
    #[cfg(feature = "alloc")]
    pub unsafe fn spawn(
        rec: &crate::task::Record,
        n: usize,
        gang: bool,
    ) -> Vec<Option<std::thread::JoinHandle<Vec<u8>>>> {
        if n > crate::MAX_TASKS {
            super::exceeded(format!("{n} tasks spawned at once, over {}", crate::MAX_TASKS));
        }
        struct Send(crate::task::Record);
        // SAFETY: the closure `rec` refers to is `Sync`, and outlives the threads
        unsafe impl std::marker::Send for Send {}
        let (kind, made) = super::current(|h| (h.kind, h.made.clone())).unzip();
        // (the channels made so far are given to this gang, or there are none to give)
        let pending = super::PENDING.with_borrow_mut(std::mem::take);
        let id = super::GANGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if gang {
            let me = std::thread::current().id();
            let chans = super::CHANS.read().unwrap_or_else(|e| e.into_inner());
            for &c in &pending {
                chans[c as usize].as_ref().unwrap().state.lock().unwrap_or_else(|e| e.into_inner()).owner =
                    Some((id, me));
            }
        } else if !pending.is_empty() {
            super::trap("a spawn of tasks that are no gang, with channels made and not given".into());
        }
        let gang = gang.then_some(id);
        // (the spawner's item and spans: what the tasks do is its work)
        let mut inherit: Vec<_> = (0..n).map(|_| super::inherit()).collect();
        let mut started = Vec::with_capacity(n);
        for i in 0..n {
            let rec = Send(rec.clone());
            let inherit = inherit[i].take();
            let made = made.clone();
            let fails = super::SPAWN_FAILS_AT.get() == i;
            let builder = std::thread::Builder::new();
            let spawned = if fails {
                Err(std::io::Error::other("injected"))
            } else {
                builder.spawn(move || {
                    let rec = rec;
                    let _traced = inherit.map(|f| f());
                    // (the task's host, this thread's while it runs)
                    let mut host = kind.map(|k| Box::new(super::task_host(k, made.unwrap())));
                    super::HOST.set(host.as_deref_mut().map_or(std::ptr::null_mut(), |h| h as *mut _));
                    struct Unset;
                    impl Drop for Unset {
                        fn drop(&mut self) {
                            super::HOST.set(std::ptr::null_mut());
                        }
                    }
                    let _unset = Unset;
                    super::GANG.set(gang);
                    // (the channels it sent to closed as it ends, however it does)
                    struct End;
                    impl Drop for End {
                        fn drop(&mut self) {
                            for c in super::SENT.with_borrow_mut(std::mem::take) {
                                c.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                                c.readable.notify_one();
                            }
                        }
                    }
                    let _end = End;
                    let out = rec.0.call(i);
                    if !super::PENDING.with_borrow(Vec::is_empty) {
                        super::trap("a task ended with channels made and not given to a gang".into());
                    }
                    out
                })
            };
            match spawned {
                Ok(h) => started.push(Some(h)),
                // (the tasks started joined before this fails, as they use what `rec` refers to:
                // the gang's channels closed first, so that none waits for a task not started)
                Err(e) => {
                    let chans = super::CHANS.read().unwrap_or_else(|e| e.into_inner());
                    for &c in &pending {
                        let s = chans[c as usize].as_ref().unwrap();
                        s.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                        s.readable.notify_all();
                        s.writable.notify_all();
                    }
                    drop(chans);
                    for h in started.into_iter().flatten() {
                        let _ = h.join();
                    }
                    super::exceeded(format!("task {i} of {n} not started: {e}"));
                }
            }
        }
        started
    }

    #[cfg(feature = "alloc")]
    pub fn chan(cap: u32) -> u32 {
        if super::current(|h| {
            h.chans += 1;
            h.chans > crate::MAX_CHANNELS
        }) == Some(true)
        {
            super::exceeded(format!("more than {} channels made", crate::MAX_CHANNELS));
        }
        let mut chans = super::CHANS.write().unwrap_or_else(|e| e.into_inner());
        let shared = Some(std::sync::Arc::new(super::Shared {
            state: std::sync::Mutex::new(super::Chan {
                cap: cap as usize,
                msgs: Default::default(),
                closed: false,
                sender: None,
                receiver: None,
                owner: None,
            }),
            readable: Default::default(),
            writable: Default::default(),
        }));
        let c = match chans.iter().position(Option::is_none) {
            Some(c) => {
                chans[c] = shared;
                c
            }
            None => {
                chans.push(shared);
                chans.len() - 1
            }
        } as u32;
        super::current(|h| h.made.lock().unwrap_or_else(|e| e.into_inner()).push(c));
        super::PENDING.with_borrow_mut(|p| p.push(c));
        c
    }

    #[cfg(feature = "alloc")]
    pub fn send(c: u32, msg: &[u8]) {
        let mut msg = Some(msg.to_vec());
        super::with_chan(c, super::Op::Send, |ch| {
            super::end_of(ch, true)?;
            if ch.closed {
                return Err(format!("aqr_send({c}) after closing"));
            }
            if ch.msgs.len() >= ch.cap {
                return Ok(None);
            }
            ch.msgs.push_back(msg.take().unwrap());
            Ok(Some(()))
        })
    }

    #[cfg(feature = "alloc")]
    pub fn recv(c: u32, dst: &mut [u8]) -> i32 {
        let msg = super::with_chan(c, super::Op::Recv, |ch| {
            super::end_of(ch, false)?;
            Ok(match ch.msgs.front() {
                None if ch.closed => Some(Err(-1)),
                None => None,
                Some(m) if m.len() > dst.len() => Some(Err(m.len() as i32)),
                Some(_) => Some(Ok(ch.msgs.pop_front().unwrap())),
            })
        });
        match msg {
            Ok(m) => {
                dst[..m.len()].copy_from_slice(&m);
                m.len() as i32
            }
            Err(n) => n,
        }
    }

    #[cfg(feature = "alloc")]
    pub fn close(c: u32) {
        super::with_chan(c, super::Op::Close, |ch| {
            super::end_of(ch, true)?;
            ch.closed = true;
            Ok(Some(()))
        })
    }

    /// Kept for the [`Failure`](super::Failure), as Wasmtime's host does; told on stderr only
    /// outside [`apply`](super::apply), where the code of a module runs as a library.
    pub fn log(msg: &[u8]) {
        if super::current(|h| h.last_log = Some(msg.to_vec())).is_none() {
            eprintln!("aqr_log: {}", String::from_utf8_lossy(msg));
        }
    }

    pub fn trap() -> ! {
        super::trap("unreachable".into())
    }

    macro_rules! memory {
        ($ty:ty, $name:literal, $id:expr) => {
            impl $crate::Memory for $ty {
                fn size() -> u64 {
                    $crate::emu::sys::size($id)
                }

                fn read(src: u64, dst: &mut [u8]) {
                    $crate::emu::sys::read($id, src, dst)
                }
            }
        };
    }
    pub(crate) use memory;

    macro_rules! output {
        ($j:literal) => {
            impl $crate::Writable for $crate::Output<$j> {
                fn write(dst: u64, src: &[u8]) {
                    $crate::emu::sys::write_output($j, dst, src)
                }
            }
        };
    }
    pub(crate) use output;

    macro_rules! copy {
        ($j:literal, $ty:ty, $name:literal, $id:expr) => {
            impl $crate::CopyTo<$j> for $ty {
                fn copy_to(dst: u64, src: u64, len: u64) {
                    $crate::emu::sys::copy_to_output($j, $id, dst, src, len)
                }
            }
        };
    }
    pub(crate) use copy;
}
