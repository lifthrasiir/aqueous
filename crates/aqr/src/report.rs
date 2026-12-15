//! `--json` of `-c`, `-d` and `-K`: on standard output, a line of JSON for each archive made,
//! extracted or tested, and a last line telling how the run ended. The archive's line is begun
//! where the frontends are told it is ([`crate::begin`]), filled as it is done ([`set`],
//! [`crate::end`]) and written as the next archive begins or the run ends: what is told of it
//! after it is written (files lost, entries not extracted, files continued in volumes not
//! given) is in it.
//!
//! An archive's line (`"type": "archive"`): `mode` (`compress`, `append`, `sync`, `decompress`
//! or `test`), `inputs`, `output` (the archive made, or where it was extracted; null where
//! tested), `done` (false of one the run stopped or failed in: what follows is then not there),
//! `files`, `read` and `written` (bytes), `seconds`, and of what was done:
//!
//! - compressing: `overhead`, `mirrors` and `recovery` (bytes of the archive), `contents` (by
//!   content, as `--stats=FILE.json` has them: [`crate::stats`]), `volumes` (of `-S`: each
//!   `path` and `size`);
//! - extracting and testing: `lost` (each `path` and `error`), `not_extracted` (how many
//!   entries), `incomplete` (files continued in volumes not given: each `path` and `remaining`
//!   bytes), `salvaged` (files of no name known from a segment cut short: `files`, `bytes` and
//!   where they were put, `into`).
//!
//! The last line (`"type": "end"`): `exit` (the exit status) and, where the run failed, `error`
//! (as told on standard error). Each line has `$schema`, of [`RUN`]; the schemas are under
//! `site/schema/`, a directory each by its name and date: a schema changed in what a reader may
//! rely on is another, of a later date.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};

/// Where the schemas are (`site/schema/` as the site has it).
macro_rules! schema {
    ($name:literal) => {
        concat!("https://lifthrasiir.github.io/aqueous/schema/", $name, "/")
    };
}

/// The schema of the lines of `-c`, `-d` and `-K` with `--json` (this module's).
pub const RUN: &str = schema!("run-20261215");
/// The schema of the lines of `-t --json` ([`crate::list`]).
pub const LIST: &str = schema!("list-20261215");
/// The schema of the lines of `--history --json` ([`crate::journal`]).
pub const HISTORY: &str = schema!("history-20261215");
/// The schema of the lines of `--diff --json` ([`crate::journal`]).
pub const DIFF: &str = schema!("diff-20261215");

/// Whether the lines are written (`--json` of `-c`, `-d` or `-K`).
static ON: AtomicBool = AtomicBool::new(false);

/// The archive's line being made, and whether it is ended (to be written as the next begins).
static CURRENT: Mutex<Option<Map<String, Value>>> = Mutex::new(None);

/// The error the run failed with.
static ERROR: Mutex<Option<String>> = Mutex::new(None);

fn current() -> std::sync::MutexGuard<'static, Option<Map<String, Value>>> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn init(on: bool) {
    ON.store(on, Ordering::SeqCst);
}

fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Writes line `o` on standard output, with its `$schema` first.
fn write(mut o: Map<String, Value>) {
    o.insert("$schema".into(), RUN.into());
    let mut out = std::io::stdout().lock();
    _ = writeln!(out, "{}", Value::Object(o)).and_then(|()| out.flush());
}

/// An archive begun (the one before written): of `mode`, from `inputs` to `output`.
pub fn begin(mode: &str, inputs: &[PathBuf], output: Option<&Path>) {
    if !on() {
        return;
    }
    let mut c = current();
    if let Some(o) = c.take() {
        write(o);
    }
    let mut o = Map::new();
    o.insert("type".into(), "archive".into());
    o.insert("mode".into(), mode.into());
    o.insert("inputs".into(), inputs.iter().map(|i| Value::from(i.display().to_string())).collect());
    o.insert("output".into(), output.map(|o| o.display().to_string()).into());
    o.insert("done".into(), false.into());
    *c = Some(o);
}

/// The archive done: `files`, `read` and `written` bytes in `seconds`; to `output` (as it is
/// told: of volumes, the first).
pub fn end(output: Option<&Path>, files: usize, read: u64, written: u64, seconds: f64) {
    let mut c = current();
    let Some(o) = c.as_mut() else { return };
    o.insert("output".into(), output.map(|o| o.display().to_string()).into());
    o.insert("done".into(), true.into());
    o.insert("files".into(), files.into());
    o.insert("read".into(), read.into());
    o.insert("written".into(), written.into());
    o.insert("seconds".into(), seconds.into());
}

/// Sets `key` of the archive's line to what `v` makes (made only where `--json` is given and an
/// archive begun).
pub fn set(key: &str, v: impl FnOnce() -> Value) {
    if let Some(o) = current().as_mut() {
        o.insert(key.into(), v());
    }
}

/// The run failed with `e`.
pub fn failed(e: &str) {
    if on() {
        *ERROR.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_owned());
    }
}

/// The run ended with exit status `code`: the archive's line written, and the last. Once.
pub fn finish(code: i32) {
    if !ON.swap(false, Ordering::SeqCst) {
        return;
    }
    if let Some(o) = current().take() {
        write(o);
    }
    let mut o = Map::new();
    o.insert("type".into(), "end".into());
    o.insert("exit".into(), code.into());
    if let Some(e) = ERROR.lock().unwrap_or_else(|e| e.into_inner()).take() {
        o.insert("error".into(), e.into());
    }
    write(o);
}

/// Of content `c`, the object `--stats=FILE.json` has.
pub fn content(c: &crate::stats::Content) -> Value {
    let mut s = String::new();
    crate::stats::content_json(&mut s, c);
    serde_json::from_str(&s).expect("a content as JSON")
}
