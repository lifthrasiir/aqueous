//! What an archive being made shows on standard error: on a terminal a bar of how far it is,
//! and where asked, above it the log of the files, a batch at a time as they are written.
//!
//! The bar overlays the three phases, each of which is never ahead of the one before: the probe
//! (`-`, files looked at), the analysis (`=`, bytes recompressed) and the compression (`#`, bytes
//! compressed and verified). Below it, the file recompressed the longest, where that is long,
//! and how far it is where its recompressors tell.
//!
//! An archive being decoded has a bar of two ([`Decoding`]): the decompression (`=`, bytes of
//! the data blocks as they are in the archive) and the evaluation (`#`, bytes of the leaves'
//! outputs: the files), and below it the file evaluated the longest, where that is long.
//!
//! Before the probe, the files listed ([`Listing`]): a bar of no end known, and how many.
//!
//! An archive written again, nothing compressed again (`--convert`), has a bar of the bytes
//! written ([`Copying`]); one converted from another format, the bar of decoding as it is
//! unpacked, then that of an archive being made of [`Contents`] of its own.
//!
//! Driven by a frontend ([`crate::ipc`]), all tell it the same as `progress` events instead of
//! drawing the bar.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aqr_archive::{Reached, Step};
use aqr_compress::{Event, Report};

use serde_json::{Value, json};

use crate::{Gathered, ipc, percent, plural, size};

/// Columns that the bar's lines take at most (no more than a terminal has, mostly).
const WIDTH: usize = 79;

/// Cells of the bar.
const CELLS: usize = 32;

/// A file recompressed this long is shown below the bar.
const SLOW: Duration = Duration::from_secs(2);

pub struct View<'g> {
    g: &'g dyn Contents,
    /// Whether the bar is drawn (standard error a terminal), and the files logged.
    bar: bool,
    log: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    probe: (u64, u64),
    analysis: (u64, u64),
    compression: (u64, u64),
    /// The contents being recompressed, since when, and the bytes reached of each.
    working: HashMap<usize, Instant>,
    reached: HashMap<usize, u64>,
    /// Lines of the bar drawn last.
    drawn: usize,
    /// The solid blocks, sets and contents kept raw logged so far.
    logged: (usize, usize, usize),
}

impl<'g> View<'g> {
    pub fn new(g: &'g dyn Contents, bar: bool, log: bool) -> View<'g> {
        View { g, bar, log, state: Mutex::default() }
    }

    pub fn tell(&self, e: Event) {
        let mut s = self.state.lock().unwrap();
        match e {
            Event::Probe { done, total } => s.probe = (done, total),
            Event::Analysis { done, total } => s.analysis = (done, total),
            Event::Compression { done, total } => s.compression = (done, total),
            Event::Started(c) => _ = s.working.entry(c).or_insert_with(Instant::now),
            Event::Ended(c) => {
                s.working.remove(&c);
                s.reached.remove(&c);
            }
            Event::Reached { content, done } => _ = s.reached.insert(content, done),
            Event::Written { contents, report } => {
                let lines = if self.log { self.log(contents, report, &mut s.logged) } else { Vec::new() };
                self.draw(&mut s, &lines);
            }
            _ => {}
        }
    }

    /// Draws the bar again (for the time a file has taken).
    pub fn tick(&self) {
        let mut s = self.state.lock().unwrap();
        self.draw(&mut s, &[]);
    }

    /// Writes `lines` of the log, then the bar in place of the one drawn last (or tells the
    /// frontend how far it is).
    fn draw(&self, s: &mut State, lines: &[String]) {
        if ipc::get().is_some() {
            ipc::tell(self.progress(s));
        }
        let mut out = std::io::stderr().lock();
        if !self.bar {
            lines.iter().for_each(|l| _ = writeln!(out, "{l}"));
            return;
        }
        let bar = bar(s, self.slowest(s));
        paint(&mut out, s.drawn, lines.iter().chain(&bar));
        s.drawn = bar.len();
    }

    /// The lines of the log of `contents`, written as of `r`, and the solid blocks, sets and
    /// contents kept raw that `r` has past those `logged`.
    fn log(&self, contents: &[usize], r: &Report, logged: &mut (usize, usize, usize)) -> Vec<String> {
        let path = |c: usize| crate::term::name(&self.g.path(c)).into_owned();
        let (solid, sets, raw) = *logged;
        let mut solid_of: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, s) in r.solid.iter().enumerate().skip(solid) {
            s.contents.iter().for_each(|&c| solid_of.entry(c).or_default().push(i + 1));
        }
        let mut set_of = HashMap::new();
        for (i, s) in r.sets.iter().enumerate().skip(sets) {
            s.iter().for_each(|&c| _ = set_of.insert(c, i + 1));
        }
        let mut lines = Vec::new();
        for &c in contents {
            let f = &r.files[c];
            let len = f.len as f64;
            let what = match f.same_as {
                Some(s) => format!("same as {}", path(s)),
                // (as the archive appended to holds it already)
                None if f.imported => format!("imported, {} -> {}", size(len), size(f.archived)),
                None => {
                    let modules: Vec<String> = f.modules.iter().map(|m| m.to_string()).collect();
                    let mut what = format!(
                        "{}, {}, {} -> {} ({})",
                        f.format.unwrap_or("-"),
                        if modules.is_empty() { "kept as it is".into() } else { modules.join(" ") },
                        size(len),
                        size(f.archived),
                        percent(f.archived, len)
                    );
                    if let Some(s) = set_of.get(&c) {
                        what += &format!(", set #{s}");
                    }
                    if let Some(ids) = solid_of.get(&c) {
                        let ids: Vec<String> = ids.iter().map(|i| format!("#{i}")).collect();
                        what += &format!(", solid {}", ids.join(" "));
                    }
                    what
                }
            };
            lines.push(format!("{}: {what}", path(c)));
        }
        for (i, s) in r.solid.iter().enumerate().skip(solid) {
            let files: Vec<String> = s.contents.iter().map(|&c| path(c)).collect();
            lines.push(format!(
                "solid #{}: {} ({}), {} -> {} ({}), {} files: {}",
                i + 1,
                s.class,
                s.kind,
                size(s.len as f64),
                size(s.archived as f64),
                percent(s.archived as f64, s.len as f64),
                files.len(),
                files.join(" ")
            ));
        }
        for (i, s) in r.sets.iter().enumerate().skip(sets) {
            let files: Vec<String> = s.iter().map(|&c| path(c)).collect();
            lines.push(format!("set #{}: {} files coded against each other: {}", i + 1, files.len(), files.join(" ")));
        }
        for &c in &r.unverified[raw..] {
            lines.push(format!("{}: kept as it is, its formula not giving it back", path(c)));
        }
        *logged = (r.solid.len(), r.sets.len(), r.unverified.len());
        lines
    }

    /// How far it is, as the frontend is told.
    fn progress(&self, s: &State) -> Value {
        let file = s.working.iter().min_by_key(|(_, t)| **t).map(|(&c, since)| {
            let mut f = json!({
                "path": self.g.path(c),
                "len": self.g.len(c),
                "seconds": since.elapsed().as_secs_f64(),
            });
            if let Some(&n) = s.reached.get(&c) {
                f["done"] = n.into();
            }
            f
        });
        json!({
            "event": "progress",
            "probe": [s.probe.0, s.probe.1],
            "analysis": [s.analysis.0, s.analysis.1],
            "compression": [s.compression.0, s.compression.1],
            "file": file,
        })
    }

    /// The file recompressed the longest, how long and how far it is, where it is [`SLOW`].
    fn slowest(&self, s: &State) -> Option<String> {
        let (&c, since) = s.working.iter().min_by_key(|(_, t)| **t)?;
        let t = since.elapsed();
        let (path, len) = (crate::term::name(&self.g.path(c)).into_owned(), self.g.len(c));
        let far = match s.reached.get(&c) {
            Some(&n) if len > 0 => format!(", {}%", (100 * n / len).min(99)),
            _ => String::new(),
        };
        (t >= SLOW).then(|| format!("{path}, {}{far}", aqr_l10n::duration(t.as_secs() as f64, 0)))
    }
}

/// Whether standard error, a terminal, takes the escape sequences that the bar is drawn with:
/// on Windows, a console once it is told to (Windows 10 on), or a pseudo-terminal such as
/// mintty's (not a console).
pub fn takes_escapes() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, SetConsoleMode,
        };
        // SAFETY: a handle of the process's own, and a mode written to a local.
        unsafe {
            let h = GetStdHandle(STD_ERROR_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(h, &mut mode) == 0 {
                return true;
            }
            mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
                || SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
        }
    }
    #[cfg(not(windows))]
    true
}

/// The contents of an archive being made, as [`View`] tells of them: each by its path and bytes.
pub trait Contents: Sync {
    fn path(&self, c: usize) -> String;
    fn len(&self, c: usize) -> u64;
}

impl Contents for Gathered {
    fn path(&self, c: usize) -> String {
        self.contents[c].0.display().to_string()
    }

    fn len(&self, c: usize) -> u64 {
        self.contents[c].2
    }
}

/// What an archive being written again shows on standard error (`--convert` of an Aqueous
/// archive, nothing compressed again): on a terminal, a bar of the bytes written of those it is
/// to have, about. Driven by a frontend, the same as `progress` events (`written`).
pub struct Copying {
    bar: bool,
    total: u64,
    done: AtomicU64,
    drawn: Mutex<usize>,
}

impl Copying {
    pub fn new(bar: bool, total: u64) -> Copying {
        Copying { bar, total, done: AtomicU64::new(0), drawn: Mutex::new(0) }
    }

    /// `n` bytes more written.
    pub fn wrote(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
}

impl Ticking for Copying {
    fn shows(&self) -> bool {
        self.bar || ipc::get().is_some()
    }

    fn tick(&self) {
        let done = self.done.load(Ordering::Relaxed).min(self.total);
        if ipc::get().is_some() {
            ipc::tell(json!({"event": "progress", "written": [done, self.total]}));
        }
        if !self.bar {
            return;
        }
        let x = share((done, self.total));
        let line = fit(&format!("[{}] {}% of {} written", cells(&[('#', x)]), pc(x), size(self.total as f64)), WIDTH);
        let mut drawn = self.drawn.lock().unwrap();
        paint(&mut std::io::stderr().lock(), *drawn, &[line]);
        *drawn = 1;
    }
}

/// What an archive being decoded shows on standard error: on a terminal, a bar of how far it is.
pub struct Decoding {
    bar: bool,
    /// By leaf, what it is shown as where it takes long: the files of it.
    names: Vec<String>,
    state: Mutex<Decoded>,
}

#[derive(Default)]
struct Decoded {
    /// How far it is (the most told of each).
    reached: Option<Reached>,
    /// The leaves being evaluated, since when.
    working: HashMap<usize, Instant>,
    /// Lines of the bar drawn last.
    drawn: usize,
}

impl Decoding {
    pub fn new(bar: bool, names: Vec<String>) -> Decoding {
        Decoding { bar, names, state: Mutex::default() }
    }

    /// Leaf `i` for people: its name, or its number.
    fn leaf(&self, i: usize) -> String {
        match self.names.get(i) {
            Some(n) if !n.is_empty() => crate::term::name(n).into_owned(),
            _ => format!("leaf #{}", i + 1),
        }
    }

    pub fn tell(&self, step: Step) {
        let mut s = self.state.lock().unwrap();
        match step {
            Step::Reached(r) => {
                // (told from several threads, not always in order)
                let most = |a: (u64, u64), b: (u64, u64)| (a.0.max(b.0), b.1);
                s.reached = Some(match s.reached {
                    Some(o) => Reached {
                        decompressed: most(o.decompressed, r.decompressed),
                        evaluated: most(o.evaluated, r.evaluated),
                    },
                    None => r,
                });
            }
            Step::Started(i) => _ = s.working.insert(i, Instant::now()),
            Step::Ended(i) => _ = s.working.remove(&i),
        }
    }
}

impl Ticking for Decoding {
    fn shows(&self) -> bool {
        self.bar || ipc::get().is_some()
    }

    /// Draws the bar again, in place of the one drawn last (none until anything is told), and
    /// below it the leaf evaluated the longest, where that is [`SLOW`] (or tells the frontend
    /// how far it is).
    fn tick(&self) {
        let mut s = self.state.lock().unwrap();
        let Some(r) = s.reached else { return };
        if ipc::get().is_some() {
            let file = s
                .working
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(&i, since)| json!({"path": self.leaf(i), "seconds": since.elapsed().as_secs_f64()}));
            ipc::tell(json!({
                "event": "progress",
                "decompressed": [r.decompressed.0, r.decompressed.1],
                "evaluated": [r.evaluated.0, r.evaluated.1],
                "file": file,
            }));
        }
        if !self.bar {
            return;
        }
        // (the totals known from the start: none, nothing to do)
        let share = |(done, total)| if total == 0 { 1.0 } else { share((done, total)) };
        let (d, e) = (share(r.decompressed), share(r.evaluated));
        let what = format!("{}% of {}, {}% decompressed", pc(e), size(r.evaluated.1 as f64), pc(d));
        let mut lines = vec![fit(&format!("[{}] {what}", cells(&[('=', d), ('#', e)])), WIDTH)];
        if let Some((&i, since)) = s.working.iter().min_by_key(|(_, t)| **t)
            && since.elapsed() >= SLOW
        {
            lines.push(format!(
                "  {}",
                fit(
                    &format!("{}, {}", self.leaf(i), aqr_l10n::duration(since.elapsed().as_secs() as f64, 0)),
                    WIDTH - 2
                )
            ));
        }
        paint(&mut std::io::stderr().lock(), s.drawn, &lines);
        s.drawn = lines.len();
    }
}

/// What the files being listed for an archive show on standard error, before any are probed:
/// on a terminal, as the directories are walked, a bar of no end known (a stretch of it going
/// to and fro), the files found so far, and below it the directory being read where it takes
/// long; then as the files are read ([`crate::meta::stat`]), a bar of how many, and their
/// bytes. Driven by a frontend, the same as `progress` events (`listed`, `read`, `dir`). The
/// bar is cleared once done.
pub struct Listing {
    bar: bool,
    /// The files found, those read, and their bytes (with their forks').
    files: AtomicU64,
    read: AtomicU64,
    bytes: AtomicU64,
    state: Mutex<Listed>,
    /// Whether the listing is to stop ([`Listing::cancel`]).
    cancelled: std::sync::atomic::AtomicBool,
}

struct Listed {
    since: Instant,
    /// The directory being read, since when.
    dir: Option<(PathBuf, Instant)>,
    /// Whether all the directories are walked.
    walked: bool,
    /// Lines of the bar drawn last.
    drawn: usize,
    done: bool,
}

impl Listing {
    pub fn new(bar: bool) -> Listing {
        let state = Mutex::new(Listed { since: Instant::now(), dir: None, walked: false, drawn: 0, done: false });
        let n = || AtomicU64::new(0);
        Listing { bar, files: n(), read: n(), bytes: n(), state, cancelled: Default::default() }
    }

    /// The listing is to stop: what is listing gives up as it sees it.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// How far it is: the files found, the bytes of those read, and whether all the
    /// directories are walked (the bytes still growing after).
    pub fn counts(&self) -> (u64, u64, bool) {
        let walked = self.state.lock().unwrap().walked;
        (self.files.load(Ordering::Relaxed), self.bytes.load(Ordering::Relaxed), walked)
    }

    /// A file found.
    pub fn found(&self) {
        self.files.fetch_add(1, Ordering::Relaxed);
    }

    /// A file read, of `len` bytes.
    pub fn read(&self, len: u64) {
        self.read.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(len, Ordering::Relaxed);
    }

    /// Bytes found of no file of their own (forks).
    pub fn bytes(&self, len: u64) {
        self.bytes.fetch_add(len, Ordering::Relaxed);
    }

    /// Directory `dir` being read.
    pub fn dir(&self, dir: &Path) {
        self.state.lock().unwrap().dir = Some((dir.to_owned(), Instant::now()));
    }

    /// All the directories walked: the files being read.
    pub fn walked(&self) {
        let mut s = self.state.lock().unwrap();
        (s.dir, s.walked) = (None, true);
    }

    /// Done: the bar drawn no more, and cleared.
    pub fn finish(&self) {
        let mut s = self.state.lock().unwrap();
        s.done = true;
        if s.drawn > 0 {
            let mut out = std::io::stderr().lock();
            _ = write!(out, "\x1b[{}F\x1b[J", s.drawn);
            _ = out.flush();
            s.drawn = 0;
        }
    }
}

impl Ticking for Listing {
    fn shows(&self) -> bool {
        self.bar || ipc::get().is_some()
    }

    fn tick(&self) {
        let mut s = self.state.lock().unwrap();
        if s.done {
            return;
        }
        let load = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let (files, read, bytes) = (load(&self.files), load(&self.read), load(&self.bytes));
        let dir = s.dir.as_ref().filter(|(_, t)| t.elapsed() >= SLOW);
        if ipc::get().is_some() {
            let dir = dir.map(|(d, t)| json!({"path": d.display().to_string(), "seconds": t.elapsed().as_secs_f64()}));
            let read = s.walked.then_some(read);
            ipc::tell(json!({"event": "progress", "listed": [files, bytes], "read": read, "dir": dir}));
        }
        if !self.bar {
            return;
        }
        let ending = plural(files);
        let (b, what) = if s.walked {
            let b = cells(&[('-', share((read, files)))]);
            (b, format!("listing {files} file{ending}: {read} read, {}", size(bytes as f64)))
        } else {
            // (a stretch of a quarter of the bar, there and back every 4 s)
            const RUN: usize = CELLS / 4;
            let t = s.since.elapsed().as_millis() as usize * 2 * (CELLS - RUN) / 4000;
            let at = match t % (2 * (CELLS - RUN)) {
                t if t <= CELLS - RUN => t,
                t => 2 * (CELLS - RUN) - t,
            };
            let b = (0..CELLS).map(|i| if (at..at + RUN).contains(&i) { '-' } else { ' ' }).collect();
            (b, format!("listing {files} file{ending}"))
        };
        let mut lines = vec![fit(&format!("[{b}] {what}"), WIDTH)];
        if let Some((d, t)) = dir {
            lines.push(format!(
                "  {}",
                fit(
                    &format!(
                        "{}, {}",
                        crate::term::name(&d.display().to_string()),
                        aqr_l10n::duration(t.elapsed().as_secs() as f64, 0)
                    ),
                    WIDTH - 2
                )
            ));
        }
        paint(&mut std::io::stderr().lock(), s.drawn, &lines);
        s.drawn = lines.len();
    }
}

/// Writes `lines` to `out` in place of the `drawn` lines written last (cleared first), at once.
fn paint<'l>(out: &mut impl Write, drawn: usize, lines: impl IntoIterator<Item = &'l String>) {
    let mut text = String::new();
    if drawn > 0 {
        // (to the start of the bar's first line, and all after it cleared)
        text += &format!("\x1b[{drawn}F\x1b[J");
    }
    lines.into_iter().for_each(|l| text += &format!("{l}\n"));
    _ = out.write_all(text.as_bytes());
    _ = out.flush();
}

/// What has a bar drawn again now and then, as long as it is at work.
pub trait Ticking: Sync {
    /// Whether how far it is is shown: the bar drawn, or the frontend told.
    fn shows(&self) -> bool;
    fn tick(&self);
}

impl Ticking for View<'_> {
    fn shows(&self) -> bool {
        self.bar || ipc::get().is_some()
    }

    fn tick(&self) {
        self.tick()
    }
}

/// The share `done` is of `total` (none of nothing), at most all.
fn share((done, total): (u64, u64)) -> f64 {
    if total == 0 { 0.0 } else { (done as f64 / total as f64).min(1.0) }
}

/// A share as a percentage, 100% only where it is all.
fn pc(x: f64) -> f64 {
    (100.0 * x).floor()
}

/// The cells of a bar of `phases` overlaid, each a character and its share: each phase shown as
/// far as it or any after it is, those after it over it.
fn cells(phases: &[(char, f64)]) -> String {
    let cells = |x: f64| ((x * CELLS as f64).floor() as usize).min(CELLS);
    let ends: Vec<usize> =
        (0..phases.len()).map(|i| cells(phases[i..].iter().map(|p| p.1).fold(0.0, f64::max))).collect();
    (0..CELLS).map(|i| (0..phases.len()).rev().find(|&k| i < ends[k]).map_or(' ', |k| phases[k].0)).collect()
}

/// The lines of the bar of `s`, and the file taking long, if any.
fn bar(s: &State, slow: Option<String>) -> Vec<String> {
    let (p, a, c) = (share(s.probe), share(s.analysis), share(s.compression));
    // (nothing to look at once a batch is begun, as for a file alone: the probe done)
    let p = if s.probe.1 == 0 && (s.analysis.1 > 0 || s.compression.1 > 0) { 1.0 } else { p };
    let b = cells(&[('-', p), ('=', a), ('#', c)]);
    let what = if p < 1.0 {
        format!("probing {}/{} files", s.probe.0, s.probe.1)
    } else {
        format!("{}% of {}, {}% analyzed", pc(c), size(s.compression.1.max(s.analysis.1) as f64), pc(a))
    };
    let mut lines = vec![fit(&format!("[{b}] {what}"), WIDTH)];
    if let Some(slow) = slow {
        lines.push(format!("  {}", fit(&slow, WIDTH - 2)));
    }
    lines
}

/// `s` cut to `width` columns from its start (the end of a path telling it most), as a
/// terminal shows it (East Asian characters two columns wide, about).
fn fit(s: &str, width: usize) -> String {
    let cols = |c: char| if ('\u{1100}'..='\u{ffdc}').contains(&c) || c >= '\u{20000}' { 2 } else { 1 };
    if s.chars().map(cols).sum::<usize>() <= width {
        return s.into();
    }
    let mut w = 1;
    let mut tail: Vec<char> = s
        .chars()
        .rev()
        .take_while(|&c| {
            w += cols(c);
            w <= width
        })
        .collect();
    tail.push('…');
    tail.into_iter().rev().collect()
}
