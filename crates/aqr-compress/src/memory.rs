//! The memory limits declared for the applications of modules (spec, "Module execution"): the
//! memories of the parameters, resources, inputs and outputs (a part module's inputs and
//! outputs within their windows), and the module's plan of its working memories
//! ([`aqr_formula::Module::plan_in_pages`]), which is exact and has no room. The inputs are those
//! that the recompressors made: the prevalidation, which evaluates the formulas as they are made
//! ([`crate::verify`]), has the limits worked out where it runs an application, and [`declare`]
//! works out the others, making their inputs as plans ask.

use std::collections::HashMap;
use std::sync::Mutex;

use aqr_archive::Evaluate;
use aqr_archive::Modules;
use aqr_formula::{Apply, Contents, Formula, Module, NO_LIMIT, Node, Plan};
use xxhash_rust::xxh3::Xxh3;

/// What an application is but for its inputs' bytes: its module, parameters, resources'
/// lengths, inputs' lengths and output's length, hashed. Applications alike in all of these
/// get the largest of their limits ([`Limits`]).
pub(crate) type Shape = u128;

pub(crate) fn shape(a: &Apply, inputs: &[u64]) -> Shape {
    let mut h = Xxh3::new();
    let mut part = |b: &[u8]| {
        h.update(&(b.len() as u64).to_le_bytes());
        h.update(b);
    };
    part(a.module.name.as_bytes());
    part(&a.module.version.to_le_bytes());
    part(&a.params);
    a.resources.iter().for_each(|r| part(&(r.len() as u64).to_le_bytes()));
    inputs.iter().for_each(|i| part(&i.to_le_bytes()));
    part(&a.len.to_le_bytes());
    h.digest128()
}

/// Limits worked out, by [`shape`].
#[derive(Default)]
pub(crate) struct Limits(pub HashMap<Shape, Plan>);

impl Limits {
    /// `limit` for `s`, the larger of it and any before it of each limit.
    pub fn put(&mut self, s: Shape, limit: Plan) {
        let l = self.0.entry(s).or_default();
        l.instance = l.instance.max(limit.instance);
        if l.tasks.len() < limit.tasks.len() {
            l.tasks.resize(limit.tasks.len(), 0);
        }
        l.tasks.iter_mut().zip(limit.tasks).for_each(|(l, n)| *l = (*l).max(n));
    }

    pub fn extend(&mut self, other: Limits) {
        other.0.into_iter().for_each(|(s, l)| self.put(s, l));
    }
}

/// The limits of application `a` of inputs of `lens` bytes (the bytes themselves in
/// `contents`) and outputs of `outputs` bytes: [`NO_LIMIT`] for a module of no plan or
/// none built (tests'), and where its plan fails, which is a bug of the plan (declaring
/// none rather than losing the archive): the instance's memory limit with the memories imported,
/// and a task limit for each class.
pub(crate) fn limit(a: &Apply, lens: &[u64], outputs: &[u64], contents: &dyn Contents) -> Plan {
    let none = Plan { instance: NO_LIMIT, tasks: Vec::new() };
    let resources: Vec<u64> = a.resources.iter().map(|r| r.len() as u64).collect();
    match aqr_decompress::needed_by(a.module, &a.params, &resources, lens, outputs, contents) {
        Ok(Some(plan)) => plan,
        Ok(None) => none,
        Err(aqr_decompress::NoPlan) => {
            eprintln!("aqr-compress: no memory plan of {} (a bug), none declared", a.module);
            none
        }
    }
}

/// Panics where `memory_limit` and `task_limits`, declared of an application of `module` (as its
/// archive has them), are under `need`, its plan of the inputs it is applied to: a bug of the
/// encoder, whose archive decoders would refuse (spec, "Module execution"), never to be written.
/// Nothing is told where nothing is declared ([`NO_LIMIT`]) or the module has no plan.
pub(crate) fn assert_within(module: &str, need: &Plan, memory_limit: u64, task_limits: &[u64]) {
    if memory_limit == NO_LIMIT || need.instance == NO_LIMIT {
        return;
    }
    let tasks = need.tasks.iter().enumerate().all(|(k, &n)| n <= task_limits.get(k).copied().unwrap_or(0));
    assert!(
        need.instance <= memory_limit && tasks,
        "{module}: a memory limit of {memory_limit} B and task limits {task_limits:?} declared, under its plan \
         of {} B and {:?} (a bug of the encoder: decoders would refuse the archive)",
        need.instance,
        need.tasks
    );
}

/// The bound on the minimal bound of an application ([`Plan::minimal`]) that the encoder keeps
/// to by default: 256 MiB, half of what the decoders support ([`aqr_formula::SUPPORTED_BOUND`]),
/// so that a decoder may run applications side by side. Text, FASTA, rasters, flate-set, bundle,
/// mszip and the LZMA modules fit it at any length (segments, part modules); the LZMA modules'
/// data window follows the dictionary and their match finder's rings its reach, which the
/// encoder lowers until the plan fits (`aqr_lzma::plan::finder_for`: 7-Zip's 64 MiB dictionary
/// with a reach of 8 MiB, 186 MiB).
pub const DEFAULT_BOUND: u64 = 256 << 20;

/// Modules allowed a larger bound than [`DEFAULT_BOUND`] by default, with their bounds (at most
/// [`aqr_formula::SUPPORTED_BOUND`]): where 256 MiB loses much and splitting is no help. None yet.
const EXCEPTIONS: &[(&str, u64)] = &[];

aqr_common::zopt! {
    /// The bound of a module's applications by default, in place of [`DEFAULT_BOUND`] or its exception
    /// ([`EXCEPTIONS`]).
    static BOUND: Family<u64> = Family::new(
        "bound:MODULE",
        || {
            let mut names: Vec<&'static str> = aqr_decompress::MODULES.iter().map(|m| m.name).collect();
            names.dedup();
            names
        },
        "256M, or the module's exception",
        "most bytes of the minimal bound of the module's applications, where application-bound is not given",
    );
}

/// The most that the minimal bound of an application of `module` may be, under the `bound` of
/// [`crate::Options::application_bound`]: that given, or by default [`DEFAULT_BOUND`] or the
/// module's exception to it.
pub(crate) fn bound_of(bound: Option<u64>, module: Module) -> u64 {
    match bound {
        Some(b) => b,
        None => BOUND.get(module.name).unwrap_or_else(|| {
            EXCEPTIONS.iter().find(|e| e.0 == module.name).map_or(DEFAULT_BOUND, |e| e.1.max(DEFAULT_BOUND))
        }),
    }
}

/// A recompression not used, or an application kept, for its minimal bound over the bound; or a
/// recompression given up for the heap it took ([`Fallback::heap`]) or for a panic
/// ([`Fallback::panicked`]): what [`fallbacks`] tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// The module of the application; of a recompression given up for its heap, the format.
    pub module: &'static str,
    /// The minimal bound of the application (the largest of the formula's), in bytes: exact, the
    /// plan's instance limit with its memories imported and the sum of its task limits, as the
    /// application would declare them. Of a recompression given up for its heap, the bytes it
    /// held as it did.
    pub needed: u64,
    /// The bytes of the data the recompressor was given.
    pub bytes: u64,
    /// The application was kept (made by a step after the recompressors), not given up.
    pub kept: bool,
    /// The recompression gave up as it took more heap than one may
    /// ([`aqr_common::allowance`], of [`aqr_common::budget::attempt_limit`]).
    pub heap: bool,
    /// The recompression panicked (a bug of the recompressor), its `module` the format, `needed`
    /// 0; the data was kept as it is.
    pub panicked: bool,
    /// The recompression was given up as its formula would make a decoder do more than the
    /// spec's floor of formula work (F57), its `module` the format, `needed` the formula work;
    /// the data was kept as it is.
    pub work: bool,
    /// The panic's message; empty unless `panicked`.
    pub message: String,
}

/// A minimal bound told exactly, for logs: its bytes, and MiB rounded up (never less than it
/// is, so that a bound just passed does not read as met).
pub fn bound_text(bytes: u64) -> String {
    let hundredths = (bytes as u128 * 100).div_ceil(1 << 20);
    format!("{bytes} B = {}.{:02} MiB", hundredths / 100, hundredths % 100)
}

static FALLBACKS: Mutex<Vec<Fallback>> = Mutex::new(Vec::new());

/// The recompressions given up so far, and the applications kept over the bound, for their
/// bound ([`crate::Options::application_bound`]); emptied.
pub fn fallbacks() -> Vec<Fallback> {
    std::mem::take(&mut *FALLBACKS.lock().unwrap())
}

/// The application of `f` of the largest minimal bound over the bound of its module under
/// `bound` ([`bound_of`]): its module and the bound, if any. Its inputs are made by `m` as
/// plans ask.
pub(crate) fn exceeding(f: &Formula, m: &(impl Modules + Sync), bound: Option<u64>) -> Option<(Module, u64)> {
    let worst: Mutex<Option<(Module, u64)>> = Mutex::new(None);
    let plans = f.plans(m, &|a, outputs, contents| {
        let p = match a.memory_limit {
            NO_LIMIT => {
                let lens: Vec<u64> = a.inputs.iter().map(Node::len).collect();
                limit(a, &lens, outputs, contents)
            }
            _ => Plan { instance: a.memory_limit, tasks: a.task_limits.clone() },
        };
        let needed = p.minimal();
        let mut w = worst.lock().unwrap();
        if needed > bound_of(bound, a.module) && w.is_none_or(|(_, n)| needed > n) {
            *w = Some((a.module, needed));
        }
        Some(p)
    });
    drop(plans);
    worst.into_inner().unwrap()
}

/// Records a recompression given up for the data of `bytes` bytes.
pub(crate) fn gave_up(module: Module, needed: u64, bytes: u64) {
    FALLBACKS.lock().unwrap().push(Fallback {
        module: module.name,
        needed,
        bytes,
        kept: false,
        heap: false,
        panicked: false,
        work: false,
        message: String::new(),
    });
}

/// Records a recompression as `format` (its name) given up for its heap, of `used` bytes as it
/// did, for the data of `bytes` bytes.
pub(crate) fn gave_up_heap(format: &'static str, used: u64, bytes: u64) {
    FALLBACKS.lock().unwrap().push(Fallback {
        module: format,
        needed: used,
        bytes,
        kept: false,
        heap: true,
        panicked: false,
        work: false,
        message: String::new(),
    });
}

/// Records a recompression as `format` (its name) that panicked with `message`, for the data of
/// `bytes` bytes.
pub(crate) fn panicked(format: &'static str, message: String, bytes: u64) {
    FALLBACKS.lock().unwrap().push(Fallback {
        module: format,
        needed: 0,
        bytes,
        kept: false,
        heap: false,
        panicked: true,
        work: false,
        message,
    });
}

/// Records a recompression as `format` (its name) given up for its formula work of `work` bytes
/// (past the spec's floor, F57), for the data of `bytes` bytes.
pub(crate) fn gave_up_work(format: &'static str, work: u64, bytes: u64) {
    FALLBACKS.lock().unwrap().push(Fallback {
        module: format,
        needed: work,
        bytes,
        kept: false,
        heap: false,
        panicked: false,
        work: true,
        message: String::new(),
    });
}

/// Records the applications of `f`, whose limits are declared, that are over the bound under
/// `bound` ([`bound_of`]) though the recompressors kept to it: the sets and the like make them
/// after. `bytes` is the length of the data `f` stands for.
pub(crate) fn note_kept(f: &Formula, bound: Option<u64>, bytes: u64) {
    for a in f.applies() {
        let needed = aqr_formula::minimal_bound(a.memory_limit, &a.task_limits);
        if needed > bound_of(bound, a.module) {
            FALLBACKS.lock().unwrap().push(Fallback {
                module: a.module.name,
                needed,
                bytes: a.len.min(bytes),
                kept: true,
                heap: false,
                panicked: false,
                work: false,
                message: String::new(),
            });
        }
    }
}

aqr_common::zopt! {
    /// Whether the memory limits of the applications are declared ([`declare`]), the plans of their modules.
    static DECLARE: Opt<bool> =
        Opt::flag("memory:declare", true, "declare the memory limits of the applications (no-declare: none)");
}

/// Declares the memory limits of `f`'s applications: those declared already kept (of a formula
/// sealed, whose inputs are no longer at hand), else those of `known` (worked out as the
/// prevalidation ran them), else worked out, the inputs made by `m` as plans ask for them.
/// Verifying checks what is declared ([`assert_within`]).
pub(crate) fn declare(f: &mut crate::choose::Settled, m: &(impl Modules + Sync), known: &Limits) {
    if !DECLARE.get() {
        return;
    }
    let declared = f.declare_memory(m, &|a, outputs, contents| {
        if a.memory_limit != aqr_formula::NO_LIMIT {
            return Some(Plan { instance: a.memory_limit, tasks: a.task_limits.clone() });
        }
        let lens: Vec<u64> = a.inputs.iter().map(Node::len).collect();
        Some(match known.0.get(&shape(a, &lens)) {
            Some(l) => l.clone(),
            None => limit(a, &lens, outputs, contents),
        })
    });
    declared.expect("a limit for each application");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A part module's inputs and outputs count within their windows: flate-inflate's limit is
    /// the same small one whatever the lengths.
    #[test]
    fn part_windows() {
        let a = Apply {
            module: aqr_flate::formula::INFLATE,
            resources: vec![],
            params: vec![],
            inputs: vec![],
            len: 0,
            memory_limit: NO_LIMIT,
            task_limits: Vec::new(),
        };
        let none: Vec<&[u8]> = Vec::new();
        let small = limit(&a, &[1 << 20], &[4 << 20], &none);
        let large = limit(&a, &[1 << 32], &[1 << 34], &none);
        assert!(small == large && large.instance < 4 << 20, "{small:?} {large:?}");
    }

    /// An application of several outputs not run before is declared with each output's memory,
    /// as the decoder counts them: `exe-recons/x86`'s two outputs, a window each (one window
    /// short failed xliveredist.msi's decoding).
    #[test]
    fn shared_outputs() {
        let mut f = Formula::raw("x", vec![0; 14]);
        let inputs = (0..14).map(|k| Node::slice(0, k, 1)).collect();
        let a = Apply {
            module: aqr_decompress::X86,
            resources: vec![aqr_formula::Resource::new(aqr_exe::arch::x86::Opcodes::BUILTIN.to_resource())],
            params: vec![0; 26],
            inputs,
            len: 0,
            memory_limit: NO_LIMIT,
            task_limits: Vec::new(),
        };
        let sizes = vec![157696, 15024];
        f.root = Node::concat(f.share(a.clone(), sizes.clone()));
        crate::declare_memory(&mut f);
        let declared = f.applies().iter().find(|a| a.module == aqr_decompress::X86).unwrap().memory_limit;
        let none: Vec<&[u8]> = Vec::new();
        assert_eq!(declared, limit(&a, &[1; 14], &sizes, &none).instance);
    }
}
