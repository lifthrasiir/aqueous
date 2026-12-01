//! The threads of the process: a pool of a fixed number of them ([`init`]), on which every
//! thread of the recompressors, their modules and the archive encoder runs.
//!
//! Work does not wait for threads: it reserves what workers are free ([`reserve`], [`scope`]),
//! as many as it would take at most, and runs on those it gets, alone where it gets none (the
//! recompressors' outputs do not depend on their threads). A reserved worker runs only what
//! it is reserved for, so that work handing data from thread to thread over channels that
//! block (a pipeline of stages) runs its stages at once, never waiting for a worker: nothing
//! waits for a worker but [`run`], which moves work onto the pool from outside it, and
//! [`dispatch`], which waits holding none. Workers go back to the pool as soon as nothing is
//! left for them ([`par_map`], [`dispatch`]), for work still running to reserve. A [`par_map`]
//! that got fewer workers than it would take is **open** until its items are all started: a
//! worker given back joins the first open one with items left, before it goes back free.
//!
//! Threads that libraries make on their own count in the pool by the workers reserved for them
//! and left idle: Zstandard's (aqr-formula) and rayon's (`rayon_pool`, whose threads are the
//! workers themselves, and one standing for the thread that waits on it).
//!
//! On WebAssembly, which has no threads, the pool has no workers: nothing is reserved, and
//! everything runs on the calling thread (the modules of aqr-modules, whatever their threads).

// (on WebAssembly, `trace::Span` is nothing: dropped all the same, where it ends natively)
#![cfg_attr(target_family = "wasm", allow(clippy::drop_non_drop))]

use std::any::Any;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

crate::zopt_namespace!("pool", "the pool of threads (aqr-common)");

crate::zopt! {
    /// Bytes of stack of a worker: as much as a main thread has, for the work [`run`] moves there.
    static STACK: Opt<usize> = Opt::size("pool:stack", 16 << 20, "bytes of stack of a worker thread");
}

/// Whether there are threads to make workers of.
const THREADS: bool = !cfg!(target_family = "wasm");

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Pool {
    size: usize,
    /// Workers neither reserved nor running anything.
    free: Mutex<usize>,
    /// Threads made, and workers waiting with their places lent ([`Lent`]): at least `size`
    /// and one for each lent, so that every worker free is a thread idle.
    threads: Mutex<(usize, usize)>,
    freed: Condvar,
    jobs: Mutex<VecDeque<Job>>,
    queued: Condvar,
}

static POOL: OnceLock<Pool> = OnceLock::new();
/// The size [`init`] asked for, until the pool is made (0: the machine's threads).
static SIZE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes the pool of `n` workers (at least one), unless it is made already: before anything
/// else uses it. Returns whether it is of `n`.
pub fn init(n: usize) -> bool {
    SIZE.store(n.max(1), Ordering::Relaxed);
    pool().size == n.max(1)
}

/// The number of workers of the pool: those that [`init`] asked for, else as many as the
/// machine has threads (none on WebAssembly).
pub fn size() -> usize {
    pool().size
}

/// Whether the calling thread is a worker of the pool.
pub fn is_worker() -> bool {
    WORKER.with(|w| w.get())
}

fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        let size = match SIZE.load(Ordering::Relaxed) {
            _ if !THREADS => 0,
            0 => std::thread::available_parallelism().map_or(1, |n| n.get()),
            n => n,
        };
        for i in 0..size {
            spawn_worker(i);
        }
        Pool {
            size,
            free: Mutex::new(size),
            threads: Mutex::new((size, 0)),
            freed: Condvar::new(),
            jobs: Mutex::new(VecDeque::new()),
            queued: Condvar::new(),
        }
    })
}

fn spawn_worker(i: usize) {
    std::thread::Builder::new()
        .name(format!("aqr-pool-{i}"))
        .stack_size(STACK.get())
        .spawn(work)
        .expect("a worker of the pool");
}

/// The place of the calling worker in the pool, lent to the pool while it only waits (as
/// [`dispatch`] does, letting work in), with a thread made for it where no other is spare;
/// taken back as it is dropped, once a worker is free. Nothing where the calling thread is not
/// a worker.
struct Lent(bool);

fn lend() -> Lent {
    if !THREADS || !is_worker() {
        return Lent(false);
    }
    let p = pool();
    {
        let mut t = p.threads.lock().unwrap();
        t.1 += 1;
        if t.0 < p.size + t.1 {
            spawn_worker(t.0);
            t.0 += 1;
        }
    }
    release(1);
    Lent(true)
}

impl Drop for Lent {
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        let p = pool();
        let free = p.free.lock().unwrap();
        let w = (*free == 0).then(|| crate::trace::wait("worker"));
        take_free(p, free);
        drop(w);
        p.threads.lock().unwrap().1 -= 1;
    }
}

/// What a worker does: the jobs queued, one after another. (A job is queued only for a worker
/// reserved for it, so that one is idle for each.)
fn work() {
    WORKER.with(|w| w.set(true));
    crate::trace::register();
    let p = pool();
    loop {
        let job = {
            let mut jobs = p.jobs.lock().unwrap();
            loop {
                match jobs.pop_front() {
                    Some(j) => break j,
                    None => jobs = p.queued.wait(jobs).unwrap(),
                }
            }
        };
        job();
    }
}

/// The workers of the pool reserved or running something, and all of them (none before it is
/// made).
#[cfg(not(target_family = "wasm"))]
pub(crate) fn usage() -> (usize, usize) {
    POOL.get().map_or((0, 0), |p| (p.size.saturating_sub(*p.free.lock().unwrap()), p.size))
}

/// Gives back `n` workers: each to an open [`par_map`] with items left, else free.
fn release(mut n: usize) {
    while THREADS && n > 0 && join_open() {
        n -= 1;
    }
    if n > 0 {
        let p = pool();
        *p.free.lock().unwrap() += n;
        p.freed.notify_all();
    }
}

/// A [`par_map`] open to workers given back: its work (the items left), how many more workers
/// may join it, and those running it.
struct Open {
    id: usize,
    /// `par_map`'s `work`, its lifetime erased: run only while the map is in [`OPEN`] or
    /// counted in `running`, which the map waits for before it returns.
    work: Erased,
    /// Whether items are left (`next < n` of the map).
    left: Erased,
    room: usize,
    state: Arc<OpenState>,
    /// What the map is of.
    inherited: Inherited,
}

/// What a job runs under that the thread making it is under: its spans ([`crate::trace`]), its
/// meter and its allowance.
#[derive(Clone)]
struct Inherited {
    cx: Option<crate::trace::Context>,
    meter: Option<Arc<crate::meter::Meter>>,
    allowance: crate::allowance::Context,
}

/// The guards of [`Inherited::enter`], dropped in the order opposite to entering.
struct InheritedGuard {
    _allowance: crate::allowance::Entered,
    _meter: crate::meter::Entered,
    _cx: crate::trace::Adopted,
}

impl Inherited {
    /// Of the calling thread.
    fn capture() -> Self {
        Inherited {
            cx: crate::trace::context(),
            meter: crate::meter::current(),
            allowance: crate::allowance::context(),
        }
    }

    /// The calling thread under them until the guard is dropped.
    fn enter(self) -> InheritedGuard {
        let _cx = crate::trace::adopt(self.cx);
        let _meter = crate::meter::enter(self.meter);
        let _allowance = crate::allowance::enter(self.allowance);
        InheritedGuard { _allowance, _meter, _cx }
    }
}

/// `f` as it runs, but giving up first where an attempt over its heap works for the thread (see
/// [`crate::allowance`]).
fn checked<T>(f: impl FnOnce() -> T) -> impl FnOnce() -> T {
    move || {
        crate::allowance::check();
        f()
    }
}

/// A free worker taken, waiting for one while `free` (the pool's count, locked) is 0.
fn take_free(p: &Pool, mut free: std::sync::MutexGuard<'_, usize>) {
    while *free == 0 {
        free = p.freed.wait(free).unwrap();
    }
    *free -= 1;
}

#[derive(Default)]
struct OpenState {
    running: Mutex<usize>,
    done: Condvar,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

/// A borrowed closure as a raw pointer, its lifetime erased (see [`Open::work`]).
#[derive(Clone, Copy)]
struct Erased(*const (dyn Fn() -> bool + Sync));

// SAFETY: the closure is Sync, and only called while it lives (see `Open::work`)
unsafe impl Send for Erased {}

impl Erased {
    /// # Safety
    /// The closure must still live.
    unsafe fn call(self) -> bool {
        // SAFETY: as the caller makes sure
        unsafe { (*self.0)() }
    }
}

static OPEN: Mutex<Vec<Open>> = Mutex::new(Vec::new());
static OPEN_ID: AtomicUsize = AtomicUsize::new(0);

/// Puts a worker given back on the first open [`par_map`] with items left; whether there was
/// one.
fn join_open() -> bool {
    let (work, state, inherited) = {
        let mut open = OPEN.lock().unwrap();
        // SAFETY: the map is in OPEN, so its closures live
        let Some(o) = open.iter_mut().find(|o| o.room > 0 && unsafe { o.left.call() }) else { return false };
        o.room -= 1;
        *o.state.running.lock().unwrap() += 1;
        (o.work, o.state.clone(), o.inherited.clone())
    };
    let p = pool();
    p.jobs.lock().unwrap().push_back(Box::new(move || {
        let _inherited = inherited.enter();
        // SAFETY: counted in `running`, which the map waits for
        let r = catch_unwind(AssertUnwindSafe(|| unsafe { work.call() }));
        if let Err(e) = r {
            state.panic.lock().unwrap().get_or_insert(e);
        }
        *state.running.lock().unwrap() -= 1;
        state.done.notify_all();
        release(1);
    }));
    p.queued.notify_one();
    true
}

/// Workers reserved: free until spawned on ([`Reservation::spawn`]), given back as what runs on
/// them returns, and those not spawned on as the reservation is dropped.
pub struct Reservation {
    n: usize,
}

/// Reserves up to `want` workers of those free, without waiting for any.
#[inline]
pub fn reserve(want: usize) -> Reservation {
    // (none without threads, which leaves out the code that would run on them)
    if want == 0 || !THREADS {
        return Reservation { n: 0 };
    }
    let mut free = pool().free.lock().unwrap();
    let n = want.min(*free);
    *free -= n;
    Reservation { n }
}

impl Reservation {
    /// The workers left to spawn on.
    pub fn len(&self) -> usize {
        if !THREADS {
            return 0;
        }
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Runs `f` on a worker reserved, which is given back once it returns. Panics where none
    /// is left.
    pub fn spawn<T: Send + 'static>(&mut self, f: impl FnOnce() -> T + Send + 'static) -> Handle<'static, T> {
        // (an attempt over its heap gives up before the work: see `crate::allowance`)
        let f = checked(f);
        // SAFETY: it borrows nothing
        unsafe { self.spawn_unchecked(f, None) }
    }

    /// [`Reservation::spawn`] of `f` borrowing for `'a`, of `scope` if any.
    ///
    /// # Safety
    /// `f` has to have returned before `'a` ends ([`Handle::join`], or as [`scope`] waits).
    unsafe fn spawn_unchecked<'a, T: Send + 'a>(
        &mut self,
        f: impl FnOnce() -> T + Send + 'a,
        scope: Option<Arc<ScopeState>>,
    ) -> Handle<'a, T> {
        assert!(self.n > 0, "no worker reserved left");
        self.n -= 1;
        let slot = Arc::new(Slot { value: Mutex::new(None), done: Condvar::new(), scope: scope.clone() });
        let s = slot.clone();
        let job: Box<dyn FnOnce() + Send + 'a> = Box::new(move || {
            let r = catch_unwind(AssertUnwindSafe(f));
            *s.value.lock().unwrap() = Some(r);
            s.done.notify_all();
        });
        // SAFETY: as the caller makes sure; the slot outlives the job
        unsafe { push_job(job, scope) };
        Handle { slot, _borrow: PhantomData }
    }
}

/// `job` queued for a worker reserved, given back to `scope` if any (or to the pool) once it
/// returns: all of [`Reservation::spawn_unchecked`] but making the job, kept out of its copies.
///
/// # Safety
/// `job` has to have returned before `'a` ends.
unsafe fn push_job<'a>(job: Box<dyn FnOnce() + Send + 'a>, scope: Option<Arc<ScopeState>>) {
    // SAFETY: as the caller makes sure
    let job: Job = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'a>, Job>(job) };
    // (run under the spans, the meter and the allowance of the thread spawning it)
    let inherited = Inherited::capture();
    let p = pool();
    p.jobs.lock().unwrap().push_back(Box::new(move || {
        {
            let _inherited = inherited.enter();
            // (the job's part of the slot dropped with it, before the scope is told)
            job();
        }
        match scope {
            // (back to the scope, for it to spawn on again)
            Some(s) => {
                let mut w = s.workers.lock().unwrap();
                (w.idle, w.running) = (w.idle + 1, w.running - 1);
                s.finished.notify_all();
            }
            None => release(1),
        }
    }));
    p.queued.notify_one();
}

impl Drop for Reservation {
    fn drop(&mut self) {
        release(self.n);
    }
}

struct Slot<T> {
    value: Mutex<Option<std::thread::Result<T>>>,
    done: Condvar,
    scope: Option<Arc<ScopeState>>,
}

impl<T> Drop for Slot<T> {
    /// A panic nobody joined goes to the scope, which resumes it.
    fn drop(&mut self) {
        if let (Some(s), Some(Err(p))) = (&self.scope, self.value.get_mut().unwrap().take()) {
            s.panic.lock().unwrap().get_or_insert(p);
        }
    }
}

/// What runs on a worker, to wait for.
pub struct Handle<'a, T> {
    slot: Arc<Slot<T>>,
    _borrow: PhantomData<&'a ()>,
}

impl<T> Handle<'_, T> {
    /// What it returned, or its panic, once it has.
    pub fn join(self) -> std::thread::Result<T> {
        let _w = crate::trace::wait("join");
        let mut v = self.slot.value.lock().unwrap();
        loop {
            match v.take() {
                Some(r) => return r,
                None => v = self.slot.done.wait(v).unwrap(),
            }
        }
    }
}

/// Bytes of the block that [`scope`] takes of the heap (its state, shared with what it spawns:
/// an `Arc`'s counts and the state), with or without workers.
pub const SCOPE_BYTES: usize = 2 * size_of::<usize>() + size_of::<ScopeState>();

/// The workers of a [`Scope`], and a panic of what was spawned on them that nobody joined.
#[derive(Default)]
struct ScopeState {
    workers: Mutex<Workers>,
    finished: Condvar,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

#[derive(Default)]
struct Workers {
    all: usize,
    idle: usize,
    running: usize,
}

/// Workers of the pool for work borrowing what is outside it, as [`std::thread::scope`] gives
/// threads: what is spawned has returned once [`scope`] does. The workers are the scope's
/// until then: what is spawned once all of them run something waits for one.
pub struct Scope<'scope, 'env: 'scope> {
    state: Arc<ScopeState>,
    _scope: PhantomData<&'scope mut &'scope ()>,
    _env: PhantomData<&'env mut &'env ()>,
}

/// Runs `f` with up to `want` workers of the pool reserved (those free, without waiting for
/// any), to spawn as many things on ([`Scope::spawn`]); returns once they all have. A panic of
/// one not joined is resumed here, as is one of `f`.
pub fn scope<'env, R>(want: usize, f: impl for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> R) -> R {
    scope_in(reserve(want), f)
}

/// [`scope`] of the workers of `r`: for work that tells first whether it has enough of them
/// (a pipeline, of a thread per stage).
pub fn scope_in<'env, R>(r: Reservation, f: impl for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> R) -> R {
    // (the rest not generic: monomorphized for every caller, it was most of each copy)
    let (mut f, mut out) = (Some(f), None);
    scope_dyn(r, &mut |s| out = Some((f.take().expect("called once"))(s)));
    out.expect("run")
}

/// [`scope_in`] of `f` called once.
fn scope_dyn<'env>(mut r: Reservation, f: &mut dyn for<'scope> FnMut(&'scope Scope<'scope, 'env>)) {
    let n = std::mem::take(&mut r.n);
    let s = Scope {
        state: Arc::new(ScopeState {
            workers: Mutex::new(Workers { all: n, idle: n, running: 0 }),
            ..Default::default()
        }),
        _scope: PhantomData,
        _env: PhantomData,
    };
    let r = catch_unwind(AssertUnwindSafe(|| f(&s)));
    // what is spawned waited for, then the workers given back
    let wait = crate::trace::wait("join");
    let mut w = s.state.workers.lock().unwrap();
    while w.running > 0 {
        w = s.state.finished.wait(w).unwrap();
    }
    release(w.idle);
    drop(w);
    drop(wait);
    let panic = s.state.panic.lock().unwrap().take();
    if let Some(p) = r.err().or(panic) {
        resume_unwind(p)
    }
}

impl<'scope> Scope<'scope, '_> {
    /// The workers of the scope: so many things spawned run at once.
    pub fn workers(&self) -> usize {
        if !THREADS {
            return 0;
        }
        self.state.workers.lock().unwrap().all
    }

    /// Runs `f` on a worker of the scope, once one is idle. Panics where the scope has none.
    pub fn spawn<T: Send + 'scope>(&'scope self, f: impl FnOnce() -> T + Send + 'scope) -> Handle<'scope, T> {
        if !THREADS {
            panic!("a scope of no workers");
        }
        let mut w = self.state.workers.lock().unwrap();
        assert!(w.all > 0, "a scope of no workers");
        let _w = (w.idle == 0).then(|| crate::trace::wait("worker"));
        while w.idle == 0 {
            w = self.state.finished.wait(w).unwrap();
        }
        (w.idle, w.running) = (w.idle - 1, w.running + 1);
        drop(w);
        // (an attempt over its heap gives up before the work: see `crate::allowance`)
        let f = checked(f);
        // SAFETY: the scope waits for it before it returns
        unsafe { Reservation { n: 1 }.spawn_unchecked(f, Some(self.state.clone())) }
    }
}

/// `f` on a worker of the pool, waiting for one to be free; on the calling thread itself where
/// it is a worker already, or there are no threads. Its panic is resumed here.
pub fn run<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if is_worker() || !THREADS {
        return f();
    }
    let p = pool();
    let free = p.free.lock().unwrap();
    let w = (*free == 0).then(|| crate::trace::wait("worker"));
    take_free(p, free);
    drop(w);
    let mut r = Reservation { n: 1 };
    // SAFETY: joined before `f`'s borrows end
    let h = unsafe { r.spawn_unchecked(f, None) };
    h.join().unwrap_or_else(|p| resume_unwind(p))
}

/// `f(0..n)` on up to `threads` threads (the calling one and workers reserved), in order. A
/// panic of `f` is resumed here. Each worker is given back as soon as there is nothing left
/// for it to start, for what is still running (a long item's own work) to reserve.
pub fn par_map<R: Send>(n: usize, threads: usize, f: impl Fn(usize) -> R + Sync) -> Vec<R> {
    // (the rest not generic: monomorphized for every caller, it was most of each copy)
    let out: Vec<Mutex<Option<R>>> = (0..n).map(|_| Mutex::new(None)).collect();
    par_for(n, threads, &|i| *out[i].lock().unwrap() = Some(f(i)));
    out.into_iter().map(|m| m.into_inner().unwrap().expect("every index done")).collect()
}

/// [`par_map`] of `f` with nothing to return.
fn par_for(n: usize, threads: usize, f: &(dyn Fn(usize) + Sync)) {
    let next = AtomicUsize::new(0);
    let work = || {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                break;
            }
            crate::allowance::check();
            f(i);
        }
    };
    let want = threads.min(n).saturating_sub(1);
    let mut r = reserve(want);
    // SAFETY: each joined below, before what `work` borrows goes, a panic of the calling
    // thread's part caught for that
    let hs: Vec<_> = (0..r.len()).map(|_| unsafe { r.spawn_unchecked(work, None) }).collect();
    // (open to workers given back meanwhile, as many as it lacks)
    let helped = || {
        work();
        true
    };
    let left = || next.load(Ordering::Relaxed) < n;
    let open = (THREADS && want > hs.len()).then(|| {
        let id = OPEN_ID.fetch_add(1, Ordering::Relaxed);
        let state = Arc::new(OpenState::default());
        // SAFETY: (lifetimes erased) the map leaves OPEN and waits for those running it below,
        // before `work` and `left` go
        let erase = |c: &(dyn Fn() -> bool + Sync)| unsafe {
            Erased(std::mem::transmute::<*const (dyn Fn() -> bool + Sync + '_), *const (dyn Fn() -> bool + Sync)>(c))
        };
        OPEN.lock().unwrap().push(Open {
            id,
            work: erase(&helped),
            left: erase(&left),
            room: want - hs.len(),
            state: state.clone(),
            inherited: Inherited::capture(),
        });
        (id, state)
    });
    // (another's panic stops the rest: the next index is past them)
    let mine = catch_unwind(AssertUnwindSafe(work));
    if mine.is_err() {
        next.store(n, Ordering::Relaxed);
    }
    let mut panic = mine.err();
    if let Some((id, state)) = open {
        OPEN.lock().unwrap().retain(|o| o.id != id);
        let _w = crate::trace::wait("join");
        let mut running = state.running.lock().unwrap();
        while *running > 0 {
            running = state.done.wait(running).unwrap();
        }
        drop(running);
        if let Some(p) = state.panic.lock().unwrap().take() {
            next.store(n, Ordering::Relaxed);
            panic.get_or_insert(p);
        }
    }
    for h in hs {
        if let Err(p) = h.join() {
            next.store(n, Ordering::Relaxed);
            panic.get_or_insert(p);
        }
    }
    if let Some(p) = panic {
        resume_unwind(p);
    }
}

/// [`par_map`] of work whose items, on WebAssembly, run as tasks of the module (`aqr_api::task`)
/// rather than on workers: each item on a copy of the memory as it is now, of which only its
/// result comes back, as bytes. So `f` has no effect but its result there. On the calling
/// thread alone where `threads` is 1 or `n` is.
pub fn par_map_apart<R: Send + crate::wire::Wire>(n: usize, threads: usize, f: impl Fn(usize) -> R + Sync) -> Vec<R> {
    #[cfg(target_family = "wasm")]
    if threads > 1 && n > 1 {
        let g = |i: usize, out: &mut Vec<u8>| {
            let r = f(i);
            out.reserve_exact(r.size());
            r.put(out)
        };
        // SAFETY: joined below, before `g` goes
        let mut t = unsafe { aqr_api::task::spawn(n, &g) };
        return (0..n)
            .map(|i| {
                let b = t.join(i);
                let mut s = &b[..];
                R::get(&mut s).filter(|_| s.is_empty()).expect("the result of a task")
            })
            .collect();
    }
    // (each item a task of the meter, if any, as it is on WebAssembly)
    #[cfg(not(target_family = "wasm"))]
    if threads > 1 && n > 1 {
        return par_map(n, threads, |i| crate::meter::task(|| f(i)));
    }
    par_map(n, threads, f)
}

/// [`par_map_apart`] of work giving bytes, each result given to `each(i, bytes)` in order as
/// it is joined (on WebAssembly, the task's result itself), rather than all of them at once:
/// so that the caller holds no more of them than it keeps. `start` runs once the tasks are
/// spawned, before the first result is taken (on the calling thread alone, first): what it
/// makes the tasks do not copy, and a result given to `each` is above it. The items run as tasks
/// where `threads` is more than 1 and they are `alone` at least (in WebAssembly; on the calling
/// thread otherwise, so that what they take is the caller's too). The first error of `each` is
/// returned (the tasks still joined).
pub fn par_each_apart<E>(
    n: usize,
    threads: usize,
    alone: usize,
    f: impl Fn(usize) -> Vec<u8> + Sync,
    start: impl FnOnce(),
    mut each: impl FnMut(usize, Vec<u8>) -> Result<(), E>,
) -> Result<(), E> {
    #[cfg(target_family = "wasm")]
    if threads > 1 && n >= alone.max(1) {
        let g = |i: usize, out: &mut Vec<u8>| *out = f(i);
        // SAFETY: joined below (or as they are dropped), before `g` goes
        let mut t = unsafe { aqr_api::task::spawn(n, &g) };
        start();
        return (0..n).try_for_each(|i| each(i, t.join(i)));
    }
    #[cfg(not(target_family = "wasm"))]
    if threads > 1 && n > 1 {
        let _ = alone;
        let all = par_map(n, threads, |i| crate::meter::task(|| f(i)));
        start();
        return all.into_iter().enumerate().try_for_each(|(i, r)| each(i, r));
    }
    start();
    (0..n).try_for_each(|i| each(i, f(i)))
}

/// [`par_map_apart`] of `f(data, i)`, which on WebAssembly start from what `data` takes and points to
/// alone ([`aqr_api::task::spawn_with`]): `f` borrows nothing, being a function.
pub fn par_map_apart_with<D: aqr_api::region::Region + Sync, R: Send + crate::wire::Wire>(
    n: usize,
    threads: usize,
    data: &D,
    f: fn(&D, usize) -> R,
) -> Vec<R> {
    #[cfg(target_family = "wasm")]
    if threads > 1 && n > 1 {
        let w = With { data, f };
        let g = |w: &With<'_, D, R>, i: usize, out: &mut Vec<u8>| {
            let r = (w.f)(w.data, i);
            out.reserve_exact(r.size());
            r.put(out)
        };
        // SAFETY: joined below, before `w` goes
        let mut t = unsafe { aqr_api::task::spawn_with(n, &w, g) };
        return (0..n)
            .map(|i| {
                let b = t.join(i);
                let mut s = &b[..];
                R::get(&mut s).filter(|_| s.is_empty()).expect("the result of a task")
            })
            .collect();
    }
    par_map_apart(n, threads, |i| f(data, i))
}

/// [`par_each_apart`] of `f(data, i)`, which on WebAssembly start from what `data` takes and points
/// to alone ([`aqr_api::task::spawn_with`]): `f` borrows nothing, being a function.
#[cfg_attr(not(target_family = "wasm"), allow(unused_mut))]
pub fn par_each_apart_with<D: aqr_api::region::Region + Sync, E>(
    n: usize,
    threads: usize,
    alone: usize,
    data: &D,
    f: fn(&D, usize) -> Vec<u8>,
    start: impl FnOnce(),
    mut each: impl FnMut(usize, Vec<u8>) -> Result<(), E>,
) -> Result<(), E> {
    #[cfg(target_family = "wasm")]
    if threads > 1 && n >= alone.max(1) {
        let w = With { data, f };
        let g = |w: &With<'_, D, Vec<u8>>, i: usize, out: &mut Vec<u8>| *out = (w.f)(w.data, i);
        // SAFETY: joined below (or as they are dropped), before `w` goes
        let mut t = unsafe { aqr_api::task::spawn_with(n, &w, g) };
        start();
        return (0..n).try_for_each(|i| each(i, t.join(i)));
    }
    par_each_apart(n, threads, alone, |i| f(data, i), start, each)
}

/// What the tasks of [`par_map_apart_with`] and [`par_each_apart_with`] are given: the data and
/// the function of it.
#[cfg(target_family = "wasm")]
struct With<'a, D, R> {
    data: &'a D,
    f: fn(&D, usize) -> R,
}

// SAFETY: its data, which it points to (the function is no pointer into the memory)
#[cfg(target_family = "wasm")]
unsafe impl<D: aqr_api::region::Region, R> aqr_api::region::Region for With<'_, D, R> {
    fn indirect(&self, r: &mut aqr_api::region::Regions) {
        r.of(self.data)
    }
}

// SAFETY: as `D`, which it only reads
#[cfg(target_family = "wasm")]
unsafe impl<D: Sync, R> Sync for With<'_, D, R> {}

/// `f(i, admit(i))` for each `i` of `0..n`, each on a worker of its own, up to `threads` at
/// once: the calling thread lets them in, in order, as `admit` does (which may wait, as for
/// memory), each on a worker as one is free, and the worker is given back as `f` returns. So
/// no thread waits holding a worker, which work still running can reserve (an item's own
/// threads): a worker calling it lends its place meanwhile (on 10gb, `aqr -K`, then `-t`, with 4 threads
/// ran its leaves on 3 of them before). On the calling thread alone where `threads` is 1, or
/// there are no threads. A panic
/// of `f` stops what is not let in yet and is resumed here; one of `admit` is, once what was
/// let in before it has returned.
pub fn dispatch<G: Send, R: Send>(
    n: usize,
    threads: usize,
    mut admit: impl FnMut(usize) -> G,
    f: impl Fn(usize, G) -> R + Sync,
) -> Vec<R> {
    let mut i = 0;
    dispatch_any(
        n,
        threads,
        || {
            i += 1;
            (i - 1, admit(i - 1))
        },
        f,
    )
}

/// [`dispatch`] of the items in the order `next` lets them in: each call the index of one of
/// `0..n` not let in yet (and what it was let in with), `n` calls in all.
pub fn dispatch_any<G: Send, R: Send>(
    n: usize,
    threads: usize,
    mut next: impl FnMut() -> (usize, G),
    f: impl Fn(usize, G) -> R + Sync,
) -> Vec<R> {
    if threads <= 1 || !THREADS {
        let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();
        for _ in 0..n {
            let (i, g) = next();
            out[i] = Some(f(i, g));
        }
        return out.into_iter().map(|r| r.expect("every index done")).collect();
    }
    let out: Vec<Mutex<Option<R>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let (running, done, failed) = (Mutex::new(0usize), Condvar::new(), std::sync::atomic::AtomicBool::new(false));
    let (out, running, done, failed, f) = (&out, &running, &done, &failed, &f);
    let p = pool();
    let mut hs = Vec::new();
    let lent = lend();
    // (the items borrow this frame: joined however letting them in ends, `next` may panic)
    let admitted = catch_unwind(AssertUnwindSafe(|| {
        for _ in 0..n {
            if failed.load(Ordering::Relaxed) {
                break;
            }
            let (i, g) = next();
            let slot = &out[i];
            let w = crate::trace::wait("worker");
            {
                let mut r = running.lock().unwrap();
                while *r >= threads {
                    r = done.wait(r).unwrap();
                }
                *r += 1;
            }
            take_free(p, p.free.lock().unwrap());
            drop(w);
            let job = move || {
                let r = catch_unwind(AssertUnwindSafe(checked(|| f(i, g))));
                if r.is_err() {
                    failed.store(true, Ordering::Relaxed);
                }
                *running.lock().unwrap() -= 1;
                done.notify_all();
                match r {
                    Ok(r) => *slot.lock().unwrap() = Some(r),
                    Err(p) => resume_unwind(p),
                }
            };
            // SAFETY: each joined below, before what `job` borrows goes
            hs.push(unsafe { Reservation { n: 1 }.spawn_unchecked(job, None) });
        }
    }));
    let mut panic = admitted.err();
    for h in hs {
        if let Err(p) = h.join() {
            panic.get_or_insert(p);
        }
    }
    drop(lent);
    if let Some(p) = panic {
        resume_unwind(p);
    }
    out.iter().map(|m| m.lock().unwrap().take().expect("every index done")).collect()
}

/// A rayon thread pool of up to `threads` threads: as many workers of the pool as are free, up
/// to `threads − 1`, and a thread of its own standing for the calling one, which waits as it
/// gives the pool work (`install`); `None` where the calling thread is one of a rayon pool
/// already, which is then to be used as it is. Its workers stay reserved until it is dropped.
/// Work given to rayon outside such a pool goes to rayon's global pool, of threads of its own.
///
/// (The calling thread is not taken over, rayon's `use_current_thread`: rayon leaves a thread
/// it takes over a worker of the pool for good, which then fails as a thread of another pool,
/// and runs alone what it gives rayon.)
#[cfg(feature = "rayon")]
pub fn rayon_pool(threads: usize) -> Option<rayon::ThreadPool> {
    if rayon::current_thread_index().is_some() {
        return None;
    }
    let mut r = reserve(threads.saturating_sub(1));
    let mut caller = true;
    rayon::ThreadPoolBuilder::new()
        .num_threads(r.len() + 1)
        .spawn_handler(|t| {
            if std::mem::take(&mut caller) {
                std::thread::Builder::new().name("aqr-rayon".into()).stack_size(STACK.get()).spawn(move || t.run())?;
            } else {
                r.spawn(move || t.run());
            }
            Ok(())
        })
        .build()
        .ok()
}

/// The pool to a test alone, once all its workers are free: the tests of the crate using the
/// pool take turns, as their checks of what the workers do assume that no other test holds any.
/// (A worker reserved for a rayon pool, `rayon_pool`, is given back as its thread ends, after
/// the pool is dropped.)
#[cfg(test)]
pub(crate) fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let p = pool();
    let mut free = p.free.lock().unwrap();
    while *free < p.size {
        let (f, waited) = p.freed.wait_timeout(free, std::time::Duration::from_secs(10)).unwrap();
        assert!(!waited.timed_out(), "workers of the pool still reserved");
        free = f;
    }
    turn
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    /// A par_map started while the others hold every worker gets those they give back: its
    /// items run on several threads, in order in the result; a panic on a worker that joined
    /// it is resumed by it.
    #[test]
    fn workers_given_back_join_open_maps() {
        let _turn = exclusive();
        let size = size();
        if size < 2 {
            return;
        }
        let threads = Mutex::new(std::collections::HashSet::new());
        // (the calling thread and every worker)
        let out = par_map(size + 1, size + 1, |i| {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                return vec![];
            }
            par_map(64, size, |j| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                threads.lock().unwrap().insert(std::thread::current().id());
                j
            })
        });
        assert_eq!(out[0], (0..64).collect::<Vec<_>>());
        assert!(threads.lock().unwrap().len() > 1, "only the calling thread ran the inner items");
        let r = catch_unwind(AssertUnwindSafe(|| {
            par_map(size + 1, size + 1, |i| {
                if i > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    return;
                }
                par_map(64, size, |j| {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    if j == 40 {
                        panic!("item 40");
                    }
                });
            })
        }));
        assert!(r.is_err());
        // (every worker back)
        drop(_turn);
        drop(exclusive());
    }

    /// A panic of `admit` comes once what was let in before it has returned, as that borrows
    /// the frame of `dispatch`.
    #[test]
    fn dispatch_admit_panics() {
        let _turn = exclusive();
        if size() < 1 {
            return;
        }
        // (static: the item may outlive what `dispatch` borrows, the bug this test is for)
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let r = catch_unwind(AssertUnwindSafe(|| {
            dispatch(
                2,
                2,
                |i| {
                    if i == 1 {
                        panic!("admit 1");
                    }
                },
                |_, ()| {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    DONE.store(true, Ordering::SeqCst);
                },
            )
        }));
        assert!(r.is_err());
        assert!(DONE.load(Ordering::SeqCst), "the panic came with item 0 still running");
    }

    /// Work that borrows, a pipeline of stages blocking on each other, panics; never more
    /// than the pool's workers reserved.
    #[test]
    fn scopes() {
        let _turn = exclusive();
        let n = size();
        let data: Vec<usize> = (0..1000).collect();
        let sums = par_map(10, 4, |i| data[i * 100..(i + 1) * 100].iter().sum::<usize>());
        assert_eq!(sums.iter().sum::<usize>(), data.iter().sum());

        // stages on their workers, or none where there are not enough
        let got = scope(2, |s| {
            if s.workers() < 2 {
                return None;
            }
            let (tx, rx) = sync_channel::<usize>(0);
            let (tx2, rx2) = sync_channel::<usize>(0);
            s.spawn(move || (0..100).for_each(|i| tx.send(i).unwrap()));
            s.spawn(move || rx.iter().for_each(|i| tx2.send(i * 2).unwrap()));
            Some(rx2.iter().sum::<usize>())
        });
        assert!(got.is_none_or(|g| g == 9900));

        // a worker spawned on again once what ran on it returns
        let twice = scope(1, |s| {
            (s.workers() == 1).then(|| (0..3).map(|i| s.spawn(move || i * 2).join().unwrap()).sum::<usize>())
        });
        assert!(twice.is_none_or(|t| t == 6));

        // all reserved: none is left to nested work
        scope(n, |s| {
            assert!(s.workers() <= n);
            if s.workers() == n {
                assert_eq!(reserve(1).len(), 0);
            }
        });
        assert!(
            catch_unwind(|| scope(1, |s| {
                if s.workers() == 1 {
                    s.spawn(|| panic!("in a worker"));
                } else {
                    panic!("here");
                }
            }))
            .is_err()
        );
        assert!(catch_unwind(|| par_map(8, 8, |i| if i == 5 { panic!("five") } else { i })).is_err());
        assert!(run(is_worker));
    }

    /// The workers of [`par_map`] are given back as they run out of work, for what is still
    /// running to take (a long item's own threads).
    #[test]
    fn par_map_gives_back() {
        let _turn = exclusive();
        let n = size();
        if n < 2 {
            return;
        }
        let done = AtomicUsize::new(0);
        // (on a worker, as everything of aqr is: all of them then the par_map's)
        let got = run(|| {
            par_map(n, n, |i| {
                if i > 0 {
                    done.fetch_add(1, Ordering::Relaxed);
                    return 0;
                }
                let start = std::time::Instant::now();
                while start.elapsed().as_secs() < 5 {
                    if done.load(Ordering::Relaxed) == n - 1 {
                        let r = reserve(1);
                        if !r.is_empty() {
                            return r.len();
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                0
            })
        });
        assert_eq!(got[0], 1);
    }

    /// [`dispatch`]: every item, let in in order and never more than `threads` at once, on as
    /// many workers as the pool has, the calling worker's place lent; while what runs can
    /// reserve the workers left; and a panic resumed.
    #[test]
    fn dispatches() {
        let _turn = exclusive();
        let n = size();
        let (admitted, at_once, most) = (Mutex::new(Vec::new()), AtomicUsize::new(0), AtomicUsize::new(0));
        let got = run(|| {
            dispatch(
                100,
                4,
                |i| admitted.lock().unwrap().push(i),
                |i, ()| {
                    let k = at_once.fetch_add(1, Ordering::Relaxed) + 1;
                    most.fetch_max(k, Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_micros(200));
                    at_once.fetch_sub(1, Ordering::Relaxed);
                    i * 2
                },
            )
        });
        assert_eq!(got, (0..100).map(|i| i * 2).collect::<Vec<_>>());
        assert_eq!(*admitted.lock().unwrap(), (0..100).collect::<Vec<_>>());
        assert!(most.load(Ordering::Relaxed) <= 4.min(n).max(1));
        // as many at once as the pool has workers, though the calling thread is one
        if n >= 2 {
            let (at_once, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
            run(|| {
                dispatch(
                    n,
                    n,
                    |_| (),
                    |_, ()| {
                        let k = at_once.fetch_add(1, Ordering::Relaxed) + 1;
                        most.fetch_max(k, Ordering::Relaxed);
                        let start = std::time::Instant::now();
                        while at_once.load(Ordering::Relaxed) < n && start.elapsed().as_secs() < 2 {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        at_once.fetch_sub(1, Ordering::Relaxed);
                    },
                )
            });
            assert_eq!(most.load(Ordering::Relaxed), n, "n {n}");
        }
        // one long item takes the workers the others leave
        if n >= 3 {
            let left = AtomicUsize::new(0);
            let got = run(|| {
                dispatch(
                    n,
                    n,
                    |_| (),
                    |i, ()| {
                        if i > 0 {
                            left.fetch_add(1, Ordering::Relaxed);
                            return 0;
                        }
                        let start = std::time::Instant::now();
                        while start.elapsed().as_secs() < 5 {
                            if left.load(Ordering::Relaxed) == n - 1 {
                                let r = reserve(n);
                                if r.len() >= n - 2 {
                                    return r.len();
                                }
                            }
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        0
                    },
                )
            });
            assert!(got[0] >= n - 2, "{}", got[0]);
        }
        assert!(
            catch_unwind(|| run(|| dispatch(8, 4, |_| (), |i, ()| if i == 5 { panic!("five") } else { i }))).is_err()
        );
    }

    /// A rayon pool leaves no thread a worker of it once dropped: the calling thread, or a
    /// worker of the pool that made one, makes others, or is one of another's.
    #[cfg(feature = "rayon")]
    #[test]
    fn rayon_pools() {
        use rayon::prelude::*;
        let _turn = exclusive();
        let sum = |p: Option<rayon::ThreadPool>| {
            let f = || (0..100_000u64).into_par_iter().sum::<u64>();
            p.map_or_else(f, |p| p.install(f))
        };
        let pool = rayon_pool(2);
        assert!(pool.is_some());
        assert_eq!(sum(pool), 4_999_950_000);
        assert_eq!(rayon::current_thread_index(), None);
        for _ in 0..20 {
            let n = size();
            let left = par_map(n, n, |_| {
                let pool = rayon_pool(2);
                let made = pool.is_some();
                assert_eq!(sum(pool), 4_999_950_000);
                made && rayon::current_thread_index().is_none()
            });
            assert!(left.into_iter().all(|l| l));
        }
    }
}
