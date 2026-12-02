use super::*;

/// The bytes of an output of a part module's application, as the module commits them, until
/// they are pulled: at most `cap` of them, the module waiting for room.
pub(super) struct Queue {
    state: Mutex<QueueState>,
    changed: std::sync::Condvar,
    cap: usize,
}

struct QueueState {
    pieces: Spool,
    /// Whether all is committed, or the application failed.
    done: bool,
    failed: Option<Failure>,
    /// Whether it is no longer pulled: the evaluation ends, or what pulls it went.
    gone: bool,
}

impl Queue {
    fn new(cap: usize, held: usize) -> Arc<Queue> {
        let state = QueueState { pieces: Spool::new(held), done: false, failed: None, gone: false };
        Arc::new(Queue { state: Mutex::new(state), changed: std::sync::Condvar::new(), cap })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn push(&self, d: &[u8]) -> Decoded<()> {
        let mut q = self.lock();
        while !q.gone && !q.pieces.is_empty() && q.pieces.len() + d.len() as u64 > self.cap as u64 {
            let _w = aqr_common::trace::wait("output pulled");
            q = self.changed.wait(q).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if q.gone {
            return resource("an output no longer pulled");
        }
        q.pieces.push(d).map_err(spooled)?;
        drop(q);
        self.changed.notify_all();
        Ok(())
    }

    /// Whether the application is over: all committed, or failed, or no longer pulled.
    pub(super) fn over(&self) -> bool {
        let q = self.lock();
        q.done || q.failed.is_some() || q.gone
    }

    /// All committed (`r` of the application succeeding), or the application failed.
    fn end(&self, r: &Decoded<()>) {
        let mut q = self.lock();
        match r {
            Ok(()) => q.done = true,
            Err(e) => q.failed = Some(e.clone()),
        }
        drop(q);
        self.changed.notify_all();
    }

    pub(super) fn pop<'a>(&self) -> Decoded<Option<Chunk<'a>>> {
        let mut q = self.lock();
        loop {
            if let Some(p) = q.pieces.pop().map_err(spooled)? {
                drop(q);
                self.changed.notify_all();
                return Ok(Some(Chunk::owned(p)));
            }
            if let Some(e) = &q.failed {
                return Err(e.clone());
            }
            if q.done {
                return Ok(None);
            }
            if q.gone {
                return resource("an evaluation given up");
            }
            let _w = aqr_common::trace::wait("part module");
            q = self.changed.wait(q).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// No longer pulled: the module fails where it commits more.
    pub(super) fn cancel(&self) {
        self.lock().gone = true;
        self.changed.notify_all();
    }
}

/// The output of a part module's application of a single output, pulled of its queue (the
/// application started as it is first pulled).
pub(super) struct Queued {
    pub(super) node: usize,
    pub(super) q: Option<Arc<Queue>>,
}

impl Drop for Queued {
    fn drop(&mut self) {
        if let Some(q) = &self.q {
            q.cancel();
        }
    }
}

impl<'a> Source<'a> for Queued {
    fn next(&mut self, at: At<'_, '_, 'a>) -> Decoded<Option<Chunk<'a>>> {
        let node = self.node;
        let q = self
            .q
            .get_or_insert_with(|| start(at, node, QUEUE_BYTES.get(), HELD_BYTES.get()).pop().expect("an output"));
        q.pop()
    }
}

/// Starts the application of a part module of node `node` on a thread of its own, each of its
/// outputs to a queue of `cap` bytes: their queues.
pub(super) fn start(at: At, node: usize, cap: usize, held: usize) -> Vec<Arc<Queue>> {
    let ev = at.ev;
    let Op::Apply(a, ref inputs, _) = ev.g.ops[node] else { unreachable!("an application") };
    let qs: Vec<Arc<Queue>> = a.sizes().iter().map(|_| Queue::new(cap, held)).collect();
    ev.threads.queues.lock().unwrap().extend(qs.iter().map(Arc::downgrade));
    let outs = qs.clone();
    let run = move || {
        let at = At { ev, ahead: None };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut ins: Vec<Pulled> = inputs
                .iter()
                .map(|&v| Pulled { at, src: ev.source(v), len: ev.g.len(v), done: 0, rest: None })
                .collect();
            let mut pushed: Vec<Pushed> = outs.iter().map(|q| Pushed { q: q.clone(), n: 0 }).collect();
            let mut ins_dyn: Vec<&mut dyn PartIn> = ins.iter_mut().map(|i| i as &mut dyn PartIn).collect();
            let mut outs_dyn: Vec<&mut dyn PartOut> = pushed.iter_mut().map(|o| o as &mut dyn PartOut).collect();
            (ev.apply_part)(a, &mut ins_dyn, &mut outs_dyn)?;
            match pushed.iter().zip(a.sizes()).all(|(o, &n)| o.n == n) {
                true => Ok(()),
                false => invalid("a part module's outputs of other sizes than declared"),
            }
        }));
        let r = r.unwrap_or_else(|_| invalid("a part module panicked"));
        outs.iter().for_each(|q| q.end(&r));
    };
    // SAFETY: what it borrows (the evaluation and what it does) goes only once it is joined
    // ([`Joined`])
    unsafe { ev.threads.spawn(Box::new(run)) };
    qs
}

/// An input of a part module's application: its value pulled as the module requests it, how far,
/// and what is left of the piece pulled last.
struct Pulled<'r, 'e, 'a> {
    at: At<'r, 'e, 'a>,
    src: Src<'a>,
    pub(super) len: u64,
    done: u64,
    rest: Option<Chunk<'a>>,
}

impl PartIn for Pulled<'_, '_, '_> {
    fn len(&self) -> u64 {
        self.len
    }

    fn pull(&mut self, hi: u64, put: &mut dyn FnMut(&[u8])) -> Decoded<()> {
        while self.done < hi {
            let c = match self.rest.take() {
                Some(c) => c,
                None => match self.src.next(self.at)? {
                    Some(c) => c,
                    None => return invalid("an input shorter than declared"),
                },
            };
            let n = c.len().min((hi - self.done) as usize);
            let (head, tail) = c.split(n);
            put(&head);
            self.done += n as u64;
            self.rest = (!tail.is_empty()).then_some(tail);
        }
        Ok(())
    }
}

/// An output of a part module's application, to its queue: and the bytes pushed.
struct Pushed {
    q: Arc<Queue>,
    n: u64,
}

impl PartOut for Pushed {
    fn push(&mut self, d: &[u8]) -> Decoded<()> {
        self.n += d.len() as u64;
        self.q.push(d)
    }
}

/// The threads applying part modules, and the queues of their outputs.
#[derive(Default)]
pub(super) struct Threads {
    running: Mutex<Vec<std::thread::JoinHandle<()>>>,
    queues: Mutex<Vec<std::sync::Weak<Queue>>>,
}

impl Threads {
    /// Runs `f` on a thread of its own.
    ///
    /// # Safety
    ///
    /// What `f` borrows outlives [`Threads::join`].
    unsafe fn spawn<'f>(&self, f: Box<dyn FnOnce() + Send + 'f>) {
        // SAFETY: joined before what it borrows goes, as the caller ensures
        let f: Box<dyn FnOnce() + Send + 'static> = unsafe { std::mem::transmute(f) };
        // (the spawner's item and spans: the module's work is its)
        let cx = aqr_common::trace::context();
        let f = move || {
            let _traced = aqr_common::trace::adopt(cx);
            f()
        };
        let t = std::thread::Builder::new().name("aqr-part".into()).spawn(f).expect("a thread");
        self.running.lock().unwrap().push(t);
    }

    /// Every queue let go of (the modules committing to them failing), and every thread
    /// joined, those they spawn too.
    fn join(&self) {
        loop {
            self.queues.lock().unwrap().drain(..).filter_map(|q| q.upgrade()).for_each(|q| q.cancel());
            let Some(t) = self.running.lock().unwrap().pop() else { break };
            let _ = t.join();
        }
    }
}

/// Joins the threads of an evaluation as it goes, its states of nodes of several outputs let go
/// first (the queues they pull of among them).
pub(super) struct Joined<'r, 'e, 'a>(pub(super) &'r Eval<'e, 'a>);

impl Drop for Joined<'_, '_, '_> {
    fn drop(&mut self) {
        for f in &self.0.fans {
            *f.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Fan::Idle;
        }
        self.0.threads.join();
    }
}
