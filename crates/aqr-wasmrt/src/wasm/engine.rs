//! Modules run as WebAssembly by Wasmtime, as the spec's "Module execution" defines (with the
//! feature `wasmtime`): the engine's side of [`runtime`], which has all the rest: the engine and
//! its configuration, the host functions registered, instances and calls made.

use super::runtime::{
    self, Access, Backend, Cause, Compiled, HostErr, HostFn, Import, MemSpec, PART, State, TASK, WHOLE,
};
use super::*;
use std::collections::HashMap;
use std::future::poll_fn;
use std::sync::{LazyLock, Mutex};

use aqr_archive::{Failure, Loaded};
use wasmtime::{
    Caller, Config, Engine, Extern, Func, Instance, Memory, MemoryType, Module, ResourceLimiter, Store, Trap, Val,
};

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let mut c = Config::new();
    // WebAssembly 2.0, with multiple memories and 64-bit addresses, deterministic (the rest of
    // 3.0 is not built in, or turned down by `compile`)
    c.wasm_multi_memory(true)
        .wasm_memory64(true)
        .wasm_simd(true)
        .wasm_relaxed_simd(false)
        .wasm_tail_call(false)
        .wasm_extended_const(false)
        .wasm_gc(false)
        .wasm_wide_arithmetic(false)
        .wasm_custom_page_sizes(false)
        .wasm_stack_switching(false)
        .cranelift_nan_canonicalization(true);
    // the working memories (as defined by `Compiled::working_module`) copied on write over,
    // where the system has placeholders (else copied)
    #[cfg(windows)]
    if crate::cow::placeheld() {
        c.with_host_memory(std::sync::Arc::new(crate::cow::Creator));
    }
    Engine::new(&c).expect("the configuration of Wasmtime")
});

/// The engine made, and a module compiled: what Wasmtime makes or loads once a process (its
/// threads of compilation), made before a worker of the sandbox is locked down.
#[cfg(feature = "sandbox")]
pub fn warm_up() {
    // a module of a function of no parameters and results, doing nothing
    const MODULE: &[u8] = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x04\x01\x02\0\x0b";
    Module::new(&ENGINE, MODULE).expect("a module of a function compiled");
}

/// Wasmtime, as [`Backend`].
pub(crate) struct Wasmtime;

/// What Wasmtime makes of a module.
pub(crate) struct Native {
    module: Module,
    /// A module defining a memory of the working memory's type (exported as `m`), the working
    /// memories made as it defines them where they are to be made so (of `cow::Creator`).
    working_module: Option<Module>,
}

/// A module compiled, as [`load`] gives it.
pub(crate) type Shared = runtime::Shared<Wasmtime>;

type Call<'a> = Caller<'a, State<Wasmtime>>;

impl Backend for Wasmtime {
    type Native = Native;
    type Memory = Memory;
    type Instance = Instance;
    type Store = Store<State<Wasmtime>>;
    type Error = wasmtime::Error;

    fn compiled() -> &'static Mutex<HashMap<[u8; 32], Shared>> {
        static COMPILED: LazyLock<Mutex<HashMap<[u8; 32], Shared>>> = LazyLock::new(Default::default);
        &COMPILED
    }

    fn native(wasm: &[u8], working: (u64, Option<u64>), _: &[Import]) -> Decoded<Native> {
        let module = Module::new(&ENGINE, wasm).map_err(|e| Failure::Invalid(format!("not compiled: {e:#}")))?;
        let working_module = if cfg!(windows) {
            let m = Module::new(&ENGINE, memory_module(working));
            Some(m.map_err(|e| Failure::Resource(format!("the working memory not compiled: {e}")))?)
        } else {
            None
        };
        Ok(Native { module, working_module })
    }

    fn store(state: State<Wasmtime>) -> Self::Store {
        let mut store = Store::new(&ENGINE, state);
        store.limiter(|s| s);
        store
    }

    async fn instantiate<'a>(
        store: &mut Self::Store,
        c: &Compiled<Wasmtime>,
        mem: &mut (dyn FnMut(Mem) -> MemSpec<'a> + Send),
    ) -> Decoded<(Instance, Vec<Option<Memory>>)> {
        let mut externs = Vec::with_capacity(c.imports.len());
        let mut outputs = vec![None; store.data().outputs_len()];
        for i in &c.imports {
            externs.push(match *i {
                Import::Memory(m) => {
                    let spec = mem(m);
                    let ty = match spec.wide {
                        true => MemoryType::new64(spec.min, spec.max),
                        false => MemoryType::new(spec.min as u32, spec.max.map(|m| m as u32)),
                    };
                    let ty = ty.map_err(runtime::over::<Wasmtime>)?;
                    let memory = match (m, &c.native.working_module) {
                        (Mem::Working, Some(wm)) => {
                            defined(store, wm, ty.minimum()).await.map_err(runtime::over::<Wasmtime>)?
                        }
                        _ => Memory::new(&mut *store, ty).map_err(runtime::over::<Wasmtime>)?,
                    };
                    if let Some(d) = spec.init {
                        memory.data_mut(&mut *store)[..d.len()].copy_from_slice(d);
                    }
                    store.data_mut().attach(m, memory, &mut outputs);
                    Extern::Memory(memory)
                }
                Import::Func(f) => Extern::Func(host(store, f)),
            });
        }
        let instance = Instance::new_async(&mut *store, &c.native.module, &externs)
            .await
            .map_err(runtime::not_instantiated::<Wasmtime>)?;
        Ok((instance, outputs))
    }

    async fn call_entry(
        store: &mut Self::Store,
        instance: &Instance,
        part: bool,
        args: &[i64],
    ) -> wasmtime::Result<()> {
        let entry = instance.get_func(&mut *store, if part { PART } else { WHOLE }).expect("the entry point");
        let args: Vec<Val> = args.iter().map(|&a| Val::I64(a)).collect();
        entry.call_async(store, &args, &mut []).await
    }

    async fn call_task(store: &mut Self::Store, instance: &Instance, arg: i32, i: i32) -> wasmtime::Result<()> {
        let task = instance.get_typed_func::<(i32, i32), ()>(&mut *store, TASK).expect("aqr_task");
        task.call_async(store, (arg, i)).await
    }

    fn cause(e: &wasmtime::Error) -> Cause<'_> {
        if let Some(h) = e.downcast_ref::<HostErr>() {
            return Cause::Host(h);
        }
        match e.downcast_ref::<Trap>() {
            Some(Trap::StackOverflow) => Cause::StackOverflow,
            Some(t) => Cause::Trap(t.to_string()),
            None => Cause::Other,
        }
    }
}

impl Access for Call<'_> {
    type B = Wasmtime;

    fn state(&self) -> &State<Wasmtime> {
        self.data()
    }

    fn state_mut(&mut self) -> &mut State<Wasmtime> {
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

    fn mem_and_state(&mut self, m: Memory) -> (&mut [u8], &mut State<Wasmtime>) {
        m.data_and_store_mut(self)
    }
}

impl Access for Store<State<Wasmtime>> {
    type B = Wasmtime;

    fn state(&self) -> &State<Wasmtime> {
        self.data()
    }

    fn state_mut(&mut self) -> &mut State<Wasmtime> {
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

    fn mem_and_state(&mut self, m: Memory) -> (&mut [u8], &mut State<Wasmtime>) {
        m.data_and_store_mut(self)
    }
}

impl ResourceLimiter for State<Wasmtime> {
    fn memory_growing(&mut self, current: usize, desired: usize, _: Option<usize>) -> wasmtime::Result<bool> {
        self.grow(current as u64, desired as u64)?;
        Ok(true)
    }

    fn table_growing(&mut self, current: usize, desired: usize, _: Option<usize>) -> wasmtime::Result<bool> {
        self.grow_tables(current as u64, desired as u64)?;
        Ok(true)
    }
}

/// A module defining a memory of 32 bits of `limits` (in pages), exported as `m`.
fn memory_module((min, max): (u64, Option<u64>)) -> Vec<u8> {
    fn leb(v: &mut Vec<u8>, mut n: u64) {
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            v.push(if n == 0 { b } else { b | 0x80 });
            if n == 0 {
                return;
            }
        }
    }
    let mut limits = vec![max.is_some() as u8];
    leb(&mut limits, min);
    if let Some(max) = max {
        leb(&mut limits, max);
    }
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    // the memory section: one memory
    m.push(5);
    leb(&mut m, 1 + limits.len() as u64);
    m.push(1);
    m.extend(limits);
    // the export section: memory 0 as `m`
    m.extend([7, 5, 1, 1, b'm', 2, 0]);
    m
}

/// A memory of `pages` pages, as the module `wm` ([`memory_module`]) defines it.
async fn defined(store: &mut Store<State<Wasmtime>>, wm: &Module, pages: u64) -> wasmtime::Result<Memory> {
    let i = Instance::new_async(&mut *store, wm, &[]).await?;
    let m = i.get_memory(&mut *store, "m").expect("the memory defined");
    let have = m.size(&*store);
    if pages > have {
        m.grow(&mut *store, pages - have)?;
    }
    Ok(m)
}

/// `wasm`, of SHA-512/256 `hash`, checked against the profile and compiled (once a process).
pub fn load(wasm: &[u8], hash: [u8; 32]) -> Decoded<Box<dyn Loaded>> {
    runtime::load::<Wasmtime>(wasm, hash)
}

/// [`load`] with the bound of the application's memories `bound` ([`set_application_bound`])
/// of its own, for tests.
#[doc(hidden)]
pub fn load_bounded(wasm: &[u8], hash: [u8; 32], bound: u64) -> Decoded<Box<dyn Loaded>> {
    runtime::load_bounded::<Wasmtime>(wasm, hash, bound)
}

/// [`load`] of a module as if it were of a release (not kept), for tests of the earlier rules.
#[doc(hidden)]
pub fn load_released(wasm: &[u8]) -> Decoded<Box<dyn Loaded>> {
    runtime::load_released::<Wasmtime>(wasm)
}

/// [`load`], of the module itself (for [`Shared::apply_into`]).
#[cfg(feature = "sandbox")]
pub(crate) fn compiled(wasm: &[u8], hash: [u8; 32]) -> Decoded<Shared> {
    runtime::compiled::<Wasmtime>(wasm, hash)
}

/// The host function `f`.
fn host(store: &mut Store<State<Wasmtime>>, f: HostFn) -> Func {
    let err = wasmtime::Error::new;
    match f {
        HostFn::Request => Func::wrap(&mut *store, move |mut c: Call<'_>, k: i32, hi: i64| -> wasmtime::Result<()> {
            runtime::request(&mut c, k, hi).map_err(err)
        }),
        HostFn::Release => Func::wrap(&mut *store, move |mut c: Call<'_>, k: i32, lo: i64| -> wasmtime::Result<()> {
            runtime::release(&mut c, k, lo).map_err(err)
        }),
        HostFn::Commit => Func::wrap(&mut *store, move |mut c: Call<'_>, j: i32, hi: i64| -> wasmtime::Result<()> {
            runtime::commit(&mut c, j, hi).map_err(err)
        }),
        HostFn::Heartbeat => Func::wrap(&mut *store, || {}),
        HostFn::Log => Func::wrap(&mut *store, |mut c: Call<'_>, ptr: i32, len: i32| runtime::log(&mut c, ptr, len)),
        HostFn::SpawnEarlier => {
            Func::wrap(&mut *store, move |mut c: Call<'_>, arg: i32, n: i32| -> wasmtime::Result<i32> {
                runtime::spawn_earlier(&mut c, arg, n).map_err(err)
            })
        }
        HostFn::Spawn => Func::wrap(
            &mut *store,
            move |mut c: Call<'_>, class: i32, count: i32, records: i32, arg: i32, n: i32| -> wasmtime::Result<i32> {
                runtime::spawn_tasks(&mut c, class, count, records, arg, n).map_err(err)
            },
        ),
        HostFn::Result => Func::wrap(&mut *store, move |mut c: Call<'_>, ptr: i32, len: i32| -> wasmtime::Result<()> {
            runtime::result(&mut c, ptr, len).map_err(err)
        }),
        HostFn::Join => Func::wrap_async(&mut *store, move |c: Call<'_>, (h, i): (i32, i32)| {
            Box::new(async move { poll_fn(|cx| runtime::join(&c, cx, h, i)).await.map_err(err) })
        }),
        HostFn::Take => Func::wrap(
            &mut *store,
            move |mut c: Call<'_>, h: i32, i: i32, dst: i32, len: i32| -> wasmtime::Result<()> {
                runtime::take(&mut c, h, i, dst, len).map_err(err)
            },
        ),
        HostFn::Chan => Func::wrap(&mut *store, move |mut c: Call<'_>, cap: i32| -> wasmtime::Result<i32> {
            runtime::chan(&mut c, cap).map_err(err)
        }),
        HostFn::Send => Func::wrap_async(&mut *store, move |c: Call<'_>, (ch, ptr, len): (i32, i32, i32)| {
            Box::new(async move { poll_fn(|cx| runtime::send(&c, cx, ch, ptr, len)).await.map_err(err) })
        }),
        HostFn::Recv => Func::wrap_async(&mut *store, move |mut c: Call<'_>, (ch, dst, cap): (i32, i32, i32)| {
            Box::new(async move { poll_fn(|cx| runtime::recv(&mut c, cx, ch, dst, cap)).await.map_err(err) })
        }),
        HostFn::Close => Func::wrap(&mut *store, move |c: Call<'_>, ch: i32| -> wasmtime::Result<()> {
            runtime::close(&c, ch).map_err(err)
        }),
    }
}
