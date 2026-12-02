//! Modules run as WebAssembly by WAH, as the spec's "Module execution" defines (with the
//! feature `wah`): the engine's side of [`runtime`], which has all the rest: the configuration,
//! the host functions registered, instances and calls made.

use super::runtime::{
    self, Access, Backend, Cause, Compiled, HostErr, HostFn, Import, MemSpec, PART, State, TASK, WHOLE,
};
use super::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::task::{Context, Poll};

use aqr_archive::{Failure, Loaded};
use wah::{Caller, Code, Config, Features, Instance, Linker, Memory, MemoryType, Module, ResourceLimiter, Store, Val};

/// A store of `state`, its memories limited by it and (where copied on write) made of
/// placeholders.
fn new_store(state: State<Wah>) -> Store<State<Wah>> {
    let mut store = Store::new(state);
    store.limiter(|s| s);
    #[cfg(windows)]
    if crate::cow::placeheld() {
        store.set_memory_creator(std::sync::Arc::new(crate::cow::Creator));
    }
    store
}

aqr_common::zopt! {
    /// Whether WAH compiles modules natively (where `wahjit.h` can), else interprets them.
    static JIT: Opt<bool> = Opt::flag("wasm:jit", true, "compile modules natively by WAH's JIT (wah)");
}

static CONFIG: LazyLock<Config> = LazyLock::new(|| {
    let mut c = Config::new();
    // WebAssembly 2.0, with multiple memories and 64-bit addresses (WAH is deterministic always;
    // the rest of 3.0 is turned down by `compile`)
    c.features(Features::WASM2 | Features::MULTI_MEMORY | Features::MEMORY64).jit(JIT.get());
    c
});

/// The host functions, for the modules of the current rules and (`true`) of releases.
static LINKERS: LazyLock<[Linker<State<Wah>>; 2]> = LazyLock::new(|| [linker(false), linker(true)]);

/// A module compiled once a process, before a worker of the sandbox is locked down.
#[cfg(feature = "sandbox")]
pub fn warm_up() {
    // a module of a function of no parameters and results, doing nothing
    const MODULE: &[u8] = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x04\x01\x02\0\x0b";
    Module::new(&CONFIG, MODULE).expect("a module of a function compiled");
    LazyLock::force(&LINKERS);
}

/// WAH, as [`Backend`].
pub(crate) struct Wah;

/// What WAH makes of a module.
pub(crate) struct Native {
    module: Module,
    /// The memories imported and the names they are imported by, in order.
    memories: Vec<(Mem, String)>,
}

/// A module compiled, as [`load`] gives it.
pub(crate) type Shared = runtime::Shared<Wah>;

type Call<'a> = Caller<'a, State<Wah>>;

impl Backend for Wah {
    type Native = Native;
    type Memory = Memory;
    type Instance = Instance;
    type Store = Store<State<Wah>>;
    type Error = wah::Error;

    fn compiled() -> &'static Mutex<HashMap<[u8; 32], Shared>> {
        static COMPILED: LazyLock<Mutex<HashMap<[u8; 32], Shared>>> = LazyLock::new(Default::default);
        &COMPILED
    }

    fn native(wasm: &[u8], _: (u64, Option<u64>), imports: &[Import]) -> Decoded<Native> {
        let module = Module::new(&CONFIG, wasm).map_err(|e| Failure::Invalid(format!("not compiled: {e:#}")))?;
        let memories = imports
            .iter()
            .filter_map(|i| match *i {
                Import::Memory(m) => Some((m, m.name())),
                Import::Func(_) => None,
            })
            .collect();
        Ok(Native { module, memories })
    }

    fn store(state: State<Wah>) -> Self::Store {
        new_store(state)
    }

    async fn instantiate<'a>(
        store: &mut Self::Store,
        c: &Compiled<Wah>,
        mem: &mut (dyn FnMut(Mem) -> MemSpec<'a> + Send),
    ) -> Decoded<(Instance, Vec<Option<Memory>>)> {
        // the host module `aqr`: the host functions, and the memories of this application
        let mut linker = LINKERS[c.released as usize].clone();
        let mut inits = Vec::new();
        for (m, name) in &c.native.memories {
            let spec = mem(*m);
            let ty = match spec.wide {
                true => MemoryType::new64(spec.min, spec.max),
                false => MemoryType::new(spec.min as u32, spec.max.map(|m| m as u32)),
            };
            linker.memory("aqr", name, ty).map_err(runtime::over::<Wah>)?;
            inits.push((*m, name, spec.init));
        }
        linker.instantiate_hosts(store).map_err(runtime::over::<Wah>)?;
        let mut outputs = vec![None; store.data().outputs_len()];
        for (m, name, init) in inits {
            let memory = store.get_memory("aqr", name).expect("a memory defined");
            if let Some(d) = init {
                memory.data_mut(&mut *store)[..d.len()].copy_from_slice(d);
            }
            store.data_mut().attach(m, memory, &mut outputs);
        }
        let instance = Instance::new(store, &c.native.module).map_err(runtime::not_instantiated::<Wah>)?;
        Ok((instance, outputs))
    }

    async fn call_entry(store: &mut Self::Store, instance: &Instance, part: bool, args: &[i64]) -> wah::Result<()> {
        let entry = instance.get_func(&mut *store, if part { PART } else { WHOLE }).expect("the entry point");
        let args: Vec<Val> = args.iter().map(|&a| Val::I64(a)).collect();
        entry.call_async(store, &args, &mut []).await
    }

    async fn call_task(store: &mut Self::Store, instance: &Instance, arg: i32, i: i32) -> wah::Result<()> {
        let task = instance.get_typed_func::<(i32, i32), ()>(&mut *store, TASK).expect("aqr_task");
        task.call_async(store, (arg, i)).await
    }

    fn cause(e: &wah::Error) -> Cause<'_> {
        if let Some(h) = e.downcast_ref::<HostErr>() {
            return Cause::Host(h);
        }
        match e.wah_code() {
            Some(Code::StackOverflow) => Cause::StackOverflow,
            Some(c) if c.is_trap() => Cause::Trap(e.to_string()),
            _ => Cause::Other,
        }
    }
}

impl Access for Call<'_> {
    type B = Wah;

    fn state(&self) -> &State<Wah> {
        self.data()
    }

    fn state_mut(&mut self) -> &mut State<Wah> {
        self.data_mut()
    }

    fn mem_len(&self, m: Memory) -> usize {
        m.data_size(self)
    }

    fn mem(&self, m: Memory) -> &[u8] {
        m.data(self)
    }

    fn mem_mut(&mut self, m: Memory) -> &mut [u8] {
        m.data_mut(self)
    }

    fn mem_and_state(&mut self, m: Memory) -> (&mut [u8], &mut State<Wah>) {
        m.data_and_store_mut(self)
    }
}

impl Access for Store<State<Wah>> {
    type B = Wah;

    fn state(&self) -> &State<Wah> {
        self.data()
    }

    fn state_mut(&mut self) -> &mut State<Wah> {
        self.data_mut()
    }

    fn mem_len(&self, m: Memory) -> usize {
        m.data_size(self)
    }

    fn mem(&self, m: Memory) -> &[u8] {
        m.data(self)
    }

    fn mem_mut(&mut self, m: Memory) -> &mut [u8] {
        m.data_mut(self)
    }

    fn mem_and_state(&mut self, m: Memory) -> (&mut [u8], &mut State<Wah>) {
        m.data_and_store_mut(self)
    }
}

impl ResourceLimiter for State<Wah> {
    fn memory_growing(&mut self, current: u64, desired: u64, _: Option<u64>) -> wah::Result<bool> {
        self.grow(current, desired).map_err(wah::Error::new)?;
        Ok(true)
    }

    fn table_growing(&mut self, current: usize, desired: usize, _: Option<usize>) -> wah::Result<bool> {
        self.grow_tables(current as u64, desired as u64).map_err(wah::Error::new)?;
        Ok(true)
    }
}

/// `wasm`, of SHA-512/256 `hash`, checked against the profile and compiled (once a process).
pub fn load(wasm: &[u8], hash: [u8; 32]) -> Decoded<Box<dyn Loaded>> {
    runtime::load::<Wah>(wasm, hash)
}

/// [`load`] with the bound of the application's memories `bound` ([`set_application_bound`])
/// of its own, for tests.
#[doc(hidden)]
pub fn load_bounded(wasm: &[u8], hash: [u8; 32], bound: u64) -> Decoded<Box<dyn Loaded>> {
    runtime::load_bounded::<Wah>(wasm, hash, bound)
}

/// [`load`] of a module as if it were of a release (not kept), for tests of the earlier rules.
#[doc(hidden)]
pub fn load_released(wasm: &[u8]) -> Decoded<Box<dyn Loaded>> {
    runtime::load_released::<Wah>(wasm)
}

/// [`load`], of the module itself (for [`Shared::apply_into`]).
#[cfg(feature = "sandbox")]
pub(crate) fn compiled(wasm: &[u8], hash: [u8; 32]) -> Decoded<Shared> {
    runtime::compiled::<Wah>(wasm, hash)
}

/// The host functions, as a module of the current rules imports them (of a release's, `released`).
fn linker(released: bool) -> Linker<State<Wah>> {
    let mut l = Linker::new();
    let names = [
        "aqr_request",
        "aqr_release",
        "aqr_commit",
        "aqr_heartbeat",
        "aqr_log",
        "aqr_spawn",
        "aqr_result",
        "aqr_join",
        "aqr_take",
        "aqr_chan",
        "aqr_send",
        "aqr_recv",
        "aqr_close",
    ];
    for name in names {
        let (f, ..) = runtime::func_of(name, released).expect("a host function");
        host(&mut l, name, f).expect("a host function defined");
    }
    l
}

/// Defines the host function `f` as `name`.
fn host(l: &mut Linker<State<Wah>>, name: &str, f: HostFn) -> wah::Result<()> {
    let err = wah::Error::new;
    match f {
        HostFn::Request => l.func_wrap("aqr", name, move |mut c: Call<'_>, k: i32, hi: i64| -> wah::Result<()> {
            runtime::request(&mut c, k, hi).map_err(err)
        }),
        HostFn::Release => l.func_wrap("aqr", name, move |mut c: Call<'_>, k: i32, lo: i64| -> wah::Result<()> {
            runtime::release(&mut c, k, lo).map_err(err)
        }),
        HostFn::Commit => l.func_wrap("aqr", name, move |mut c: Call<'_>, j: i32, hi: i64| -> wah::Result<()> {
            runtime::commit(&mut c, j, hi).map_err(err)
        }),
        HostFn::Heartbeat => l.func_wrap("aqr", name, |_: Call<'_>| {}),
        HostFn::Log => l.func_wrap("aqr", name, |mut c: Call<'_>, ptr: i32, len: i32| runtime::log(&mut c, ptr, len)),
        HostFn::SpawnEarlier => {
            l.func_wrap("aqr", name, move |mut c: Call<'_>, arg: i32, n: i32| -> wah::Result<i32> {
                runtime::spawn_earlier(&mut c, arg, n).map_err(err)
            })
        }
        HostFn::Spawn => l.func_wrap(
            "aqr",
            name,
            move |mut c: Call<'_>, class: i32, count: i32, records: i32, arg: i32, n: i32| -> wah::Result<i32> {
                runtime::spawn_tasks(&mut c, class, count, records, arg, n).map_err(err)
            },
        ),
        HostFn::Result => l.func_wrap("aqr", name, move |mut c: Call<'_>, ptr: i32, len: i32| -> wah::Result<()> {
            runtime::result(&mut c, ptr, len).map_err(err)
        }),
        HostFn::Join => l.func_wrap_poll(
            "aqr",
            name,
            move |c: Call<'_>, cx: &mut Context<'_>, h: i32, i: i32| -> Poll<wah::Result<i32>> {
                runtime::join(&c, cx, h, i).map_err(err)
            },
        ),
        HostFn::Take => {
            l.func_wrap("aqr", name, move |mut c: Call<'_>, h: i32, i: i32, dst: i32, len: i32| -> wah::Result<()> {
                runtime::take(&mut c, h, i, dst, len).map_err(err)
            })
        }
        HostFn::Chan => l.func_wrap("aqr", name, move |mut c: Call<'_>, cap: i32| -> wah::Result<i32> {
            runtime::chan(&mut c, cap).map_err(err)
        }),
        // (called again with the same parameters as they are polled again, the instance waiting)
        HostFn::Send => l.func_wrap_poll(
            "aqr",
            name,
            move |c: Call<'_>, cx: &mut Context<'_>, ch: i32, ptr: i32, len: i32| -> Poll<wah::Result<()>> {
                runtime::send(&c, cx, ch, ptr, len).map_err(err)
            },
        ),
        HostFn::Recv => l.func_wrap_poll(
            "aqr",
            name,
            move |mut c: Call<'_>, cx: &mut Context<'_>, ch: i32, dst: i32, cap: i32| -> Poll<wah::Result<i32>> {
                runtime::recv(&mut c, cx, ch, dst, cap).map_err(err)
            },
        ),
        HostFn::Close => l.func_wrap("aqr", name, move |c: Call<'_>, ch: i32| -> wah::Result<()> {
            runtime::close(&c, ch).map_err(err)
        }),
    }?;
    Ok(())
}
