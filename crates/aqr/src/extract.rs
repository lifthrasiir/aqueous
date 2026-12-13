//! Extracting a tree of entries into a directory ([`Extractor`]), whether the tree is an
//! archive's own or one read of an archive of another format (aqr-unpack): the entries told as
//! they are known, a batch at a time, and the contents of their files as they are decoded.
//!
//! The directories, the files (empty, or hard links to the first of their link group), FIFOs and
//! devices are made as their entries are told; the contents of the files and their forks are
//! written as they are decoded (on any thread); then, once all is told ([`Extractor::finish`]),
//! the links (but those reaching out of the directory, without `--links all`: [`Links`]), the
//! metadata of all but the directories, and that of the directories, the deepest first (spec,
//! "Extraction").
//!
//! Names are taken as the file system extracted into could take them ([`Folding`], [`fold`]):
//! an entry of a name taken as an earlier one's of its directory is a conflict, told and not
//! made (nor what is under it); and a link whose target goes through a name that file systems
//! may take as a link of the tree or not (`a` of link `A`) is told and not made, as where it
//! leads is not known.
//!
//! The entries at the top of the tree go where [`Place`] tells: into a directory of the
//! archive's own, into a directory as it is (the current one: as `tar`, `unzip` and 7-Zip
//! extract), or, with `--auto-dir` ([`Place::Auto`]), a single entry at the top as it is beside
//! the archive where nothing is there of its name, else into a directory of the archive's own.
//! As a tree read as it is decoded is not known whole, that is decided by the entries first
//! told; where another entry at the top comes later, what was made of the first one is moved
//! into the archive's directory.
//!
//! Where some paths of the archive are selected ([`Selection`]), only those entries and what is
//! under them are made: in place, as the whole archive would have them ([`Place::Into`]: the
//! directories on the way made plainly, without their metadata, and the directory extracted
//! into made only where something goes there), or at a path of their own, renamed. The links
//! under a path renamed are made only where they lead within it (a link renamed itself is made
//! as it is), and no metadata of the root is applied.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, RwLock};

use aqr_archive::{EntryNode, Extra, Tree, name_bytes};

use crate::meta::{self, Kind};
use crate::names::{self, Names};
use crate::pattern::{self, Exclude, Pattern};
use crate::{create, fold, stats};

/// Whether output `path` is to be written over where it is there: `None` not, the output
/// skipped (the frontend answering so; [`crate::output`]).
pub type Ask<'a> = dyn Fn(&Path) -> Result<Option<bool>, String> + Sync + 'a;

/// Where the entries at the top of a tree are extracted ([module](self)).
#[derive(Clone, Copy)]
pub enum Place<'a> {
    /// Into a directory of the archive's own: made, or there already where forced (asked
    /// before); the root's metadata its.
    Own(&'a Path),
    /// Into a directory as it is, beside what is there: made where it is not (the root's
    /// metadata its then). The current one where empty. Where something there would be
    /// replaced (but where forced), the ask, where given, is asked of the directory once:
    /// written over, or the output skipped; else (or where it fails) an error.
    Into(&'a Path, Option<&'a Ask<'a>>),
    /// A single entry at the top into `base` as it is, where nothing is there of its name or that
    /// is `own`'s; else into `own`, a directory of the archive's own. `ask` is asked of what is
    /// there.
    Auto { base: &'a Path, own: &'a Path, ask: &'a Ask<'a> },
}

/// Paths of an archive's entries extracted alone ([module](self)): each a pattern ([`Pattern`]:
/// a path as it is, or one of wildcards matching any number of entries), and, of a path as it
/// is, where it goes where not in place; and what is left out (`-x`), with what is under it.
/// No path given, all of the archive but what is left out. None is under another as given.
#[derive(Clone, Default)]
pub struct Selection {
    pub paths: Vec<(Pattern, Option<PathBuf>)>,
    pub exclude: Exclude,
}

/// Of the entries of a tree ([`Selection::walk`]).
struct Walked {
    /// By entry: whether it is selected or under one selected, and not left out.
    picked: Vec<bool>,
    /// By entry: the path it is the first entry of (the first of those matching it), where it
    /// is one (not under another).
    roots: Vec<Option<usize>>,
    /// By path: whether an entry matches it.
    found: Vec<bool>,
}

impl Selection {
    /// Whether paths are given (else all is, but what is left out).
    pub fn given(&self) -> bool {
        !self.paths.is_empty()
    }

    /// The states of the paths at the root.
    fn starts(&self) -> Vec<pattern::State> {
        self.paths.iter().map(|p| p.0.start()).collect()
    }

    /// The paths whose metadata is enough to have what is selected (and what is under them, as
    /// [`aqr_archive::open_indexed_at`] reads it): those before the first wildcard of each;
    /// none where all is needed.
    pub fn prefixes(&self) -> Option<Vec<Vec<Vec<u8>>>> {
        let p: Vec<_> = self.paths.iter().map(|p| p.0.prefix()).collect();
        (self.given() && p.iter().all(|p| !p.is_empty())).then_some(p)
    }

    fn walk(&self, t: &Tree) -> Walked {
        let n = t.entries.len();
        let (mut inside, mut out) = (vec![false; n], vec![false; n]);
        let mut w = Walked { picked: vec![false; n], roots: vec![None; n], found: vec![false; self.paths.len()] };
        // (by directory, the states of the paths where one may match under it, and those of
        // what is left out where it is not)
        let mut ps: HashMap<usize, Vec<pattern::State>> = HashMap::new();
        let mut xs: HashMap<usize, pattern::States> = HashMap::new();
        let (p0, x0) = (self.starts(), self.exclude.start());
        for (i, e) in t.entries.iter().enumerate() {
            let dir = e.node == EntryNode::Dir;
            let up_inside = e.parent.is_some_and(|q| inside[q]);
            if let Some(from) = e.parent.map_or(Some(&p0), |q| ps.get(&q)) {
                let st: Vec<_> = self.paths.iter().zip(from).map(|(p, s)| p.0.step(s, &e.name)).collect();
                let mut first = None;
                for (k, (p, s)) in self.paths.iter().zip(&st).enumerate() {
                    if p.0.matched(s) {
                        w.found[k] = true;
                        first = first.or(Some(k));
                    }
                }
                if first.is_some() {
                    inside[i] = true;
                    w.roots[i] = first.filter(|_| !up_inside);
                }
                if dir && self.paths.iter().zip(&st).any(|(p, s)| p.0.deeper(s)) {
                    ps.insert(i, st);
                }
            }
            inside[i] |= up_inside;
            out[i] = e.parent.is_some_and(|q| out[q]);
            if !out[i] && !self.exclude.is_empty() {
                let (s, hit) = self.exclude.step(e.parent.map_or(&x0, |q| &xs[&q]), &e.name);
                out[i] = hit;
                if dir && !hit {
                    xs.insert(i, s);
                }
            }
            w.picked[i] = (!self.given() || inside[i]) && !out[i];
        }
        w
    }

    /// By path, the entries of `t` matching it (not under another entry matching a path).
    pub fn find(&self, t: &Tree) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new(); self.paths.len()];
        for (i, k) in self.walk(t).roots.into_iter().enumerate() {
            if let Some(k) = k {
                out[k].push(i);
            }
        }
        out
    }

    /// Path `k` for people.
    pub fn shown(&self, k: usize) -> String {
        let p = &self.paths[k].0;
        p.names().map_or_else(|| p.shown().to_owned(), |n| names::shown_path(&n))
    }

    /// Whether the entry of `names` (as they are, not encoded) is selected, or under a path
    /// selected (of index `of` alone, where given), and not left out.
    fn wants(&self, names: &[&[u8]], of: Option<usize>) -> bool {
        let names: Vec<Vec<u8>> = names.iter().map(|n| aqr_archive::name_from(n)).collect();
        let mut x = self.exclude.start();
        for n in &names {
            let (s, out) = self.exclude.step(&x, n);
            if out {
                return false;
            }
            x = s;
        }
        let picked = |p: &Pattern| {
            let mut s = p.start();
            for n in &names {
                s = p.step(&s, n);
                if p.matched(&s) {
                    return true;
                }
                if s.is_empty() {
                    break;
                }
            }
            false
        };
        let mut paths = self.paths.iter().enumerate().filter(|(k, _)| of.is_none_or(|o| o == *k));
        !self.given() || paths.any(|(_, p)| picked(&p.0))
    }

    /// The selection (of path `of` alone, where given) as aqr-unpack has it.
    pub fn unpacking(&self, of: Option<usize>) -> aqr_unpack::Select {
        let sel = std::sync::Arc::new(self.clone());
        aqr_unpack::Select::by(move |names| sel.wants(names, of))
    }

    /// An error of the first path that nothing in `t` matches, where one is not: told why by
    /// `left_out` (what was told of the entries of a path left out of the tree, or nothing), or
    /// not there.
    pub fn check(&self, t: &Tree, left_out: &dyn Fn(usize) -> Vec<String>) -> Result<(), String> {
        let w = self.walk(t);
        let mut roots = vec![0; self.paths.len()];
        w.roots.iter().flatten().for_each(|&k| roots[k] += 1);
        self.renamed_once(&roots)?;
        let Some(k) = w.found.iter().position(|f| !f) else { return Ok(()) };
        match &left_out(k)[..] {
            [] if self.paths[k].0.is_path() => Err(format!("{}: not in the archive", self.shown(k))),
            [] => Err(format!("{}: nothing in the archive matches it", self.shown(k))),
            [why] => Err(why.clone()),
            [why, more @ ..] => Err(format!("{why} (and {} more under {})", more.len(), self.shown(k))),
        }
    }

    /// An error of the first path renamed that more than one entry matches (by path, how many
    /// do, `found`): of names normalized alike ([`pattern::key`]).
    pub fn renamed_once(&self, found: &[usize]) -> Result<(), String> {
        match self.paths.iter().zip(found).position(|(p, &n)| p.1.is_some() && n > 1) {
            Some(k) => {
                Err(format!("{}: {} entries of names normalized alike, --rename takes one", self.shown(k), found[k]))
            }
            None => Ok(()),
        }
    }

    /// By entry of `t`, whether it is selected or under one selected, and not left out.
    pub fn picked(&self, t: &Tree) -> Vec<bool> {
        self.walk(t).picked
    }

    /// The contents of `t` (of `n` at least) of the entries selected and those under them,
    /// their forks too, but those left out: by content, whether it is.
    pub fn contents(&self, t: &Tree, n: usize) -> Vec<bool> {
        let picked = self.picked(t);
        let mut out = vec![false; n];
        for (i, e) in t.entries.iter().enumerate() {
            if !picked[i] {
                continue;
            }
            let file = if let EntryNode::File(c) = e.node { Some(c) } else { None };
            for c in file.into_iter().chain(e.extra.forks.iter().map(|f| f.1)) {
                *grow(&mut out, c) = true;
            }
        }
        out
    }
}

/// What of an entry is made, where some paths are selected.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pick {
    /// Not: neither on the way to a path selected, nor under one; or left out.
    Out,
    /// No path selected: as the whole archive has it.
    All,
    /// Not, but on the way to paths selected that are renamed only.
    Via,
    /// A directory on the way to a path selected in place: made plainly.
    Above,
    /// Path `k` selected, or an entry under it.
    Root(usize),
    Under(usize),
}

/// Which links are made (`--links`): those whose targets stay in the directory extracted into
/// (the default; spec, "Extraction"), or all of them as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Links {
    #[default]
    Inside,
    All,
}

impl Links {
    pub fn parse(s: &str) -> Result<Links, String> {
        match s {
            "inside" => Ok(Links::Inside),
            "all" => Ok(Links::All),
            _ => Err(format!("--links takes inside or all: {s}")),
        }
    }
}

/// Extracts the entries told into a directory ([module](self)).
pub struct Extractor<'a> {
    place: Place<'a>,
    /// The paths selected, where not all.
    sel: Option<Selection>,
    /// Whether what is there is written over (decided as the output is, with [`Place::Auto`]).
    force: AtomicBool,
    /// Whether the output was skipped as asked ([`Place::Auto`]): the error then not one.
    skipped: AtomicBool,
    /// Which links are made.
    links: Links,
    /// What a directory taken away with `-f` must not hold (as canonical paths): the current
    /// directory and the archives read ([`Extractor::keeping`]).
    keep: Vec<PathBuf>,
    ap: &'a meta::Applier,
    seen: &'a stats::Seen,
    /// The names as this system writes them ([`names`]).
    names: std::sync::Arc<Names>,
    s: RwLock<State>,
    /// The forks of links, written once the links are: the entry, the fork's index, the data.
    later: Mutex<Vec<(usize, usize, Vec<u8>)>>,
    /// By content: its bytes, once written.
    written: Mutex<Vec<Option<u64>>>,
    /// The files written and their bytes.
    files: AtomicUsize,
    bytes: AtomicU64,
    /// Whether it was stopped ([`Extractor::stop`]): no content written any more.
    stopped: AtomicBool,
    /// The entries not made as this system does not take their paths ([`PROBED`]).
    refused: AtomicUsize,
}

/// What was extracted ([`Extractor::finish`]): the files written and their bytes, and the
/// directory (or single entry) extracted; none where the output was skipped as asked.
pub type Extracted = Option<(usize, u64, PathBuf)>;

#[derive(Default)]
struct State {
    /// By entry: its path, and what it was made as (its node's kind) where it was.
    paths: Vec<PathBuf>,
    made: Vec<Option<Kind>>,
    /// By entry: the file it is a hard link to (the first of its link group).
    linked: Vec<Option<usize>>,
    /// By entry: the content of the file it was told as.
    content: Vec<Option<usize>>,
    /// By entry: of a file made as its content is written (on the thread writing it, which
    /// applies its metadata then too: one file opened once or twice, and not on one thread),
    /// its metadata; and whether that was done. Files of forks (written as their own contents
    /// are) and of link groups (others linked to them as they are told) are made as they are
    /// told instead, and their metadata applied at the end.
    soon: Vec<Option<Extra>>,
    applied: Vec<AtomicBool>,
    /// By content: the files it is written to (not hard links), and how many files are of it.
    files: Vec<(Vec<usize>, usize)>,
    /// By content: the forks of it.
    forks: Vec<Vec<Fork>>,
    /// By link group: its files.
    groups: HashMap<i128, Vec<usize>>,
    /// Whether the root's forks are known.
    root: bool,
    /// The directory that the entries at the top go into (`None`: not decided yet), and whether
    /// it is the archive's own (made by it, given its metadata and forks).
    top: Option<PathBuf>,
    ours: bool,
    /// Of [`Place::Auto`], the single entry at the top extracted as it is beside the archive.
    single: Option<usize>,
    /// By entry, what of it is made ([`Pick`]; `None`: not told yet); of the directories on the
    /// way to paths selected, the states of the paths; of those made, the states of what is
    /// left out.
    picks: Vec<Option<Pick>>,
    via: HashMap<usize, Vec<pattern::State>>,
    xs: HashMap<usize, pattern::States>,
    /// The directories on the way to paths selected not made yet, as nothing under them was.
    deferred: std::collections::HashSet<usize>,
    /// Whether the directory extracted into was made where something was to go there (where
    /// paths are selected, as it is made only then).
    top_made: bool,
    /// How the file system extracted into takes names as one (decided as the first entries are
    /// made), and the entries of each directory by the key of their names so taken.
    folding: Option<(Folding, bool)>,
    taken: HashMap<(Option<usize>, std::ffi::OsString), usize>,
    /// By entry, where it is not made as its name is one that the file system takes as an
    /// earlier entry's of its directory: that entry (`Some`), or `None` where it is not made as
    /// this system does not take its path, or one above it is not made (spec, "Extraction").
    clashed: Vec<Option<Option<usize>>>,
    /// Where the file system has short names, the entries of each directory by their short
    /// names, where their names may be ones ([`short_key`]); and the first entry of each
    /// directory whose name is none (and so takes a short name made, `~` and digits:
    /// [`made_short`]).
    taken_short: HashMap<(Option<usize>, Vec<u8>), usize>,
    long_named: HashMap<Option<usize>, usize>,
}

/// A fork of a content: the entry (`None`: the root), the fork's index and name, and the kind
/// of the entry.
type Fork = (Option<usize>, usize, Vec<u8>, Kind);

/// What `node` is made as.
fn kind_of(node: &EntryNode) -> Kind {
    match node {
        EntryNode::Dir => Kind::Dir,
        EntryNode::File(_) => Kind::File,
        EntryNode::Link(_) => Kind::Link,
        _ => Kind::Special,
    }
}

/// Paths of fewer bytes are taken by every system (the least `PATH_MAX`, macOS's, is 1024 with
/// the NUL); of an entry, one of as many or more is probed before it is made, and where the
/// system does not take it, the entry is left out and told ([`Extractor::refused`]): a name too
/// long is shortened ([`names`]), a path too long is so (spec, "Extraction").
const PROBED: usize = 1000;

fn err(p: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", p.display())
}

impl<'a> Extractor<'a> {
    /// An extractor to `place`, what is there written over where `force`, the links of `links`
    /// made; of the paths of `sel` alone where given (into [`Place::Into`] alone).
    pub fn new(
        place: Place<'a>,
        force: bool,
        links: Links,
        ap: &'a meta::Applier,
        seen: &'a stats::Seen,
        sel: Option<Selection>,
        opts: &names::Opts,
    ) -> Result<Self, String> {
        let given = sel.as_ref().is_some_and(Selection::given);
        let (top, ours) = match place {
            // (made as something goes there)
            Place::Into(dir, _) if given => (Some(dir.to_owned()), false),
            _ if given => return Err("paths selected of an archive extracted, not into a directory".into()),
            Place::Own(out) => {
                own_dir(out, force)?;
                (Some(out.to_owned()), true)
            }
            Place::Into(dir, _) if dir.as_os_str().is_empty() || dir.is_dir() => (Some(dir.to_owned()), false),
            Place::Into(dir, _) => {
                fs::create_dir_all(dir).map_err(|e| err(dir, e))?;
                (Some(dir.to_owned()), true)
            }
            Place::Auto { .. } => (None, false),
        };
        // (of where the entries go, or beside it: decided before any name is mapped)
        let folding = Folding::of(match place {
            Place::Own(d) | Place::Into(d, _) | Place::Auto { base: d, .. } => d,
        });
        Ok(Extractor {
            place,
            sel,
            force: AtomicBool::new(force),
            skipped: AtomicBool::new(false),
            links,
            keep: std::env::current_dir().and_then(fs::canonicalize).into_iter().collect(),
            ap,
            seen,
            names: std::sync::Arc::new(Names::new(opts, folding.0 == Folding::Exact)),
            s: RwLock::new(State { top, ours, folding: Some(folding), ..State::default() }),
            later: Mutex::default(),
            written: Mutex::default(),
            files: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            refused: AtomicUsize::new(0),
        })
    }

    /// Has nothing taken away with `-f` that holds `archive` (being read).
    pub fn keeping(mut self, archive: &Path) -> Self {
        self.keep.extend(fs::canonicalize(archive));
        self
    }

    /// With `-f`, takes away what is at `path` ([`clear`]).
    fn clear(&self, top: Option<&Path>, path: &Path) -> Result<(), String> {
        clear(self.force.load(Relaxed), &self.keep, top, path)
    }

    /// Makes entries `new` of `t` (new ones, or ones told before and changed since: made again),
    /// each after its parent. Not to be called while a content is written.
    pub fn entries(&self, t: &Tree, new: &[usize]) -> Result<(), String> {
        let mut s = self.s.write().unwrap();
        let s = &mut *s;
        let n = t.entries.len();
        s.paths.resize(n, PathBuf::new());
        s.made.resize(n, None);
        s.linked.resize(n, None);
        s.content.resize(n, None);
        s.soon.resize(n, None);
        s.applied.resize_with(n, AtomicBool::default);
        s.picks.resize(n, None);
        self.names.decide(t);
        if let Some(&i) = new.iter().find(|&&i| self.names.fails(&self.names.name(&t.entries[i].name))) {
            let shown = names::escaped(name_bytes(&t.entries[i].name).0);
            return Err(format!("{shown}: not a name this system takes as it is (--bad-names fail)"));
        }
        // (where paths are selected or some left out, the entries made of those told)
        let picked: Vec<usize>;
        let new = match &self.sel {
            None => new,
            Some(sel) => {
                for &i in new {
                    if s.picks[i].is_none() {
                        s.picks[i] = Some(pick(sel, s, t, i));
                    }
                }
                picked = new.iter().copied().filter(|&i| !matches!(s.picks[i], Some(Pick::Out | Pick::Via))).collect();
                &picked[..]
            }
        };
        self.place(s, t, new)?;
        if s.top.is_none() {
            return Ok(());
        }
        if !s.root && s.ours {
            s.root = true;
            let apart =
                self.ap.forks_apart(s.top.as_deref().unwrap(), Kind::Dir, t.root.forks.iter().map(|f| &f.0[..]));
            for (k, f) in t.root.forks.iter().enumerate().filter(|&(k, _)| apart[k]) {
                grow(&mut s.forks, f.1).push((None, k, f.0.clone(), Kind::Dir));
            }
        }
        let top = s.top.clone().unwrap();
        let mut force = self.force.load(Relaxed);
        // the entries of names the file system takes as an earlier one's, not made (nor what is
        // under them)
        let (folding, short) = *s.folding.get_or_insert_with(|| Folding::of(&top));
        s.clashed.resize(n, None);
        for &i in new {
            let e = &t.entries[i];
            if s.clashed[i].is_some() {
                continue;
            }
            if e.parent.is_some_and(|p| s.clashed[p].is_some()) {
                s.clashed[i] = Some(None);
                continue;
            }
            let renamed =
                matches!((s.picks[i], &self.sel), (Some(Pick::Root(k)), Some(sel)) if sel.paths[k].1.is_some());
            if renamed {
                continue;
            }
            let os = self.names.name(&e.name).os;
            let j = *s.taken.entry((e.parent, folding.key(&os))).or_insert(i);
            if j != i {
                s.clashed[i] = Some(Some(j));
            }
            // (of short names too: FAT on Windows takes a name as another's short name, by the
            // best fit of the OEM code page, `pÀq` as `paq`; and FAT and NTFS take a short name
            // made, `LONGFI~1.TXT`, as the long name's)
            if short && s.clashed[i].is_none() {
                match short_key(&os) {
                    Some(k) => {
                        let long = s.long_named.get(&e.parent).copied().filter(|&j| j != i && made_short(&k));
                        let j = long.unwrap_or_else(|| *s.taken_short.entry((e.parent, k)).or_insert(i));
                        if j != i {
                            s.clashed[i] = Some(Some(j));
                        }
                    }
                    None => {
                        s.long_named.entry(e.parent).or_insert(i);
                    }
                }
            }
        }
        // the link groups of the files told, consistent where all their files are of a content
        let mut touched = Vec::new();
        for &i in new {
            let e = &t.entries[i];
            if s.clashed[i].is_some() {
                continue;
            }
            if let (Some(g), EntryNode::File(_)) = (e.extra.link_group, &e.node) {
                let files = s.groups.entry(g).or_default();
                if !files.contains(&i) {
                    files.push(i);
                }
                touched.push(i);
            }
        }
        for i in touched {
            let files = &s.groups[&t.entries[i].extra.link_group.unwrap()];
            let first = files[0];
            if first != i && files.iter().all(|&j| t.entries[j].node == t.entries[first].node) {
                s.linked[i] = Some(first);
            }
        }
        // (the directories on the way to paths selected made as something under them is: a
        // pattern may match nothing there)
        for &i in new {
            if s.picks[i] == Some(Pick::Above) && s.made[i].is_none() {
                s.deferred.insert(i);
                continue;
            }
            let mut up = Vec::new();
            let mut p = t.entries[i].parent;
            while let Some(q) = p.filter(|q| s.deferred.remove(q)) {
                up.push(q);
                p = t.entries[q].parent;
            }
            for q in up.into_iter().rev().chain([i]) {
                self.make(s, t, q, &top, &mut force)?;
            }
        }
        Ok(())
    }

    /// Makes entry `i` of `t` (of [`Extractor::entries`]), the entries at the top going into
    /// `top`; `force` set where what is there is to be written over.
    fn make(&self, s: &mut State, t: &Tree, i: usize, top: &Path, force: &mut bool) -> Result<(), String> {
        let e = &t.entries[i];
        let kind = kind_of(&e.node);
        // (under a directory not made, as its path is not taken)
        if s.clashed[i].is_none() && e.parent.is_some_and(|p| s.clashed[p].is_some()) {
            s.clashed[i] = Some(None);
        }
        match s.clashed[i] {
            Some(Some(j)) if s.paths[i].as_os_str().is_empty() => {
                // (told once: its path kept to tell it once)
                let parent = e.parent.map_or(top, |p| s.paths[p].as_path());
                let path = parent.join(self.names.name(&e.name).os);
                let what = if e.node == EntryNode::Dir { "nor what is under it " } else { "" };
                self.ap.tell(
                    &path,
                    &format!(
                        "not extracted, {what}as this file system may take its name as that of {}",
                        s.paths[j].display()
                    ),
                );
                s.paths[i] = path;
                return Ok(());
            }
            Some(_) => return Ok(()),
            None => {}
        }
        if s.paths[i].as_os_str().is_empty() {
            match (s.picks[i], &self.sel) {
                (Some(Pick::Root(k)), Some(sel)) if sel.paths[k].1.is_some() => {
                    let to = sel.paths[k].1.clone().unwrap();
                    if let Some(p) = to.parent().filter(|p| !p.as_os_str().is_empty()) {
                        fs::create_dir_all(p).map_err(|x| err(p, x))?;
                    }
                    s.paths[i] = to;
                }
                _ => {
                    if e.parent.is_none() && self.sel.as_ref().is_some_and(Selection::given) && !s.top_made {
                        if !top.as_os_str().is_empty() {
                            fs::create_dir_all(top).map_err(|x| err(top, x))?;
                        }
                        s.top_made = true;
                    }
                    let parent = e.parent.map_or(top, |p| s.paths[p].as_path());
                    s.paths[i] = parent.join(self.fs_name(parent, &e.name));
                }
            }
        }
        let path = s.paths[i].clone();
        // (a path this system does not take, too long: not made, nor what is under it; told)
        if path.as_os_str().len() >= PROBED
            && let Err(x) = fs::symlink_metadata(&path)
            && x.kind() == std::io::ErrorKind::InvalidFilename
        {
            let what = if kind == Kind::Dir { ", nor what is under it" } else { "" };
            self.ap.tell(&path, &format!("not extracted{what}: a path this system does not take ({x})"));
            self.refused.fetch_add(1, Relaxed);
            s.clashed[i] = Some(None);
            return Ok(());
        }
        // (of what is there, the directory asked of once: written over, or skipped)
        if let Place::Into(dir, Some(ask)) = self.place
            && !*force
            && s.made[i].is_none()
            && fs::symlink_metadata(&path).is_ok_and(|m| !(m.is_dir() && kind == Kind::Dir))
        {
            match ask(dir) {
                Ok(Some(true)) => {
                    *force = true;
                    self.force.store(true, Relaxed);
                }
                Ok(_) => return Err(self.skip()),
                Err(_) => return Err(format!("{} exists (-f to overwrite)", path.display())),
            }
        }
        // told again: a file of the content it had kept as it is (now in a link group)
        if let (Some(Kind::File), EntryNode::File(c)) = (s.made[i], &e.node)
            && s.content[i] == Some(*c)
        {
            return Ok(());
        }
        // else what was made of it undone (a directory kept as it is)
        if let Some(was) = s.made[i].take() {
            if let Some(c) = s.content[i].take() {
                let f = &mut s.files[c];
                f.0.retain(|&j| j != i);
                f.1 -= 1;
            }
            s.forks.iter_mut().for_each(|f| f.retain(|g| g.0 != Some(i)));
            match (was, kind) {
                (Kind::Dir, Kind::Dir) => {
                    s.made[i] = Some(Kind::Dir);
                    return Ok(());
                }
                (Kind::Dir, _) | (_, Kind::Dir) => {
                    return Err(format!("{}: a directory and a file of one name", path.display()));
                }
                // (a file made as its content is written, not written yet: not there)
                _ => match fs::remove_file(&path) {
                    Err(x) if !(x.kind() == std::io::ErrorKind::NotFound && s.soon[i].is_some()) => {
                        return Err(err(&path, x));
                    }
                    _ => {}
                },
            }
            s.soon[i] = None;
            *s.applied[i].get_mut() = false;
        }
        match &e.node {
            // (into a directory there already, as it is)
            EntryNode::Dir => match fs::create_dir(&path) {
                Err(x) if x.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                        if !*force {
                            return Err(format!("{} exists (-f to overwrite)", path.display()));
                        }
                        replace_with_dir(&path)?;
                    }
                }
                Err(x) => return Err(err(&path, x)),
                Ok(()) => {}
            },
            EntryNode::File(c) => {
                grow(&mut s.files, *c).1 += 1;
                s.content[i] = Some(*c);
                match s.linked[i] {
                    Some(j) => {
                        self.clear(s.top.as_deref(), &path)?;
                        fs::hard_link(&s.paths[j], &path).map_err(|x| err(&path, x))?;
                        // (of a content written already: counted now)
                        if let Some(&Some(n)) = self.written.lock().unwrap().get(*c) {
                            self.files.fetch_add(1, Relaxed);
                            self.bytes.fetch_add(n, Relaxed);
                        }
                    }
                    None => {
                        if e.extra.link_group.is_none() && e.extra.forks.is_empty() {
                            s.soon[i] = Some(e.extra.clone());
                        } else {
                            self.clear(s.top.as_deref(), &path)?;
                            create(&path, *force)?;
                        }
                        s.files[*c].0.push(i);
                    }
                }
            }
            // (made once all else is)
            EntryNode::Link(_) => {}
            EntryNode::Fifo | EntryNode::Device { .. } => {
                self.clear(s.top.as_deref(), &path)?;
                if !self.ap.special(&path, &e.node)? {
                    return Ok(());
                }
            }
            EntryNode::Special(k) => {
                self.ap.tell(&path, &format!("a special entry (kind {k}), not created"));
                return Ok(());
            }
        }
        if s.linked[i].is_none() && s.picks[i] != Some(Pick::Above) {
            let apart = self.ap.forks_apart(&path, kind, e.extra.forks.iter().map(|f| &f.0[..]));
            for (k, f) in e.extra.forks.iter().enumerate().filter(|&(k, _)| apart[k]) {
                grow(&mut s.forks, f.1).push((Some(i), k, f.0.clone(), kind));
            }
        }
        // (a link made once all else is)
        s.made[i] = (kind != Kind::Link).then_some(kind);
        Ok(())
    }

    /// Of [`Place::Auto`], decides where the entries at the top go as entries are first told
    /// ([module](self)), and where an entry of `new` is at the top beside the single one
    /// extracted as it is, moves that into the archive's directory.
    fn place(&self, s: &mut State, t: &Tree, new: &[usize]) -> Result<(), String> {
        let Place::Auto { base, own, ask } = self.place else { return Ok(()) };
        let top = |i: &&usize| t.entries[**i].parent.is_none();
        match s.single {
            None if s.top.is_none() && !new.is_empty() => {
                // (-o, made where it is not)
                if !base.as_os_str().is_empty() {
                    fs::create_dir_all(base).map_err(|e| err(base, e))?;
                }
                let mut tops = new.iter().filter(top);
                if let (Some(&i), None) = (tops.next(), tops.next()) {
                    let name = &t.entries[i].name;
                    let at = base.join(self.fs_name(base, name));
                    // (of the archive's name: the archive's directory, asked of as it is)
                    let mine = own.file_name().is_some_and(|o| alike(&self.names.name(name).os, o));
                    let there = fs::symlink_metadata(&at).is_ok();
                    if !there || mine {
                        if there {
                            match ask(own)? {
                                Some(f) => self.force.store(f, Relaxed),
                                None => return Err(self.skip()),
                            }
                        }
                        tell_output(&at);
                        s.paths[i] = at;
                        s.single = Some(i);
                        s.top = Some(base.to_owned());
                        return Ok(());
                    }
                }
                match self.own(s, own, ask)? {
                    true => Ok(()),
                    false => Err(self.skip()),
                }
            }
            Some(i) if new.iter().filter(top).any(|&j| j != i) => {
                let at = s.paths[i].clone();
                if !self.own(s, own, ask)? {
                    return Err(format!("{} exists, and {} was extracted already", own.display(), at.display()));
                }
                let to = own.join(at.file_name().unwrap());
                if s.made[i].is_some() {
                    fs::rename(&at, &to).map_err(|x| err(&to, x))?;
                }
                // (every path so far is of the single entry: in `base`)
                for p in s.paths.iter_mut().filter(|p| !p.as_os_str().is_empty()) {
                    *p = own.join(p.strip_prefix(base).unwrap());
                }
                s.single = None;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Of [`Place::Auto`], has the entries at the top go into the archive's directory `own`:
    /// made, or there already as `ask` answers (false: not to be written over).
    fn own(&self, s: &mut State, own: &Path, ask: &Ask<'_>) -> Result<bool, String> {
        let force = match ask(own)? {
            Some(f) => f,
            None => return Ok(false),
        };
        if let Some(p) = own.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(p).map_err(|e| err(p, e))?;
        }
        own_dir(own, force)?;
        self.force.store(force, Relaxed);
        tell_output(own);
        s.top = Some(own.to_owned());
        s.ours = true;
        Ok(true)
    }

    /// The output skipped as asked: the error that ends the extraction ([`Extractor::skipped`]).
    fn skip(&self) -> String {
        self.skipped.store(true, Relaxed);
        "skipped".into()
    }

    /// Whether the output was skipped as the frontend answered ([`Place::Auto`]): an error of
    /// the extraction then not one, nothing extracted.
    pub fn skipped(&self) -> bool {
        self.skipped.load(Relaxed)
    }

    /// The name of `name` (an entry's, made) on this system, in directory `dir` ([`Names`]):
    /// told where it is not written as it is (spec, "Extraction"), and counted.
    fn fs_name(&self, dir: &Path, name: &[u8]) -> OsString {
        let m = self.names.name(name);
        if m.replaced {
            let was = names::escaped(name_bytes(name).0);
            self.ap.tell(
                &dir.join(&was),
                &format!("not a name this system takes, written as {}", Path::new(&m.os).display()),
            );
        }
        self.names.count(&m);
        m.os
    }

    /// How many entries were not made as this system does not take their paths (each told, what
    /// is under them not counted): of the entries told, all of them before [`Self::finish`].
    pub fn refused(&self) -> usize {
        self.refused.load(Relaxed)
    }

    /// The names of the archive, what is told of them ([`Names::told`]) to be taken once
    /// [`Self::finish`] made the links (the names of their targets counted as they are made).
    pub fn names(&self) -> std::sync::Arc<Names> {
        self.names.clone()
    }

    /// Takes entries `gone` of `t` away, told before and no longer in the tree (a later segment of
    /// the archive took them away, or put something of another kind in their place), each after
    /// what is under it: what was made of them removed, their names free again, and nothing of
    /// them made or applied any more (they are not told again). A directory that holds what the
    /// archive did not put there is left, told. Not to be called while a content is written.
    pub fn remove(&self, t: &Tree, gone: &[usize]) -> Result<(), String> {
        let mut s = self.s.write().unwrap();
        let s = &mut *s;
        let n = t.entries.len();
        s.clashed.resize(n, None);
        let mut gone = gone.to_vec();
        gone.sort_unstable();
        for &i in gone.iter().rev() {
            if i >= s.made.len() || s.clashed[i].is_some() {
                if let Some(c) = s.clashed.get_mut(i) {
                    *c = Some(None);
                }
                continue;
            }
            if let Some(c) = s.content[i].take() {
                let f = &mut s.files[c];
                f.0.retain(|&j| j != i);
                f.1 -= 1;
            }
            s.forks.iter_mut().for_each(|f| f.retain(|g| g.0 != Some(i)));
            s.groups.values_mut().for_each(|g| g.retain(|&j| j != i));
            s.linked.iter_mut().filter(|l| **l == Some(i)).for_each(|l| *l = None);
            s.soon[i] = None;
            match s.made[i] {
                Some(Kind::Dir) => {
                    s.made[i] = None;
                    let p = &s.paths[i];
                    if let Err(x) = fs::remove_dir(p) {
                        match fs::read_dir(p).is_ok_and(|mut d| d.next().is_some()) {
                            true => self.ap.tell(p, "taken away by the archive, but left: not empty"),
                            false => return Err(err(p, x)),
                        }
                    }
                }
                _ => _ = unmake(s, i)?,
            }
            s.clashed[i] = Some(None);
            s.taken.retain(|_, j| *j != i);
            s.taken_short.retain(|_, j| *j != i);
            s.long_named.retain(|_, j| *j != i);
        }
        Ok(())
    }

    /// Takes content `c` as lost (not to be written): its files made so far (empty, or hard links
    /// to one of them) removed, and their metadata not applied.
    pub fn lose(&self, c: usize) -> Result<(), String> {
        let mut s = self.s.write().unwrap();
        let s = &mut *s;
        for i in 0..s.content.len() {
            if s.content[i] != Some(c) {
                continue;
            }
            unmake(s, i)?;
            s.soon[i] = None;
        }
        Ok(())
    }

    /// Writes content `c` of the entries told, `d`: to its files and forks.
    pub fn content(&self, c: usize, d: Vec<u8>) -> Result<(), String> {
        self.seen.saw(c, &d, d.len() as u64);
        let _s = aqr_common::trace::span("write");
        let s = self.s.read().unwrap();
        // (stopped: its files lost already, or to be)
        if self.stopped.load(Relaxed) {
            return Ok(());
        }
        let (to, count) = s.files.get(c).map_or((&[][..], 0), |f| (&f.0[..], f.1));
        for &i in to {
            let p = &s.paths[i];
            match &s.soon[i] {
                Some(x) => {
                    self.clear(s.top.as_deref(), p)?;
                    let f = create(p, self.force.load(Relaxed))?;
                    crate::sparse::write_all(&f, &d).map_err(|e| unwritten(p, e))?;
                    self.ap.apply_file(&f, p, x)?;
                    drop(f);
                    s.applied[i].store(true, Relaxed);
                }
                // (the file made empty already)
                None => {
                    let f = fs::OpenOptions::new().write(true).open(p).map_err(|e| err(p, e))?;
                    crate::sparse::write_all(&f, &d).map_err(|e| unwritten(p, e))?;
                }
            }
        }
        for (i, k, name, kind) in s.forks.get(c).map_or(&[][..], |f| f) {
            match (kind, *i) {
                (Kind::Link, Some(i)) => self.later.lock().unwrap().push((i, *k, d.clone())),
                (_, None) => self.ap.fork(s.top.as_deref().unwrap(), *kind, name, &d),
                (_, Some(i)) if s.made[i].is_some() => self.ap.fork(&s.paths[i], *kind, name, &d),
                _ => {}
            }
        }
        self.files.fetch_add(count, Relaxed);
        self.bytes.fetch_add(count as u64 * d.len() as u64, Relaxed);
        *grow(&mut self.written.lock().unwrap(), c) = Some(d.len() as u64);
        Ok(())
    }

    /// Stops extracting `t` (all of it told) as it is: no content written any more (those being
    /// written done first), the files of contents not written whole removed (made empty, or hard
    /// links to them; forks of them not written), and the rest finished as [`Extractor::finish`]
    /// does (links made, metadata applied). Also how many files were removed.
    pub fn stop(self, t: &Tree) -> Result<(Extracted, usize), String> {
        let removed = {
            let mut s = self.s.write().unwrap();
            self.stopped.store(true, Relaxed);
            let written = self.written.lock().unwrap();
            let s = &mut *s;
            let mut removed = 0;
            for i in 0..s.content.len() {
                let Some(c) = s.content[i] else { continue };
                if written.get(c).copied().flatten().is_some() {
                    continue;
                }
                removed += unmake(s, i)? as usize;
                s.soon[i] = None;
            }
            removed
        };
        Ok((self.finish(t)?, removed))
    }

    /// Makes the links of `t` (the whole tree, all of it told) and applies the metadata of what
    /// was made. Returns the number of files written and their bytes, and what was extracted:
    /// the directory, or the single entry extracted as it is ([`Place::Auto`]); `None` where the
    /// output was skipped as asked.
    pub fn finish(self, t: &Tree) -> Result<Extracted, String> {
        // (nothing told: the archive's directory, empty)
        if let Place::Auto { own, ask, .. } = self.place {
            let mut s = self.s.write().unwrap();
            if s.top.is_none() && !self.own(&mut s, own, ask)? {
                return Ok(None);
            }
        }
        let mut s = self.s.into_inner().unwrap();
        let top = s.top.clone().unwrap();
        let force = self.force.load(Relaxed);
        let renamed = |k: usize| self.sel.as_ref().and_then(|sel| sel.paths[k].1.as_deref());
        let out = match (s.single, &self.sel) {
            (Some(i), _) => s.paths[i].clone(),
            // (a single path selected and renamed: that)
            (None, Some(sel)) if sel.paths.len() == 1 && sel.paths[0].1.is_some() => sel.paths[0].1.clone().unwrap(),
            (None, _) => top.clone(),
        };
        // (made at the first link)
        let mut by_name: Option<ByName> = None;
        for (i, e) in t.entries.iter().enumerate() {
            let EntryNode::Link(target) = &e.node else { continue };
            if s.paths.get(i).is_none_or(|p| p.as_os_str().is_empty()) {
                continue;
            }
            if s.clashed.get(i).is_some_and(Option::is_some) {
                continue;
            }
            let by_name = by_name.get_or_insert_with(|| {
                let mut m = ByName::new();
                for (j, e) in t.entries.iter().enumerate() {
                    if s.clashed.get(j).is_none_or(Option::is_none) {
                        by_name_add(&mut m, e.parent, Name::of(&self.names.name(&e.name).os), j);
                    }
                }
                m
            });
            let path = &s.paths[i];
            // (of a single entry extracted as it is: reaching out of it is reaching out; and of a
            // path renamed, reaching out of it, but where the link is the path renamed itself)
            let (within, of, alone) = match s.picks[i] {
                Some(Pick::Root(k) | Pick::Under(k)) if renamed(k).is_some() => {
                    let names = self.sel.as_ref().unwrap().paths[k].0.names();
                    (names, renamed(k).unwrap(), s.picks[i] == Some(Pick::Root(k)))
                }
                _ => (s.single.map(|f| vec![t.entries[f].name.clone()]), out.as_path(), false),
            };
            let to = match resolve_link(t, &self.names, by_name, i, within.as_deref()) {
                Ok(to) => to,
                // (as it is: what it leads to only where that is known, for its kind on Windows)
                Err(_) if alone || self.links == Links::All => {
                    resolve_link(t, &self.names, by_name, i, None).unwrap_or(Leads::Nowhere)
                }
                Err(Refused::Out) => {
                    let of = if of.as_os_str().is_empty() { Path::new(".") } else { of };
                    self.ap.tell(path, &format!("a link reaching out of {}, not created", of.display()));
                    continue;
                }
                Err(Refused::Loop) => {
                    self.ap.tell(path, "a link through more than 40 links (as round a loop of them), not created");
                    continue;
                }
                Err(Refused::Unsure(name)) => {
                    self.ap.tell(
                        path,
                        &format!("a link through {name}, which file systems may take as a link of the archive or not, not created"),
                    );
                    continue;
                }
            };
            clear(force, &self.keep, s.top.as_deref(), path)?;
            let dir = link_to_dir(t, i, to);
            let (os, substituted) = self.names.link(target);
            if substituted {
                let shown = String::from_utf8_lossy(name_bytes(target).0);
                self.ap.tell(path, &format!("a link to {shown}, made to {}", Path::new(&os).display()));
            }
            symlink(&os, path, dir).map_err(|x| err(path, x))?;
            s.made[i] = Some(Kind::Link);
        }
        for (i, k, d) in self.later.into_inner().unwrap() {
            if s.made[i].is_some() {
                self.ap.fork(&s.paths[i], Kind::Link, &t.entries[i].extra.forks[k].0, &d);
            }
        }
        // the metadata of the directories once nothing more is written in them, the deepest first
        for (i, e) in t.entries.iter().enumerate() {
            if let Some(k) = s.made[i].filter(|&k| k != Kind::Dir)
                && s.linked[i].is_none()
                && !*s.applied[i].get_mut()
            {
                self.ap.apply(&s.paths[i], k, &e.extra)?;
            }
        }
        for (i, e) in t.entries.iter().enumerate().rev() {
            if s.made[i] == Some(Kind::Dir) && s.picks.get(i) != Some(&Some(Pick::Above)) {
                self.ap.apply(&s.paths[i], Kind::Dir, &e.extra)?;
            }
        }
        if s.ours {
            self.ap.apply(&top, Kind::Dir, &t.root)?;
        }
        Ok(Some((self.files.into_inner(), self.bytes.into_inner(), out)))
    }
}

/// What of entry `i` of `t` is made, of `sel` ([`Pick`]), its parent's told before.
fn pick(sel: &Selection, s: &mut State, t: &Tree, i: usize) -> Pick {
    let e = &t.entries[i];
    let parent = e.parent.map(|p| (p, s.picks[p]));
    if let Some((_, Some(Pick::Out) | None)) = parent {
        return Pick::Out;
    }
    // (left out, with what is under it)
    let mut x = None;
    if !sel.exclude.is_empty() {
        let start;
        let from = match e.parent {
            Some(p) => &s.xs[&p],
            None => {
                start = sel.exclude.start();
                &start
            }
        };
        let (st, out) = sel.exclude.step(from, &e.name);
        if out {
            return Pick::Out;
        }
        x = (e.node == EntryNode::Dir).then_some(st);
    }
    let pick = match parent {
        Some((_, Some(Pick::All))) => Pick::All,
        Some((_, Some(Pick::Root(k) | Pick::Under(k)))) => Pick::Under(k),
        None if !sel.given() => Pick::All,
        _ => {
            let start;
            let from = match parent {
                Some((p, _)) => &s.via[&p],
                None => {
                    start = sel.starts();
                    &start
                }
            };
            let st: Vec<_> = sel.paths.iter().zip(from).map(|(p, s)| p.0.step(s, &e.name)).collect();
            match sel.paths.iter().zip(&st).position(|(p, s)| p.0.matched(s)) {
                Some(k) => Pick::Root(k),
                None => {
                    let on_way = |renamed: bool| {
                        sel.paths.iter().zip(&st).any(|((p, r), s)| r.is_some() == renamed && p.deeper(s))
                    };
                    let pick = match (e.node == EntryNode::Dir, on_way(false), on_way(true)) {
                        (true, true, _) => Pick::Above,
                        (true, false, true) => Pick::Via,
                        _ => return Pick::Out,
                    };
                    s.via.insert(i, st);
                    pick
                }
            }
        }
    };
    if let Some(x) = x {
        s.xs.insert(i, x);
    }
    pick
}

/// Tells the frontend what is extracted, as it is decided ([`Place::Auto`]).
fn tell_output(p: &Path) {
    crate::ipc::tell(serde_json::json!({"event": "output", "output": p.display().to_string()}));
}

/// Whether names `a` and `b` are of one file, as this system takes names (on Windows and
/// macOS, case aside).
fn alike(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// `v[i]`, `v` grown to have it.
fn grow<T: Default>(v: &mut Vec<T>, i: usize) -> &mut T {
    if v.len() <= i {
        v.resize_with(i + 1, T::default);
    }
    &mut v[i]
}

/// How the file system extracted into takes names of a directory as one, as far as it is told
/// apart: entries of names it takes as one are a conflict ([`Extractor::entries`]).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Folding {
    /// As they are.
    Exact,
    /// Normalization aside (macOS's case-sensitive APFS and HFSX; on Linux what a probe finds so).
    #[cfg_attr(windows, allow(dead_code))]
    Normalization,
    /// Case and normalization aside ([`fold::fold`]: macOS's case-insensitive file systems,
    /// Windows; on Linux FAT, exFAT, HFS and what a probe finds so).
    Full,
    /// As [`Folding::Full`], and characters beyond the Basic Multilingual Plane alike
    /// ([`fold::fold_astral`]: Linux's hfsplus).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    FullAstral,
}

impl Folding {
    /// The folding of the file system of directory `dir` (or the nearest one above it there),
    /// and whether it has short names (8.3) that a name could be taken as (FAT; on Windows, any,
    /// as NTFS may have them too).
    fn of(dir: &Path) -> (Folding, bool) {
        let mut d = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        while !d.exists()
            && let Some(p) = d.parent()
        {
            d = if p.as_os_str().is_empty() { Path::new(".") } else { p };
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            let Ok(c) = std::ffi::CString::new(d.as_os_str().as_bytes()) else { return (Folding::Full, true) };
            // SAFETY: a path of a C string
            let folding = match unsafe { libc::pathconf(c.as_ptr(), libc::_PC_CASE_SENSITIVE) } {
                1 => Folding::Normalization,
                _ => Folding::Full,
            };
            // SAFETY: plain data, filled by `statfs`
            let mut st: libc::statfs = unsafe { std::mem::zeroed() };
            // SAFETY: as above
            let fat = unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 || {
                // SAFETY: a NUL-terminated name of the file system's type
                let ty = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) };
                ty.to_bytes() == b"msdos"
            };
            return (folding, fat);
        }
        #[cfg(target_os = "linux")]
        return linux_folding(d);
        #[cfg(windows)]
        {
            let _ = d;
            return (Folding::Full, true);
        }
        #[allow(unreachable_code)]
        {
            let _ = d;
            (Folding::Exact, false)
        }
    }

    /// The key of `name` (a name on this system) by which names this file system takes as one
    /// are alike: the name itself where it takes them as they are (entries of one name, as of text
    /// and of bytes alike, are alike still).
    fn key(self, name: &std::ffi::OsStr) -> std::ffi::OsString {
        match self {
            Folding::Exact => name.to_owned(),
            Folding::Normalization => fold::normalized(name).into(),
            Folding::Full => fold::fold(name).into(),
            Folding::FullAstral => fold::fold_astral(name).into(),
        }
    }
}

/// [`Folding::of`] directory `d` (there) on Linux: by the type of its file system where that
/// tells (FAT of short names, exFAT, HFS, hfsplus), else by a probe in `d` (files `.aqr-names-*`
/// made and removed: names of another case, or composed and decomposed, found as one), which
/// finds casefolded directories of ext4 and f2fs, ntfs3 of `nocase`, CIFS, and shares of
/// macOS's file systems in virtual machines. Where `d` cannot be written, as they are.
#[cfg(target_os = "linux")]
fn linux_folding(d: &Path) -> (Folding, bool) {
    use std::os::unix::ffi::OsStrExt;
    if let Ok(c) = std::ffi::CString::new(d.as_os_str().as_bytes()) {
        // SAFETY: plain data, filled by `statfs`
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: a path of a C string
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } == 0 {
            match st.f_type as u64 & 0xffff_ffff {
                // MSDOS_SUPER_MAGIC (vfat, msdos)
                0x4d44 => return (Folding::Full, true),
                // EXFAT_SUPER_MAGIC, HFS_SUPER_MAGIC
                0x2011_bab0 | 0x4244 => return (Folding::Full, false),
                // HFSPLUS_SUPER_MAGIC
                0x482b => return (Folding::FullAstral, false),
                _ => {}
            }
        }
    }
    let base = format!(".aqr-names-{}-", std::process::id());
    let probe = |made: &str, other: &str| -> Option<bool> {
        let at = d.join(format!("{base}{made}"));
        fs::OpenOptions::new().write(true).create_new(true).open(&at).ok()?;
        let one = fs::symlink_metadata(d.join(format!("{base}{other}"))).is_ok();
        let _ = fs::remove_file(&at);
        Some(one)
    };
    match (probe("a", "A"), probe("\u{e9}", "e\u{301}")) {
        (Some(true), _) => (Folding::Full, false),
        (_, Some(true)) => (Folding::Normalization, false),
        _ => (Folding::Exact, false),
    }
}

/// The short name (8.3) that FAT on Windows may take `name` (a name on this system) as: as
/// FastFAT looks a name up, uppercased and in the OEM code page, characters it does not have
/// as their best fit (`pÀq` as `PAQ` in code page 949), where that is a valid 8.3 name; and so
/// the short name of another file, `paq`'s (`PAQ`), or one Windows made for a long one
/// (`LONGFI~1.TXT`).
#[cfg(windows)]
fn short_key(name: &std::ffi::OsStr) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = name.encode_wide().collect();
    // (none of more than 12 units is: each is a byte at least)
    if w.is_empty() || w.len() > 12 {
        return None;
    }
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[repr(C)]
    struct OemString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u8,
    }
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn RtlUpcaseUnicodeStringToOemString(dest: *mut OemString, src: *const UnicodeString, allocate: u8) -> i32;
    }
    let mut buf = [0u8; 32];
    let src = UnicodeString { length: (w.len() * 2) as u16, maximum_length: (w.len() * 2) as u16, buffer: w.as_ptr() };
    let mut dest = OemString { length: 0, maximum_length: buf.len() as u16, buffer: buf.as_mut_ptr() };
    // SAFETY: `src` of `w`'s units, `dest` of `buf`'s bytes (two for each unit at most), not
    // allocated
    if unsafe { RtlUpcaseUnicodeStringToOemString(&mut dest, &src, 0) } < 0 {
        return None;
    }
    let oem = &buf[..dest.length as usize];
    short_valid(oem).then(|| oem.to_vec())
}

/// The short name (8.3) that FAT may take `name` (a name on this system) as, elsewhere than on
/// Windows: of ASCII names alone, uppercased (macOS's and Linux's FAT take names of no such
/// short name as their long names: [`fold::fold`] has them).
#[cfg(not(windows))]
fn short_key(name: &std::ffi::OsStr) -> Option<Vec<u8>> {
    let s = name.to_str().filter(|s| s.is_ascii())?;
    let up = s.to_ascii_uppercase().into_bytes();
    short_valid(&up).then_some(up)
}

/// Whether `oem` (a name in an OEM code page) may be a short name (8.3) of FAT: a base of 1 to 8
/// bytes and an extension of 1 to 3 after a dot, or none. Lenient (the characters FAT does not
/// take aside, but `?`, the best fit of characters of no fit, and `*`), as a name taken as short
/// that is not is a conflict or a link not made more, but one not taken that is could be written
/// through.
fn short_valid(oem: &[u8]) -> bool {
    if oem.iter().any(|&c| c < 0x20 || c == b'?' || c == b'*') {
        return false;
    }
    let (base, ext) = match oem.iter().position(|&c| c == b'.') {
        Some(k) => (&oem[..k], Some(&oem[k + 1..])),
        None => (oem, None),
    };
    (1..=8).contains(&base.len()) && ext.is_none_or(|e| (1..=3).contains(&e.len()) && !e.contains(&b'.'))
}

/// Whether short name `key` is one of those Windows makes for long names (`~` and digits): it
/// may be the short name of any long name of its directory.
fn made_short(key: &[u8]) -> bool {
    key.windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

/// A name (an entry's, or one of a link target) as file systems could take it: folded
/// ([`fold::fold`]), folded as Linux's hfsplus takes it ([`fold::fold_astral`]), and its short
/// name where it may be one ([`short_key`]). Names alike by any of them are taken as one.
#[derive(Clone)]
struct Name {
    fold: String,
    astral: String,
    short: Option<Vec<u8>>,
}

impl Name {
    /// The name of `os` (a name on this system, mapped: [`Names`]).
    fn of(os: &std::ffi::OsStr) -> Name {
        let (fold, astral) = fold::fold_both(os);
        Name { fold, astral, short: short_key(os) }
    }

    /// The keys of the name in [`ByName`] (each kind of every name, as `x😀`'s `Astral` key is
    /// `x????`'s).
    fn keys(&self) -> impl Iterator<Item = Key> {
        self.clone().into_keys()
    }

    /// [`Name::keys`], the name given up.
    fn into_keys(self) -> impl Iterator<Item = Key> {
        [Key::Fold(self.fold), Key::Astral(self.astral)].into_iter().chain(self.short.map(Key::Short))
    }
}

/// A key of [`ByName`]: a name folded, folded as Linux's hfsplus takes it, or a short name.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Fold(String),
    Astral(String),
    Short(Vec<u8>),
}

/// The entries of a tree by their directory and the keys of their names ([`Name`]): those that
/// some file system takes as one name, together.
type ByName = HashMap<(Option<usize>, Key), Vec<usize>>;

/// The error of a file `path` whose contents could not be written (the disk full): the file
/// removed, as a file of part of its contents is not to stay under its name as if it were whole.
fn unwritten(path: &Path, e: std::io::Error) -> String {
    let _ = fs::remove_file(path);
    err(path, e)
}

/// Adds entry `j` of `parent` and name `n` to `m`.
fn by_name_add(m: &mut ByName, parent: Option<usize>, n: Name, j: usize) {
    for k in n.into_keys() {
        m.entry((parent, k)).or_default().push(j);
    }
}

/// Where `force`, takes away what is at `path`, where something not a directory of the
/// archive goes: anything not a directory (a link itself), and a directory with what is under
/// it, but only where it is in the directory extracted into, `top`, and holds none of `keep`
/// (an error otherwise). Nothing where not `force`.
fn clear(force: bool, keep: &[PathBuf], top: Option<&Path>, path: &Path) -> Result<(), String> {
    if !force {
        return Ok(());
    }
    let Ok(m) = fs::symlink_metadata(path) else { return Ok(()) };
    if !m.is_dir() {
        // (a link to a directory on Windows is removed as a directory)
        return fs::remove_file(path)
            .or_else(|e| if cfg!(windows) && m.is_symlink() { fs::remove_dir(path) } else { Err(e) })
            .map_err(|e| err(path, e));
    }
    let canon = |p: &Path| fs::canonicalize(if p.as_os_str().is_empty() { Path::new(".") } else { p });
    let d = canon(path).map_err(|e| err(path, e))?;
    let within = top.and_then(|t| canon(t).ok()).is_some_and(|t| d != t && d.starts_with(&t));
    let why = if !within {
        "not in the directory extracted into"
    } else if keep.iter().any(|k| k.starts_with(&d)) {
        "holding the archive or the current directory"
    } else {
        return fs::remove_dir_all(path).map_err(|e| err(path, e));
    };
    Err(format!("{} is a directory, not taken away ({why})", path.display()))
}

/// Makes `dir`, the archive's own directory: where something is there, an error, but where
/// `force`, a directory kept as it is and anything else (a link to a directory too) taken away
/// for it, so that nothing is written through a link.
fn own_dir(dir: &Path, force: bool) -> Result<(), String> {
    match fs::create_dir(dir) {
        Err(e) if force && e.kind() == std::io::ErrorKind::AlreadyExists => match fs::symlink_metadata(dir) {
            Ok(m) if m.is_dir() => Ok(()),
            Ok(_) => replace_with_dir(dir),
            Err(_) => Err(err(dir, e)),
        },
        r => r.map_err(|e| err(dir, e)),
    }
}

/// Takes away the file made for entry `i`, if one was (one gone already is no error): whether there
/// was one.
fn unmake(s: &mut State, i: usize) -> Result<bool, String> {
    if s.made[i].take().is_none() {
        return Ok(false);
    }
    match fs::remove_file(&s.paths[i]) {
        Err(x) if x.kind() != std::io::ErrorKind::NotFound => Err(err(&s.paths[i], x)),
        _ => Ok(true),
    }
}

/// Takes away what is at `path`, not a directory (a link to one, on Windows a junction, is
/// itself taken away), and makes a directory there.
fn replace_with_dir(path: &Path) -> Result<(), String> {
    // (a link to a directory on Windows is removed as a directory)
    fs::remove_file(path)
        .or_else(|e| if cfg!(windows) { fs::remove_dir(path) } else { Err(e) })
        .map_err(|e| err(path, e))?;
    fs::create_dir(path).map_err(|e| err(path, e))
}

/// Why a link is not made ([`resolve_link`]).
enum Refused {
    /// It reaches out of the directory extracted into.
    Out,
    /// More than 40 of the tree's links are followed on its way, as where they go round in a
    /// loop (which counts as reaching out; spec, "Extraction").
    Loop,
    /// A name of its target, `.0`, could be a link of the tree as the file system takes names, or
    /// not: what it leads to is not known.
    Unsure(String),
}

/// Where link `i` of `t` leads, resolved from the link's directory through the links of the
/// tree (`by_name`, of the entries not made aside): the root, an entry, or nothing of the tree. Refused
/// where it reaches out of the directory it is extracted into, by an absolute target or by one
/// going above it (or out of the entry of names `within`, where given: the one extracted as the
/// root); where more than 40 links are on its way (as round a loop); or where a name of it could be a link as some file system takes names (by case, by
/// normalization, or as a short name of Windows) and not as others: a link is followed only
/// where the name is the link's as it is, and the link the only entry of names taken as one
/// there (spec, "Extraction").
fn resolve_link(
    t: &Tree,
    names: &Names,
    by_name: &ByName,
    i: usize,
    within: Option<&[Vec<u8>]>,
) -> Result<Leads, Refused> {
    // the path of an entry, as names from the root
    let path_of = |mut e: Option<usize>| {
        let mut p = Vec::new();
        while let Some(i) = e {
            p.push(Name::of(&names.name(&t.entries[i].name).os));
            e = t.entries[i].parent;
        }
        p.reverse();
        p
    };
    // the entries at a path, those of directories taken as one together
    let find = |path: &[Name]| -> Vec<usize> {
        let mut at: Vec<Option<usize>> = vec![None];
        for n in path {
            let mut next: Vec<Option<usize>> = Vec::new();
            for &d in &at {
                for j in n.keys().filter_map(|k| by_name.get(&(d, k))).flatten() {
                    if !next.contains(&Some(*j)) {
                        next.push(Some(*j));
                    }
                }
            }
            at = next;
            if at.is_empty() {
                break;
            }
        }
        at.into_iter().flatten().collect()
    };
    // (the tree's own links followed, `LINKS` at most in all, nested or one after another: more,
    // as through a loop, counts as reaching out; spec, "Extraction")
    const LINKS: usize = 40;
    struct Follow {
        budget: usize,
    }
    let mut follow = Follow { budget: LINKS };
    fn resolve(
        t: &Tree,
        names: &Names,
        dir: Vec<Name>,
        target: &[u8],
        follow: &mut Follow,
        find: &dyn Fn(&[Name]) -> Vec<usize>,
        path_of: &dyn Fn(Option<usize>) -> Vec<Name>,
    ) -> Result<Vec<Name>, Refused> {
        let (bytes, raw) = name_bytes(target);
        if bytes.starts_with(b"/") || (cfg!(windows) && bytes.get(1) == Some(&b':')) {
            return Err(Refused::Out);
        }
        let mut at = dir;
        for part in bytes.split(|&b| b == b'/') {
            match part {
                b"" | b"." => {}
                b".." => {
                    at.pop().ok_or(Refused::Out)?;
                }
                name => {
                    let os = names.part(name, raw).os;
                    let n = Name::of(&os);
                    // (a short name of FAT or NTFS made, which could be any long name's of the
                    // directory)
                    let made = n.short.as_deref().is_some_and(made_short) || cfg!(windows) && name.contains(&b'~');
                    at.push(n);
                    let there = find(&at);
                    let unsure = || Refused::Unsure(String::from_utf8_lossy(name).into_owned());
                    let link = |&j: &usize| matches!(t.entries[j].node, EntryNode::Link(_));
                    if there.iter().any(link) {
                        let [j] = there[..] else { return Err(unsure()) };
                        if names.name(&t.entries[j].name).os != os {
                            return Err(unsure());
                        }
                        let EntryNode::Link(next) = &t.entries[j].node else { unreachable!() };
                        follow.budget = follow.budget.checked_sub(1).ok_or(Refused::Loop)?;
                        at = resolve(t, names, path_of(t.entries[j].parent), next, follow, find, path_of)?;
                    } else if made && there.is_empty() {
                        return Err(unsure());
                    }
                }
            }
        }
        Ok(at)
    }
    let EntryNode::Link(target) = &t.entries[i].node else { return Ok(Leads::Nowhere) };
    let p = resolve(t, names, path_of(t.entries[i].parent), target, &mut follow, &find, &path_of)?;
    if let Some(w) = within {
        let within = p.len() >= w.len() && w.iter().zip(&p).all(|(n, m)| Name::of(&names.name(n).os).fold == m.fold);
        if !within {
            return Err(Refused::Out);
        }
    }
    if p.is_empty() {
        return Ok(Leads::Root);
    }
    Ok(find(&p).first().map_or(Leads::Nowhere, |&j| Leads::Entry(j)))
}

/// Where the target of a link leads in the tree ([`resolve_link`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leads {
    /// The root: the destination itself, a directory.
    Root,
    Entry(usize),
    /// Nothing of the tree.
    Nowhere,
}

/// Whether link `i` of `t`, whose target leads to `to`, is made as a link to a directory (on
/// Windows): of the kind recorded, else by what it leads to (spec, "Extraction").
fn link_to_dir(t: &Tree, i: usize, to: Leads) -> bool {
    match t.entries[i].extra.win_link_type {
        Some(k) => k != 0,
        None => match to {
            Leads::Root => true,
            Leads::Entry(j) => t.entries[j].node == EntryNode::Dir,
            Leads::Nowhere => false,
        },
    }
}

/// Makes a link to `target` at `at` (on Windows, to a directory where `dir`).
#[cfg(unix)]
fn symlink(target: &std::ffi::OsStr, at: &Path, _: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

/// (`target` of `\`s, [`link_target`])
#[cfg(windows)]
fn symlink(target: &std::ffi::OsStr, at: &Path, dir: bool) -> std::io::Result<()> {
    if dir { std::os::windows::fs::symlink_dir(target, at) } else { std::os::windows::fs::symlink_file(target, at) }
}

#[cfg(test)]
mod tests {
    use super::{ByName, Leads, Name, Names, Refused, by_name_add, link_to_dir, made_short, resolve_link, short_valid};
    use aqr_archive::{Entry, EntryNode, Extra, Tree};

    /// A link leading to the root, the destination itself, is one to a directory (spec,
    /// "Extraction"): `d/l` to `..`, and `m` to `d/l` through it; `f` to file `x` is not.
    #[test]
    fn link_to_root_a_directory() {
        let e =
            |parent, name: &str, node| Entry { parent, name: name.as_bytes().to_vec(), node, extra: Extra::default() };
        let link = |t: &str| EntryNode::Link(t.as_bytes().to_vec());
        let entries = vec![
            e(None, "d", EntryNode::Dir),
            e(Some(0), "l", link("..")),
            e(None, "m", link("d/l")),
            e(None, "x", EntryNode::File(Default::default())),
            e(None, "f", link("x")),
        ];
        let t = Tree { root: Extra::default(), entries };
        let names = Names::new(&Default::default(), false);
        let mut by_name = ByName::new();
        for (j, e) in t.entries.iter().enumerate() {
            by_name_add(&mut by_name, e.parent, Name::of(&names.name(&e.name).os), j);
        }
        for (i, dir) in [(1, true), (2, true), (4, false)] {
            let Ok(to) = resolve_link(&t, &names, &by_name, i, None) else { panic!("resolved") };
            assert_eq!(link_to_dir(&t, i, to), dir, "{}", String::from_utf8_lossy(&t.entries[i].name));
        }
    }

    /// Links `l0 -> l1 -> ... -> l{n-1} -> dir`, resolved from `l0` on a thread of a small stack.
    fn chain(n: usize) -> Result<Leads, Refused> {
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                let mut t = Tree { root: Extra::default(), entries: Vec::new() };
                for i in 0..n {
                    let node = EntryNode::Link(format!("l{}", i + 1).into_bytes());
                    t.entries.push(Entry {
                        parent: None,
                        name: format!("l{i}").into_bytes(),
                        node,
                        extra: Extra::default(),
                    });
                }
                let (name, node) = (format!("l{n}").into_bytes(), EntryNode::Dir);
                t.entries.push(Entry { parent: None, name, node, extra: Extra::default() });
                let names = Names::new(&Default::default(), false);
                let mut by_name = ByName::new();
                for (j, e) in t.entries.iter().enumerate() {
                    by_name_add(&mut by_name, e.parent, Name::of(&names.name(&e.name).os), j);
                }
                resolve_link(&t, &names, &by_name, 0, None)
            })
            .unwrap()
            .join()
            .unwrap()
    }

    /// A target resolved through 40 links at most (spec, "Extraction"): `l0`'s through `l1` to
    /// `l{n-1}`, `n - 1` of them.
    #[test]
    fn long_chain_of_links() {
        assert!(matches!(chain(41), Ok(Leads::Entry(41))));
        assert!(matches!(chain(42), Err(Refused::Loop)));
        assert!(matches!(chain(100_000), Err(Refused::Loop)));
    }

    #[test]
    fn short_names() {
        for n in ["PAQ", "A", "ABCDEFGH", "ABCDEFGH.TXT", "A.B", "LONGFI~1.TXT"] {
            assert!(short_valid(n.as_bytes()), "{n}");
        }
        // (DBCS: a trail byte of `\` in code page 932)
        assert!(short_valid(b"\xb0\xa1\x95\x5c.TXT"));
        for n in ["", ".TXT", "ABCDEFGHI", "A.TXTX", "A.B.C", "A.", "P?Q", "A*"] {
            assert!(!short_valid(n.as_bytes()), "{n}");
        }
        assert!(made_short(b"LONGFI~1.TXT") && made_short(b"A~12") && !made_short(b"A~B") && !made_short(b"A"));
    }
}
