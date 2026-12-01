//! What `--stats` tells of each archive made or decoded: the files by kind (how many, how
//! large, archived to how much, and the time they took), and where the time went, from the
//! threads sampled as it ran ([`aqr_common::trace`]).
//!
//! - `--stats`: on standard error, a line of the whole, and what stands out: the stretches the
//!   few threads (of the pool or not) were busy in and what ran then, the files that took long by themselves, the
//!   workers waiting much for something, and the kinds of files slow for their bytes or
//!   compressed hardly at all.
//! - `--stats=FILE.json`: that too, and everything sampled, as JSON (every archive of the run
//!   one of `runs`; below).
//! - `--stats=FILE.html`: that too, and a page of the same JSON with the script that shows it
//!   (`stats.html`): the threads over time, the heap by what allocated it, the time by
//!   label and the files by kind. The page opens other files of the JSON as well, and is opened
//!   in the browser where standard error is a terminal.
//!
//! The files are written again every [`EVERY`] as it runs, with the archive going on as a run
//! of its own (`partial`), and as the process ends where it is stopped (by a signal, or
//! [`crate::stop`]); each replaced whole (written aside, then renamed). A page of a `live`
//! state reloads itself as often, keeping what it shows (the run, the range, the tables' order,
//! where it is scrolled).
//!
//! The JSON, an object of `version` (1), `aqr` (the version of aqr that wrote it), `args` (the
//! arguments it was run with, but its own name; none in JSON of aqr before them), `state`
//! (`live`: written as it runs, `interrupted`: as it was stopped, `finished`: as it ended; none
//! in JSON of aqr before it) and `runs`, each:
//!
//! - `mode` (`compress`, `decompress` or `test`), `partial` (true of an archive not done: going
//!   on, stopped or failed; its `read` and `written` 0, its `contents` none), `input`, `output`,
//!   `seconds`, `threads`,
//!   `read` and `written` (bytes), `overhead` (bytes of the archive but the files', where
//!   compressed), `budget` (bytes of `-M`, null for none);
//! - `contents`, by content (the item of the samples): `path`, `kind` (the format it starts
//!   like, `-` for none), `len`, and where compressed `archived` (bytes of the archive that are
//!   its), `classes` (`archived` by the class of the streams holding it, largest first: `class`
//!   and `archived`, `(formula)` the formula block with the small streams in it; none of a file
//!   archived alone, nor in JSON of aqr before it),
//!   `same_as` (the content it is the same as), `modules`, and `lossy` where a rewriter of
//!   `--lossy` took it: `outcome` (`made`, archived as another file; `kept`, turned down;
//!   `failed`, not found the same), `format`, and of one made `classes` and `size` (of the file
//!   as it was), else `class` and `reason`;
//! - `fallbacks` (compressing only): the recompressions not used or given up, and the applications
//!   kept over the bound, each `module` (of a recompression given up for its heap or for a panic,
//!   the format), `needed` and `bytes`, `kept`, `heap`, `work` (given up for its formula work,
//!   `needed` that work; none in JSON of aqr before it) and `panicked` (whether a recompression
//!   panicked: its `message` follows, and its `needed` is 0; none in JSON of aqr before it);
//! - `hints` (compressing only): what came of the hints of the attributes, as lines
//!   (`aqr_compress::Hints::report`; none in JSON of aqr before it);
//! - `trace`: `interval` (seconds between samples, as it ended), `workers`, `labels` (by id:
//!   name and whether of waiting), `stacks` (by id: label ids, the outermost first; 0 is none,
//!   idle), `threads` (name and whether a worker of the pool; the others are the threads of part
//!   modules and of their tasks, whose work is attributed as the pool's is, and the "sandbox worker"s,
//!   made up from the CPU time a sandbox worker told for each application), and the samples by columns:
//!   `at` (seconds), `heap` and `rss` (bytes), `mapped` (bytes of the resident set of files
//!   mapped: the inputs, the spill; 0 where unknown), `held` (bytes taken of the budget), `reserved`
//!   (workers reserved or running), `samples`
//!   (by sample, of each thread its stack and item, one after the other; -1 for a thread ended
//!   or no item) and `bytes` (by sample, label ids and the bytes of large blocks they hold, one
//!   after the other), `outside` (the same of the bytes held outside the heap: the spill's
//!   regions, by what took them).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use aqr_common::trace::{self, DEAD, NO_ITEM, Trace};

use crate::{percent, size};

aqr_common::zopt_namespace!("stats", "--stats (aqr)");

aqr_common::zopt! {
    /// How often the files are written as it runs, in seconds.
    static EVERY: Opt<u64> = Opt::value("stats:every", 10, "seconds between the writes of the --stats files as it runs");
}

/// What `--stats` asked for.
pub struct Stats {
    /// Files to write (by their extension: JSON, else a page).
    outputs: Vec<PathBuf>,
    /// The runs so far, as JSON.
    runs: Mutex<Vec<String>>,
    /// The archive going on (from [`record`] until [`Stats::add`]ed; kept where it fails).
    current: Mutex<Option<Current>>,
    /// Held as the files are written; whether they were for the last time.
    writing: Mutex<bool>,
}

/// An archive going on, as its run will tell it.
struct Current {
    mode: &'static str,
    input: String,
    output: String,
    threads: usize,
    start: Instant,
    watch: trace::Watch,
}

/// What the files tell of the process: written as it runs, as it was stopped, as it ended.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Live,
    Interrupted,
    Finished,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Live => "live",
            Status::Interrupted => "interrupted",
            Status::Finished => "finished",
        }
    }
}

static STATS: OnceLock<Stats> = OnceLock::new();

/// Of files `outputs` to write, each of them [`takes`]: written every [`EVERY`] from now on, and
/// as the process is stopped ([`crate::stop::on_end`]).
pub fn init(outputs: Vec<PathBuf>) -> &'static Stats {
    let writes = !outputs.is_empty();
    let s = STATS.get_or_init(|| Stats {
        outputs,
        runs: Mutex::default(),
        current: Mutex::default(),
        writing: Mutex::new(false),
    });
    if writes {
        crate::stop::on_end(|| {
            if let Some(s) = STATS.get()
                && let Err(e) = s.write(Status::Interrupted, false)
            {
                eprintln!("aqr: {e}");
            }
        });
        let every = Duration::from_secs(EVERY.get());
        _ = std::thread::Builder::new().name("aqr-stats".into()).spawn(move || {
            loop {
                std::thread::park_timeout(every);
                if !s.write_meanwhile() {
                    break;
                }
            }
        });
    }
    s
}

impl Stats {
    /// Tells the outliers of `run` as it ends, and keeps it for the files.
    pub fn add(&self, run: Run) {
        eprint!("{}", outliers(&run));
        self.current.lock().unwrap().take();
        self.runs.lock().unwrap().push(json(&run, false));
    }

    /// The JSON of the runs so far and of the archive going on (where one is), as of `state`.
    fn document(&self, state: Status) -> String {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(c) = &*self.current.lock().unwrap_or_else(|e| e.into_inner()) {
            let run = Run {
                mode: c.mode,
                input: c.input.clone(),
                output: c.output.clone(),
                seconds: c.start.elapsed().as_secs_f64(),
                threads: c.threads,
                read: 0,
                written: 0,
                overhead: None,
                contents: Vec::new(),
                fallbacks: Vec::new(),
                hints: Vec::new(),
                trace: c.watch.trace(),
            };
            runs.push(json(&run, true));
        }
        let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        document(&runs, env!("AQR_VERSION"), &args, state)
    }

    /// Writes the files of what was sampled so far (where there is any), unless written for the
    /// last time already; whether they were not.
    fn write_meanwhile(&self) -> bool {
        let done = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        if *done {
            return false;
        }
        let any = !self.runs.lock().unwrap().is_empty() || self.current.lock().unwrap().is_some();
        if any {
            let data = self.document(Status::Live);
            // (a failure told as the files are written for the last time)
            _ = self.outputs.iter().try_for_each(|o| save(o, &data));
        }
        true
    }

    /// Writes the files asked for, of the runs so far (and the archive going on, where one is),
    /// for the last time, as of `state`; opens a page where `open`.
    pub fn write(&self, state: Status, open: bool) -> Result<(), String> {
        let mut done = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        if self.outputs.is_empty() || *done {
            return Ok(());
        }
        *done = true;
        let data = self.document(state);
        for o in &self.outputs {
            save(o, &data)?;
            eprintln!("stats written to {}", o.display());
            if open && is_html(o) {
                browse(o);
            }
        }
        Ok(())
    }
}

/// What `--stats` given alone (no input nor any other option) tells: nothing sampled, as nothing
/// ran.
const NOTHING: &str = "Nothing happened, which is just as it should be.";

/// `--stats` given alone, no input nor any other option: of `outputs`, each page written with no
/// data (where files of the JSON are opened; opened in the browser where `open`), each JSON of
/// [`NOTHING`] as its `message`; and that told on standard error where `tell` (bare `--stats`).
pub fn alone(tell: bool, outputs: &[PathBuf], open: bool) -> Result<(), String> {
    if tell {
        eprintln!("{NOTHING}");
    }
    for o in outputs {
        if is_json(o) {
            let mut json = String::from("{\"message\":");
            string(&mut json, NOTHING);
            json.push_str("}\n");
            write_whole(o, &json)?;
        } else {
            write_whole(o, PAGE)?;
        }
        eprintln!("stats written to {}", o.display());
        if open && is_html(o) {
            browse(o);
        }
    }
    Ok(())
}

/// Writes file `o` of `data` (the JSON), replacing it whole.
fn save(o: &Path, data: &str) -> Result<(), String> {
    write_whole(o, &if is_json(o) { data.to_owned() } else { page(data) })
}

/// Writes file `o` of `text`, replacing it whole (written aside, then renamed).
fn write_whole(o: &Path, text: &str) -> Result<(), String> {
    let aside = crate::part_of(o);
    let r = std::fs::write(&aside, text).and_then(|()| std::fs::rename(&aside, o));
    if r.is_err() {
        _ = std::fs::remove_file(&aside);
    }
    r.map_err(|e| format!("{}: {e}", o.display()))
}

/// The JSON of `runs` (each as JSON), made by aqr of version `version` run with `args`, as of
/// `state`.
fn document(runs: &[String], version: &str, args: &[String], state: Status) -> String {
    let mut o = String::from("{\"version\":1,\"aqr\":");
    string(&mut o, version);
    o.push_str(",\"args\":");
    array(&mut o, args, |o, a| string(o, a));
    o.push_str(",\"state\":");
    string(&mut o, state.name());
    _ = write!(o, ",\"runs\":[{}]}}", runs.join(","));
    o
}

fn is_json(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

fn is_html(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// Whether `p` is a file `--stats=` writes.
pub fn takes(p: &Path) -> bool {
    is_json(p) || is_html(p)
}

/// An archive made or decoded, and what was sampled meanwhile.
pub struct Run {
    pub mode: &'static str,
    pub input: String,
    pub output: String,
    pub seconds: f64,
    pub threads: usize,
    pub read: u64,
    pub written: u64,
    pub overhead: Option<u64>,
    pub contents: Vec<Content>,
    /// Compressing: the recompressions given up, and the applications kept, for the bound of
    /// `--application-bound`, and the recompressions given up for their heap
    /// and for a panic ([`aqr_compress::fallbacks`]).
    pub fallbacks: Vec<aqr_compress::Fallback>,
    /// Compressing: what came of the hints of the attributes ([`aqr_compress::Hints::report`]).
    pub hints: Vec<String>,
    pub trace: Trace,
}

/// A content of the archive.
#[derive(Debug, Clone, Default)]
pub struct Content {
    pub path: String,
    pub kind: &'static str,
    pub len: u64,
    pub archived: Option<f64>,
    /// `archived` by the class of the streams holding it.
    pub classes: Vec<aqr_compress::ClassBytes>,
    pub same_as: Option<usize>,
    pub modules: Vec<String>,
    /// What became of it where a rewriter of `--lossy` took it (`len` is then R's).
    pub lossy: Option<aqr_compress::lossy::Rewrite>,
}

/// The sampling of a run of `mode` from `input` to `output` by `threads`, until finished
/// ([`trace::record`]); the files written meanwhile tell it as it goes on.
pub fn record(
    stats: Option<&Stats>,
    mode: &'static str,
    input: String,
    output: String,
    threads: usize,
) -> Option<trace::Recording> {
    let (s, r) = (stats?, trace::record()?);
    let c = Current { mode, input, output, threads, start: Instant::now(), watch: r.watch() };
    *s.current.lock().unwrap() = Some(c);
    Some(r)
}

/// Of the contents decoded: the kind each starts like, and its bytes; nothing where `--stats`
/// was not asked for. Contents beyond those it was made for are taken as they come (of an
/// archive read as it is decoded).
pub struct Seen(Option<Mutex<Vec<Option<Kind>>>>);

/// The kind a content starts like, and its bytes.
type Kind = (&'static str, u64);

impl Seen {
    pub fn new(contents: usize, on: bool) -> Seen {
        Seen(on.then(|| Mutex::new(vec![None; contents])))
    }

    /// Content `c` decoded as `d` (the start of it, of `len` bytes in all).
    pub fn saw(&self, c: usize, d: &[u8], len: u64) {
        let Some(s) = &self.0 else { return };
        let mut s = s.lock().unwrap();
        if s.len() <= c {
            s.resize(c + 1, None);
        }
        s[c].get_or_insert_with(|| (aqr_compress::detect(d).map_or("-", |f| f.name()), len));
    }

    /// The contents, of their `paths`.
    pub fn contents(self, paths: Vec<String>) -> Vec<Content> {
        let seen = self.0.map(|s| s.into_inner().unwrap()).unwrap_or_default();
        seen.into_iter()
            .zip(paths)
            .map(|(s, path)| {
                let (kind, len) = s.unwrap_or(("-", 0));
                Content { path, kind, len, ..Content::default() }
            })
            .collect()
    }
}

// The outliers.

/// What a sample of a thread is.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Gone,
    Idle,
    /// Waiting, for the label (of the stack's top).
    Wait(u32),
    Busy,
}

struct View<'r> {
    run: &'r Run,
    t: &'r Trace,
    /// By sample, the seconds it stands for.
    dt: Vec<f64>,
}

impl<'r> View<'r> {
    fn new(run: &'r Run) -> View<'r> {
        let t = &run.trace;
        let s = &t.samples;
        let dt = (0..s.len())
            .map(|i| match s.get(i + 1) {
                Some(n) => n.at - s[i].at,
                None => t.interval.as_secs_f64().min((t.seconds - s[i].at).max(0.0)),
            })
            .collect();
        View { run, t, dt }
    }

    fn state(&self, stack: u32) -> State {
        if stack == DEAD {
            return State::Gone;
        }
        match self.t.stacks[stack as usize].last() {
            None => State::Idle,
            Some(&l) if self.t.labels[l as usize].1 => State::Wait(l),
            Some(_) => State::Busy,
        }
    }

    /// The labels of work of `stack`, outermost first.
    fn path(&self, stack: u32) -> String {
        let labels: Vec<&str> = self.t.stacks[stack as usize]
            .iter()
            .map(|&l| self.t.labels[l as usize])
            .filter(|l| !l.1)
            .map(|l| l.0)
            .collect();
        labels.join(" > ")
    }

    fn item(&self, i: u32) -> String {
        match self.run.contents.get(i as usize) {
            Some(c) => c.path.clone(),
            None => String::new(),
        }
    }

    /// The workers of the pool, by thread.
    fn workers(&self) -> Vec<bool> {
        self.t.threads.iter().map(|t| t.1).collect()
    }
}

/// The lines `--stats` tells of `run`.
fn outliers(run: &Run) -> String {
    let v = View::new(run);
    let t = &run.trace;
    let mut out = String::new();
    let workers = v.workers();
    // (the pool's places: a worker lending its place as it waits has a thread made for it)
    let w = match t.workers {
        0 => workers.iter().filter(|&&w| w).count().max(1),
        n => n,
    };
    let (mut busy_time, mut wait_time, mut total) = (0.0, HashMap::<u32, f64>::new(), 0.0);
    // the thread-seconds of the threads outside the pool (those of part modules and their tasks)
    let mut apart_time = 0.0;
    // the peak of the heap, and when
    let (mut peak, mut peak_at, mut rss) = (0i64, None, 0u64);
    // of the resident set: what of it was of files mapped then, and the most of the rest
    let (mut mapped, mut own) = (0u64, 0u64);
    // and of what is held outside it (the spill)
    let (mut outside, mut outside_at) = (0i64, None);
    for (i, s) in t.samples.iter().enumerate() {
        total += v.dt[i] * w as f64;
        for (k, &(stack, _)) in s.threads.iter().enumerate() {
            if !workers[k] {
                if v.state(stack) == State::Busy {
                    apart_time += v.dt[i];
                }
                continue;
            }
            match v.state(stack) {
                State::Busy => busy_time += v.dt[i],
                State::Wait(l) => *wait_time.entry(l).or_default() += v.dt[i],
                _ => {}
            }
        }
        if s.heap > peak {
            (peak, peak_at) = (s.heap, Some(i));
        }
        if s.rss > rss {
            (rss, mapped) = (s.rss, s.mapped);
        }
        own = own.max(s.rss.saturating_sub(s.mapped));
        let out: i64 = s.outside.iter().map(|b| b.1).sum();
        if out > outside {
            (outside, outside_at) = (out, Some(i));
        }
    }
    let holder = peak_at.and_then(|i| {
        let s = &t.samples[i];
        let &(l, n) = s.bytes.iter().max_by_key(|b| b.1)?;
        (n > 0).then(|| format!(", {} of it by {}", size(n as f64), t.labels[l as usize].0))
    });
    let spill = outside_at.map(|i| {
        let s = &t.samples[i];
        let mut by: Vec<(u32, i64)> = s.outside.clone();
        by.sort_by_key(|b| std::cmp::Reverse(b.1));
        let most: Vec<String> =
            by.iter().take(3).map(|&(l, n)| format!("{} by {}", size(n as f64), t.labels[l as usize].0)).collect();
        format!("; spill peak {} ({}) at {:.1} s", size(outside as f64), most.join(", "), s.at)
    });
    _ = writeln!(
        out,
        "stats: {:.2} s, {w} workers {} busy{}; heap peak {}{}{} at {:.1} s{}{}",
        run.seconds,
        percent(busy_time, total),
        match apart_time >= 0.5 {
            true => format!(
                "; {apart_time:.1} thread-seconds on threads outside the pool ({:.1} on average)",
                apart_time / run.seconds.max(1e-9)
            ),
            false => String::new(),
        },
        size(peak.max(0) as f64),
        match aqr_common::budget::global().limit() {
            u64::MAX => String::new(),
            b => format!(
                " ({} of the budget {}, {} taken of it at most)",
                percent(peak.max(0) as f64, b as f64),
                size(b as f64),
                size(t.samples.iter().map(|s| s.held).max().unwrap_or(0) as f64)
            ),
        },
        holder.unwrap_or_default(),
        peak_at.map_or(0.0, |i| t.samples[i].at),
        match (rss, mapped) {
            (0, _) => String::new(),
            (_, 0) => format!(", resident peak {}", size(rss as f64)),
            _ => format!(
                ", resident peak {} ({} of it of files mapped; the rest {} at most)",
                size(rss as f64),
                size(mapped as f64),
                size(own as f64)
            ),
        },
        spill.unwrap_or_default()
    );
    let mut said = 0;
    let mut say = |out: &mut String, line: String| {
        said += 1;
        _ = writeln!(out, "  {line}");
    };

    // few threads busy, of the pool or not (the tasks of part modules run outside it): a stretch
    // of a quarter of the pool's places' worth of threads busy at most (one of a few)
    if w >= 2 {
        let narrow = (w / 4).max(1);
        let long = (0.05 * run.seconds).max(0.5);
        let mut stretches: Vec<(usize, usize)> = Vec::new();
        let mut from = None;
        let busy = |s: &trace::Sample| s.threads.iter().filter(|&&(st, _)| v.state(st) == State::Busy).count();
        for (i, s) in t.samples.iter().enumerate() {
            match (busy(s) <= narrow, from) {
                (true, None) => from = Some(i),
                (false, Some(f)) => {
                    stretches.push((f, i));
                    from = None;
                }
                _ => {}
            }
        }
        if let Some(f) = from {
            stretches.push((f, t.samples.len()));
        }
        let seconds = |&(a, b): &(usize, usize)| v.dt[a..b].iter().sum::<f64>();
        let mut stretches: Vec<_> = stretches.into_iter().filter(|r| seconds(r) >= long).collect();
        stretches.sort_by(|a, b| seconds(b).total_cmp(&seconds(a)));
        for r in stretches.iter().take(5) {
            // what ran then, the longest
            let mut what: HashMap<(String, u32), f64> = HashMap::new();
            let mut busy_sum = 0.0;
            for i in r.0..r.1 {
                let s = &t.samples[i];
                for &(st, item) in &s.threads {
                    if v.state(st) == State::Busy {
                        *what.entry((v.path(st), item)).or_default() += v.dt[i];
                        busy_sum += v.dt[i];
                    }
                }
            }
            let secs = seconds(r);
            let ran = match what.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                Some(((path, item), _)) => {
                    let of = if item == NO_ITEM { String::new() } else { format!(" of {}", v.item(item)) };
                    format!("mostly {path}{of}")
                }
                None => "nothing".into(),
            };
            let end = t.samples.get(r.1).map_or(t.seconds, |s| s.at);
            say(
                &mut out,
                format!(
                    "{:.1}–{:.1} s ({secs:.1} s): {:.1} threads busy (the pool has {w} workers), {ran}",
                    t.samples[r.0].at,
                    end,
                    busy_sum / secs.max(1e-9)
                ),
            );
        }
    }

    // files that took long by themselves: worked on (by any thread) a fifth of the time at least
    // (and half a second); by item, the seconds it was worked on and its thread-seconds
    let mut items: HashMap<u32, (f64, f64)> = HashMap::new();
    let mut of_sample = Vec::new();
    for (i, s) in t.samples.iter().enumerate() {
        of_sample.clear();
        for &(st, item) in &s.threads {
            if item != NO_ITEM && v.state(st) == State::Busy {
                items.entry(item).or_default().1 += v.dt[i];
                of_sample.push(item);
            }
        }
        of_sample.sort_unstable();
        of_sample.dedup();
        of_sample.iter().for_each(|it| items.get_mut(it).unwrap().0 += v.dt[i]);
    }
    let mut long: Vec<_> = items.iter().filter(|(_, e)| e.0 >= (0.2 * run.seconds).max(0.5) && e.1 >= 0.5).collect();
    long.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
    for &(&item, &(worked, busy)) in long.iter().take(3) {
        let c = run.contents.get(item as usize);
        say(
            &mut out,
            format!(
                "{} ({}, {}): worked on for {worked:.1} s, {busy:.1} thread-seconds ({:.1} threads on average)",
                v.item(item),
                c.map_or("-", |c| c.kind),
                size(c.map_or(0, |c| c.len) as f64),
                busy / worked.max(1e-9)
            ),
        );
    }

    // the workers waiting much for something
    let mut waits: Vec<_> = wait_time.into_iter().filter(|&(_, s)| s >= 0.15 * total && s >= 0.5).collect();
    waits.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (l, s) in waits {
        say(&mut out, format!("workers waiting for {} {} of the time", t.labels[l as usize].0, percent(s, total)));
    }

    // the kinds: slow for their bytes, or barely compressed
    let mut kinds: HashMap<&str, (u64, f64, f64)> = HashMap::new();
    for c in run.contents.iter().filter(|c| c.same_as.is_none()) {
        let k = kinds.entry(c.kind).or_default();
        k.0 += c.len;
        k.1 += c.archived.unwrap_or(0.0);
    }
    for (&item, e) in &items {
        if let Some(c) = run.contents.get(item as usize) {
            kinds.entry(c.kind).or_default().2 += e.1;
        }
    }
    let bytes: u64 = kinds.values().map(|k| k.0).sum();
    let time: f64 = kinds.values().map(|k| k.2).sum();
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by(|a, b| b.1.2.total_cmp(&a.1.2));
    for (kind, (len, archived, secs)) in kinds {
        let (share, of_time) = (len as f64 / bytes.max(1) as f64, secs / time.max(1e-9));
        if of_time >= 0.1 && of_time >= 2.0 * share && secs >= 1.0 {
            say(
                &mut out,
                format!(
                    "{kind}: {} of the bytes took {} of the time ({:.1} MB/s a thread)",
                    percent(share, 1.0),
                    percent(of_time, 1.0),
                    len as f64 / 1e6 / secs.max(1e-9)
                ),
            );
        }
        if run.mode == "compress" && share >= 0.05 && archived >= 0.98 * len as f64 && len >= 1 << 20 {
            say(
                &mut out,
                format!(
                    "{kind}: {} of the bytes, compressed hardly at all ({} -> {})",
                    percent(share, 1.0),
                    size(len as f64),
                    size(archived)
                ),
            );
        }
    }
    // the applications over the bound of --application-bound: their recompressions given up
    // (and the recompressions given up for their heap, and those that panicked)
    type Tally<'a> = std::collections::BTreeMap<(&'a str, bool, bool, bool, Option<&'a str>), (u64, u64, u64)>;
    let mut by_module = Tally::default();
    for f in &run.fallbacks {
        let key = (f.module, f.kept, f.heap, f.work, f.panicked.then_some(&f.message[..]));
        let e = by_module.entry(key).or_default();
        (e.0, e.1, e.2) = (e.0 + 1, e.1 + f.bytes, e.2.max(f.needed));
    }
    for ((module, kept, heap, work, message), (n, bytes, most)) in by_module {
        if work {
            say(
                &mut out,
                format!(
                    "{module}: {n} recompressions given up for their formula work ({} of data kept as they are, up to {} of work)",
                    size(bytes as f64),
                    size(most as f64)
                ),
            );
            continue;
        }
        if let Some(message) = message {
            say(
                &mut out,
                format!(
                    "{module}: {n} recompressions panicked ({} of data kept as they are): {message}",
                    size(bytes as f64)
                ),
            );
            continue;
        }
        if heap {
            say(
                &mut out,
                format!(
                    "{module}: {n} recompressions given up for their heap ({} of data, {} held as they did, of {} each)",
                    size(bytes as f64),
                    size(most as f64),
                    size(aqr_common::budget::attempt_limit() as f64)
                ),
            );
            continue;
        }
        let what = if kept { "applications kept over the bound" } else { "recompressions not used for the bound" };
        say(
            &mut out,
            format!(
                "{module}: {n} {what} ({} of data, up to {} needed, minimal bound)",
                size(bytes as f64),
                aqr_compress::bound_text(most)
            ),
        );
    }
    // the files rewritten by --lossy, by format, and those it took but kept as they are
    for line in lossy_lines(&run.contents, true) {
        say(&mut out, line);
    }
    // what came of the hints of the attributes (docs/hints-design.md §4)
    for h in &run.hints {
        say(&mut out, format!("attributes: {h}"));
    }
    if said == 0 {
        out += "  nothing stands out\n";
    }
    out
}

/// What `--lossy` did of `contents`: of each format, the files archived as others (and how
/// their bytes changed as files) and, where `kept`, those turned down; and those whose check
/// failed, each.
pub fn lossy_lines(contents: &[Content], kept: bool) -> Vec<String> {
    use aqr_compress::lossy::Rewrite;
    use std::collections::BTreeMap;
    // (of each format: files, bytes as they were and as they are; of each format and reason: files)
    let mut made: BTreeMap<&str, (u64, u64, u64)> = BTreeMap::new();
    let mut turned: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    let mut out = Vec::new();
    for c in contents.iter().filter(|c| c.same_as.is_none()) {
        match &c.lossy {
            Some(Rewrite::Made { format, mark, len }) => {
                let e = made.entry(format.name()).or_default();
                (e.0, e.1, e.2) = (e.0 + 1, e.1 + mark.size, e.2 + len);
            }
            Some(Rewrite::Kept { format, reason, .. }) => *turned.entry((format.name(), reason)).or_default() += 1,
            Some(Rewrite::Failed { format, class, reason }) => out.push(format!(
                "{}: {} ({}) kept as it was, not found the same as rewritten: {reason}",
                c.path,
                format.name(),
                class.name()
            )),
            None => {}
        }
    }
    for (format, (n, was, is)) in made {
        out.push(format!(
            "lossy, {format}: {n} file{} archived as others read the same ({} -> {} as files)",
            if n == 1 { "" } else { "s" },
            size(was as f64),
            size(is as f64)
        ));
    }
    if kept {
        for ((format, reason), n) in turned {
            let (s, are) = if n == 1 { ("", "it is") } else { ("s", "they are") };
            out.push(format!("lossy, {format}: {n} file{s} kept as {are}: {reason}"));
        }
    }
    out
}

// The files.

/// `s` as a JSON string, `<` escaped (for a page to hold it in a script).
fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '<' => out.push_str("\\u003c"),
            c if (c as u32) < 0x20 => _ = write!(out, "\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `x` as a JSON number (none for what is not finite).
fn number(out: &mut String, x: f64) {
    if x.is_finite() {
        _ = write!(out, "{}", (x * 1e6).round() / 1e6);
    } else {
        out.push_str("null");
    }
}

/// The items of `xs` as a JSON array, each written by `f`.
fn array<T>(out: &mut String, xs: impl IntoIterator<Item = T>, mut f: impl FnMut(&mut String, T)) {
    out.push('[');
    for (i, x) in xs.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        f(out, x);
    }
    out.push(']');
}

/// The JSON of `run`, `partial` where not done.
fn json(run: &Run, partial: bool) -> String {
    let mut o = String::new();
    o += "{\"mode\":";
    string(&mut o, run.mode);
    if partial {
        o += ",\"partial\":true";
    }
    o += ",\"input\":";
    string(&mut o, &run.input);
    o += ",\"output\":";
    string(&mut o, &run.output);
    _ = write!(o, ",\"seconds\":");
    number(&mut o, run.seconds);
    match aqr_common::budget::global().limit() {
        u64::MAX => o += ",\"budget\":null",
        b => _ = write!(o, ",\"budget\":{b}"),
    }
    _ = write!(o, ",\"threads\":{},\"read\":{},\"written\":{},\"overhead\":", run.threads, run.read, run.written);
    match run.overhead {
        Some(n) => _ = write!(o, "{n}"),
        None => o += "null",
    }
    o += ",\"contents\":";
    array(&mut o, &run.contents, |o, c| {
        *o += "{\"path\":";
        string(o, &c.path);
        *o += ",\"kind\":";
        string(o, c.kind);
        _ = write!(o, ",\"len\":{}", c.len);
        if let Some(a) = c.archived {
            *o += ",\"archived\":";
            number(o, a);
        }
        if !c.classes.is_empty() {
            *o += ",\"classes\":";
            array(o, &c.classes, |o, b| {
                *o += "{\"class\":";
                string(o, &b.class);
                *o += ",\"archived\":";
                number(o, b.archived);
                o.push('}');
            });
        }
        if let Some(s) = c.same_as {
            _ = write!(o, ",\"same_as\":{s}");
        }
        if !c.modules.is_empty() {
            *o += ",\"modules\":";
            array(o, &c.modules, |o, m| string(o, m));
        }
        if let Some(l) = &c.lossy {
            use aqr_compress::lossy::Rewrite;
            let (outcome, format) = match l {
                Rewrite::Made { format, .. } => ("made", format),
                Rewrite::Kept { format, .. } => ("kept", format),
                Rewrite::Failed { format, .. } => ("failed", format),
            };
            *o += ",\"lossy\":{\"outcome\":";
            string(o, outcome);
            *o += ",\"format\":";
            string(o, format.name());
            match l {
                Rewrite::Made { mark, .. } => {
                    *o += ",\"classes\":";
                    array(o, &mark.classes, |o, c| string(o, c));
                    _ = write!(o, ",\"size\":{}", mark.size);
                }
                Rewrite::Kept { class, reason, .. } | Rewrite::Failed { class, reason, .. } => {
                    *o += ",\"class\":";
                    string(o, class.name());
                    *o += ",\"reason\":";
                    string(o, reason);
                }
            }
            o.push('}');
        }
        o.push('}');
    });
    if run.mode == "compress" {
        o += ",\"hints\":";
        array(&mut o, &run.hints, |o, h| string(o, h));
        o += ",\"fallbacks\":";
        array(&mut o, &run.fallbacks, |o, f| {
            *o += "{\"module\":";
            string(o, f.module);
            _ = write!(
                o,
                ",\"needed\":{},\"bytes\":{},\"kept\":{},\"heap\":{},\"panicked\":{},\"work\":{}",
                f.needed, f.bytes, f.kept, f.heap, f.panicked, f.work
            );
            if f.panicked {
                *o += ",\"message\":";
                string(o, &f.message);
            }
            o.push('}');
        });
    }
    let t = &run.trace;
    o += ",\"trace\":{\"interval\":";
    number(&mut o, t.interval.as_secs_f64());
    _ = write!(o, ",\"workers\":{},\"labels\":", t.workers);
    array(&mut o, &t.labels, |o, &(name, wait)| {
        o.push('[');
        string(o, name);
        _ = write!(o, ",{wait}]");
    });
    o += ",\"stacks\":";
    array(&mut o, &t.stacks, |o, s| array(o, s, |o, l| _ = write!(o, "{l}")));
    o += ",\"threads\":";
    array(&mut o, &t.threads, |o, (name, worker)| {
        o.push('[');
        string(o, name);
        _ = write!(o, ",{worker}]");
    });
    let id = |x: u32| if x == DEAD || x == NO_ITEM { -1 } else { x as i64 };
    o += ",\"at\":";
    array(&mut o, &t.samples, |o, s| number(o, s.at));
    o += ",\"heap\":";
    array(&mut o, &t.samples, |o, s| _ = write!(o, "{}", s.heap.max(0)));
    o += ",\"rss\":";
    array(&mut o, &t.samples, |o, s| _ = write!(o, "{}", s.rss));
    o += ",\"mapped\":";
    array(&mut o, &t.samples, |o, s| _ = write!(o, "{}", s.mapped));
    o += ",\"held\":";
    array(&mut o, &t.samples, |o, s| _ = write!(o, "{}", s.held));
    o += ",\"reserved\":";
    array(&mut o, &t.samples, |o, s| _ = write!(o, "{}", s.reserved));
    o += ",\"samples\":";
    array(&mut o, &t.samples, |o, s| {
        array(o, s.threads.iter().flat_map(|&(st, it)| [id(st), id(it)]), |o, x| _ = write!(o, "{x}"))
    });
    o += ",\"bytes\":";
    array(&mut o, &t.samples, |o, s| {
        array(o, s.bytes.iter().flat_map(|&(l, n)| [l as i64, n]), |o, x| _ = write!(o, "{x}"))
    });
    o += ",\"outside\":";
    array(&mut o, &t.samples, |o, s| {
        array(o, s.outside.iter().flat_map(|&(l, n)| [l as i64, n]), |o, x| _ = write!(o, "{x}"))
    });
    o += "}}";
    o
}

/// The page of the data, its place for it holding none (`null`).
const PAGE: &str = include_str!("stats.html");

/// The page of `data` (the JSON).
fn page(data: &str) -> String {
    const HOLE: &str = "/*DATA*/null";
    assert!(PAGE.contains(HOLE), "the page has a place for the data");
    PAGE.replacen(HOLE, data, 1)
}

/// Opens page `p` in the browser, not waiting for it.
fn browse(p: &Path) {
    let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
    // (not as a verbatim path on Windows, which the shell does not take)
    let p = match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) => PathBuf::from(s),
        None => p,
    };
    let tool = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_vendor = "apple") {
        "open"
    } else {
        "xdg-open"
    };
    let opened = std::process::Command::new(tool)
        .arg(&p)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(e) = opened {
        eprintln!("{} not opened: {e}", p.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The JSON tells the version of aqr, the arguments it was run with and its state, before
    /// the runs.
    #[test]
    fn document_tells_version_args_and_state() {
        let args = ["-c".to_string(), "-9".into(), r#"C:\a "b""#.into()];
        let d = document(&["{}".to_string(), "{}".into()], "0.0.20261106", &args, Status::Interrupted);
        assert_eq!(
            d,
            r#"{"version":1,"aqr":"0.0.20261106","args":["-c","-9","C:\\a \"b\""],"state":"interrupted","runs":[{},{}]}"#
        );
    }

    /// A run of 4 workers, one busy with a file for 10 s while the others wait.
    fn synthetic(mode: &'static str) -> Run {
        let samples = (0..=10)
            .map(|i| trace::Sample {
                at: i as f64,
                heap: 1000 * (i as i64 + 1),
                rss: 4096 * (i as u64 + 1),
                mapped: 1024,
                reserved: 1,
                held: 7,
                threads: vec![(1, 0), (2, NO_ITEM), (2, NO_ITEM), (DEAD, NO_ITEM)],
                bytes: vec![(0, 500)],
                outside: vec![(0, 300), (1, 100)],
            })
            .collect();
        let trace = Trace {
            interval: Duration::from_secs(1),
            seconds: 11.0,
            labels: vec![("recompress", false), ("pool", true)],
            stacks: vec![vec![], vec![0], vec![1]],
            threads: vec![("a".into(), true), ("b".into(), true), ("c".into(), true), ("d".into(), true)],
            samples,
            workers: 4,
        };
        let content = |path: &str, kind, len, archived| Content {
            path: path.into(),
            kind,
            len,
            archived: Some(archived),
            ..Content::default()
        };
        Run {
            mode,
            input: "in".into(),
            output: "out\"<".into(),
            seconds: 11.0,
            threads: 4,
            read: 1,
            written: 2,
            overhead: Some(3),
            contents: vec![
                content("big.png", "png", 10 << 20, (10 << 20) as f64),
                content("t.txt", "text", 90 << 20, 1e6),
            ],
            fallbacks: ["a", "b", "c", "d"]
                .into_iter()
                .enumerate()
                .map(|(i, module)| aqr_compress::Fallback {
                    module,
                    needed: 1 << 20,
                    bytes: 1000,
                    kept: i == 0,
                    heap: i == 2,
                    panicked: i == 3,
                    work: false,
                    message: if i == 3 { "boom".into() } else { String::new() },
                })
                .collect(),
            hints: vec!["x.bin: aqr-format=png turned it down".into()],
            trace,
        }
    }

    /// What stands out of a run: its summary, the narrow stretch, the long file, the waiting
    /// workers, the kind barely compressed or slow, and each kind of fallback.
    #[test]
    fn outliers_tell_what_stands_out() {
        let text = outliers(&synthetic("compress"));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("stats: 11.00 s, 4 workers "), "{text}");
        assert!(lines[0].contains("heap peak"), "{text}");
        assert!(lines[0].contains("by recompress"), "{text}");
        assert!(lines[0].contains("resident peak"), "{text}");
        assert!(lines[0].contains("spill peak"), "{text}");
        assert!(text.contains("threads busy (the pool has 4 workers), mostly recompress of big.png"), "{text}");
        assert!(text.contains("big.png (png,"), "{text}");
        assert!(text.contains("worked on for"), "{text}");
        assert!(text.contains("workers waiting for pool"), "{text}");
        assert!(text.contains("png: 10.0% of the bytes took"), "{text}");
        assert!(text.contains("png: 10.0% of the bytes, compressed hardly at all"), "{text}");
        assert!(text.contains("a: 1 applications kept over the bound"), "{text}");
        assert!(text.contains("b: 1 recompressions not used for the bound"), "{text}");
        assert!(text.contains("c: 1 recompressions given up for their heap"), "{text}");
        assert!(text.contains("d: 1 recompressions panicked"), "{text}");
        assert!(text.contains(": boom"), "{text}");
        assert!(!text.contains("nothing stands out"));
        // decompressing does not tell what compressed hardly
        assert!(!outliers(&synthetic("decompress")).contains("hardly"));
    }

    /// With nothing sampled, nothing stands out.
    #[test]
    fn outliers_of_an_empty_run() {
        let run = Run {
            mode: "test",
            input: String::new(),
            output: String::new(),
            seconds: 0.1,
            threads: 1,
            read: 0,
            written: 0,
            overhead: None,
            contents: Vec::new(),
            fallbacks: Vec::new(),
            hints: Vec::new(),
            trace: Trace::default(),
        };
        let text = outliers(&run);
        assert!(text.starts_with("stats: 0.10 s, 1 workers "), "{text}");
        assert!(text.ends_with("  nothing stands out\n"), "{text}");
    }

    /// The JSON of a run parses, with the fields of what was sampled, and tells a partial one.
    #[test]
    fn json_of_a_run_parses() {
        let run = synthetic("compress");
        let v: serde_json::Value = serde_json::from_str(&json(&run, false)).unwrap();
        assert_eq!(v["mode"], "compress");
        assert_eq!(v["output"], "out\"<");
        assert_eq!(v["overhead"], 3);
        assert!(v.get("partial").is_none());
        assert_eq!(v["contents"][0]["path"], "big.png");
        assert_eq!(v["contents"][1]["archived"], 1e6);
        assert_eq!(v["fallbacks"][3]["message"], "boom");
        assert_eq!(v["fallbacks"][3]["panicked"], true);
        assert!(v["fallbacks"][0].get("message").is_none());
        assert_eq!(v["trace"]["workers"], 4);
        assert_eq!(v["trace"]["samples"][0], serde_json::json!([1, 0, 2, -1, 2, -1, -1, -1]));
        assert_eq!(v["trace"]["heap"][1], 2000);
        assert_eq!(v["trace"]["outside"][0], serde_json::json!([0, 300, 1, 100]));
        // other modes tell no fallbacks, a partial run says so, a non-finite time is null
        let mut run = synthetic("test");
        run.seconds = f64::NAN;
        let v: serde_json::Value = serde_json::from_str(&json(&run, true)).unwrap();
        assert_eq!(v["partial"], true);
        assert!(v["seconds"].is_null());
        assert!(v.get("fallbacks").is_none());
    }

    /// The files written as it runs: nothing before any run, then the runs so far as `live`, and
    /// no more once written for the last time.
    #[test]
    fn write_meanwhile_writes_what_was_sampled() {
        let d = std::env::temp_dir().join(format!("aqr-stats-unit-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (j, h) = (d.join("a.json"), d.join("a.html"));
        let s = Stats {
            outputs: vec![j.clone(), h.clone()],
            runs: Mutex::default(),
            current: Mutex::default(),
            writing: Mutex::new(false),
        };
        assert!(s.write_meanwhile());
        assert!(!j.exists(), "nothing to write yet");
        s.runs.lock().unwrap().push(json(&synthetic("compress"), false));
        assert!(s.write_meanwhile());
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&j).unwrap()).unwrap();
        assert_eq!(v["state"], "live");
        assert_eq!(v["runs"][0]["mode"], "compress");
        let page = std::fs::read_to_string(&h).unwrap();
        assert!(page.contains("\"state\":\"live\""));
        s.write(Status::Finished, false).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&j).unwrap()).unwrap();
        assert_eq!(v["state"], "finished");
        assert!(!s.write_meanwhile(), "written for the last time");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
