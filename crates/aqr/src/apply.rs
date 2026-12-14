//! Overlay archives applied to a base (`-d ARCHIVE --base PATH`, or `--base-archive FILE`;
//! `docs/overlay-design.md`). The archive's tree, its segments merged, is extracted as any is
//! into a directory of its own beside the output (its external imports reading the base, which
//! is not written yet), then put in: what the segments clear of the base (nodes other than
//! directories, tombstones) taken away, and each node staged moved into its place, a directory
//! merged into one there (its extra applied). Nothing is written to the output until the archive
//! is extracted whole: where that fails, the output is left as it was.
//!
//! The output is `-o` (or the archive's name without its extension, in `-C`'s directory). It is
//! the base itself only where `-o` names it (applied in place, its kind kept); otherwise it is
//! made new, of the base copied (`--base`: as compressing reads it, its metadata too) or
//! extracted (`--base-archive`), where the archive's tree merges into it.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use aqr_archive::{Decoded, Failure};

use super::*;
use crate::args::BaseGiven;
use crate::decompress::To;
use crate::meta::Kind;

/// A base on the file system, of its root `root` ([`aqr_archive::Base`]): a file is read where
/// its path leads through directories alone, each name as it is listed (not as a file system
/// takes names otherwise, by case or by normalization), no link followed (O18) and nothing but
/// a regular file read (O19).
pub(crate) struct FsBase {
    root: PathBuf,
    /// The names of each directory listed so far.
    listed: Mutex<HashMap<PathBuf, Arc<HashSet<OsString>>>>,
}

impl FsBase {
    pub(crate) fn new(root: PathBuf) -> FsBase {
        FsBase { root, listed: Mutex::default() }
    }

    fn listing(&self, dir: &Path) -> std::io::Result<Arc<HashSet<OsString>>> {
        if let Some(l) = self.listed.lock().unwrap().get(dir) {
            return Ok(l.clone());
        }
        let names: HashSet<OsString> =
            fs::read_dir(dir)?.map(|e| e.map(|e| e.file_name())).collect::<Result<_, _>>()?;
        let names = Arc::new(names);
        self.listed.lock().unwrap().insert(dir.to_owned(), names.clone());
        Ok(names)
    }
}

/// The name on this system of entry name `name` (as entry names are encoded), where it can be
/// one: none of a name of bytes not UTF-8 but on Unix.
pub(crate) fn os_name(name: &[u8]) -> Option<OsString> {
    match aqr_archive::name_bytes(name) {
        (b, false) => Some(meta::os_from(b)),
        (b, true) if cfg!(unix) => Some(meta::os_from(b)),
        (_, true) => None,
    }
}

impl aqr_archive::Base for FsBase {
    fn read(&self, path: &[Vec<u8>]) -> Decoded<Vec<u8>> {
        let fail = |p: &Path, why: &dyn std::fmt::Display| Failure::Base(format!("{}: {why}", p.display()));
        let mut p = self.root.clone();
        for (k, name) in path.iter().enumerate() {
            let Some(n) = os_name(name) else { return Err(fail(&p, &"a name not of this system, imported")) };
            if !self.listing(&p).map_err(|e| fail(&p, &e))?.contains(&n) {
                return Err(fail(&p.join(&n), &"not there, imported"));
            }
            p.push(&n);
            let m = fs::symlink_metadata(&p).map_err(|e| fail(&p, &e))?;
            let last = k + 1 == path.len();
            match () {
                _ if m.file_type().is_symlink() => return Err(fail(&p, &"a link, imported through")),
                _ if !last && m.is_dir() => {}
                _ if !last => return Err(fail(&p, &"not a directory, imported through")),
                _ if m.is_file() => {}
                _ => return Err(fail(&p, &"not a file, imported")),
            }
        }
        if path.is_empty() && !fs::metadata(&p).map_err(|e| fail(&p, &e))?.is_file() {
            return Err(fail(&p, &"not a file, imported"));
        }
        fs::read(&p).map_err(|e| fail(&p, &e))
    }
}

/// The base at `root` as a value, as [`FsBase`] reads it: its directories, files (read whole),
/// links (their targets as compressing takes them) and special files, no link followed; no
/// metadata (for `-Z interpret --base PATH`, [`aqr_archive::interpret::bare_value`]). Each
/// directory's entries by their names.
pub(crate) fn fs_value(root: &Path) -> Result<aqr_archive::Value, String> {
    let err = |p: &Path, e: std::io::Error| format!("{} (the base): {e}", p.display());
    let m = fs::metadata(root).map_err(|e| err(root, e))?;
    if !m.is_dir() {
        return Ok(aqr_archive::Value::File(fs::read(root).map_err(|e| err(root, e))?));
    }
    let mut tree = aqr_archive::Tree { root: Default::default(), entries: Vec::new() };
    let mut contents = Vec::new();
    let mut stack = vec![(root.to_owned(), None)];
    while let Some((dir, parent)) = stack.pop() {
        let mut names: Vec<OsString> = fs::read_dir(&dir)
            .map_err(|e| err(&dir, e))?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()
            .map_err(|e| err(&dir, e))?;
        names.sort();
        for name in names {
            let p = dir.join(&name);
            let m = fs::symlink_metadata(&p).map_err(|e| err(&p, e))?;
            let node = if m.file_type().is_symlink() {
                let target = meta::link_target(fs::read_link(&p).map_err(|e| err(&p, e))?);
                EntryNode::Link(aqr_archive::name_from(&meta::os_bytes(target.as_os_str())))
            } else if m.is_dir() {
                stack.push((p.clone(), Some(tree.entries.len())));
                EntryNode::Dir
            } else if m.is_file() {
                contents.push(fs::read(&p).map_err(|e| err(&p, e))?);
                EntryNode::File(contents.len() - 1)
            } else {
                match meta::special(&m) {
                    Some(n) => n,
                    None => continue,
                }
            };
            let name = aqr_archive::name_from(&meta::os_bytes(&name));
            tree.entries.push(aqr_archive::Entry { parent, name, node, extra: Default::default() });
        }
    }
    Ok(aqr_archive::Value::Tree(Box::new(tree), contents))
}

/// No base: an overlay archive opened as it is, to list it (`-t`), each file its external
/// imports read a base failure.
pub(crate) struct NoBase;

impl aqr_archive::Base for NoBase {
    fn read(&self, _: &[Vec<u8>]) -> Decoded<Vec<u8>> {
        Err(Failure::Base("an overlay archive, and no base given (--base or --base-archive)".into()))
    }
}

/// Runs no module ([`crate::registry::NoModules`]), and opens an overlay archive as it is
/// ([`NoBase`]).
pub(crate) const LISTING: aqr_archive::WithBase<'static> =
    aqr_archive::WithBase { runner: &crate::registry::NoModules, base: &NoBase };

/// Whether `a` and `b` are the same file (both there).
fn same(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| fs::canonicalize(if p.as_os_str().is_empty() { Path::new(".") } else { p });
    matches!((canon(a), canon(b)), (Ok(a), Ok(b)) if a == b)
}

/// `p` made absolute and canonical as far as it is there (its last name kept as it is where it
/// is not).
fn canonical(p: &Path) -> Result<PathBuf, String> {
    let abs = std::path::absolute(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if let Ok(c) = fs::canonicalize(&abs) {
        return Ok(c);
    }
    match (abs.parent(), abs.file_name()) {
        (Some(d), Some(n)) => Ok(canonical(d)?.join(n)),
        _ => Ok(abs),
    }
}

/// Applies overlay archive `input` to the base `a.base` gives, to `to.named` (in place where
/// that is the base): whether it was (not skipped, as a frontend answers). Tested (`-K`), it is
/// decoded as any archive is, its external imports reading the base.
pub(crate) fn apply(a: &Args, input: &Path, to: &To) -> Result<bool, String> {
    apply_with(a, input, to, a.base.as_ref().expect("a base given"), a.output.is_some())
}

/// [`apply`] of the base `given`, the output named by `-o` where `named` (in place where that
/// is the base).
pub(crate) fn apply_with(a: &Args, input: &Path, to: &To, given: &BaseGiven, named: bool) -> Result<bool, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", stdio::shown(input));
    let fs_base;
    let value_base;
    let (base, base_dir): (&dyn aqr_archive::Base, bool) = match given {
        BaseGiven::Path(p) => {
            let m = fs::metadata(p).map_err(|e| {
                exit::note(exit::Code::Base);
                format!("{} (the base): {e}", p.display())
            })?;
            fs_base = FsBase::new(p.clone());
            (&fs_base, m.is_dir())
        }
        BaseGiven::Archive(f) => {
            value_base = interpret::base_archive(f, a, false)?.1;
            (&value_base, value_base.is_tree())
        }
    };
    let c = decompress::map_archive(input, &stdio::shown(input))?;
    if a.testing() {
        return decompress::decompress_bytes(a, input, &c, to, None, Some(base));
    }
    let out = &to.named;
    // (in place only where -o names the base: not where the output named by the archive is it)
    let in_place = match given {
        BaseGiven::Path(p) if same(out, p) && !named => {
            return Err(err(&format!("{} is the base: -o {0} to apply it in place", out.display())));
        }
        BaseGiven::Path(p) => same(out, p),
        BaseGiven::Archive(f) if same(out, f) => return Err(err(&"-o the base archive itself")),
        BaseGiven::Archive(_) => false,
    };
    // (opened whole first: what it clears of the base, and whether it is of a tree)
    let (cleared, tree) = {
        let decoder = Decoder::new(a.opt.threads);
        let runner = aqr_archive::WithBase { runner: &decoder, base };
        let decrypting = match aqr_archive::envelope::is_encrypted(&c) {
            true => Some(decompress::unlock(&c, input)?),
            false => None,
        };
        let opened = match &decrypting {
            Some(d) => aqr_archive::open_payload(d.get(0..d.len()).map_err(|e| err(&exit::seen(e)))?, &runner),
            None => aqr_archive::open(decompress::located(&c, input, true), &runner),
        };
        let opened = opened.map_err(|e| err(&exit::seen(e)))?;
        let Some(cleared) = opened.overlay_cleared() else {
            return Err(err(&"a standalone archive: --base and --base-archive are for overlay archives"));
        };
        (cleared.to_vec(), opened.tree().cloned())
    };
    let kind = |dir: bool| if dir { "a directory" } else { "a file" };
    if in_place && base_dir != tree.is_some() {
        return Err(err(&format!(
            "{} in place: the base is {}, the archive gives {}",
            out.display(),
            kind(base_dir),
            kind(tree.is_some())
        )));
    }
    let force = match in_place {
        true => true,
        false => match output(a, out)? {
            Some(f) => f,
            None => return Ok(false),
        },
    };
    let merged = tree.is_some() && base_dir;
    if !in_place && let BaseGiven::Path(p) = given {
        let (o, b) = (canonical(out)?, canonical(p)?);
        if o.starts_with(&b) || b.starts_with(&o) {
            return Err(err(&format!("{} and the base {} within each other", out.display(), p.display())));
        }
    }
    // the archive extracted beside the output, its imports reading the base as it is
    let stage = staging(out)?;
    if fs::symlink_metadata(&stage).is_ok() {
        remove_node(&stage)?;
    }
    let staged =
        decompress::decompress_bytes(a, input, &c, &To::shown_as(stage.clone(), out.clone()), None, Some(base));
    match staged {
        Ok(true) => {}
        r => {
            if fs::symlink_metadata(&stage).is_ok() {
                remove_node(&stage)?;
            }
            return r.map_err(|e| format!("{e} (nothing applied: {} as it was)", out.display()));
        }
    }
    // the output made of the base, where not in place
    if !in_place {
        if force && fs::symlink_metadata(out).is_ok() {
            remove_node(out)?;
        }
        if merged {
            let done = match given {
                BaseGiven::Path(p) => copy_tree(a, p, out),
                BaseGiven::Archive(f) => decompress::decompress_into(a, f, &To::shown_as(out.clone(), out.clone()))
                    .and_then(|done| if done { Ok(()) } else { Err(format!("{}: not extracted", f.display())) }),
            };
            if let Err(e) = done {
                let _ = remove_node(&stage);
                return Err(e);
            }
        }
    }
    let ap = meta::Applier::new(a.preserve, a.quiet);
    put(&ap, &stage, out, merged || in_place, &cleared, tree.as_ref())?;
    Ok(true)
}

/// Where the archive applied to `out` is extracted first: beside it, of a name of its own.
fn staging(out: &Path) -> Result<PathBuf, String> {
    let abs = std::path::absolute(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let (Some(dir), Some(name)) = (abs.parent(), abs.file_name()) else {
        return Err(format!("{}: no directory beside it to extract the archive into first", out.display()));
    };
    let mut n = OsString::from(".");
    n.push(name);
    n.push(format!(".aqr-apply-{}", std::process::id()));
    Ok(dir.join(n))
}

/// Puts what is staged at `stage` in its place at `out`: where `merged` (`out` the base, or a
/// copy of it, of the same kind as what is staged) of a tree, what `cleared` gives taken away
/// first, then each node moved in; else in the place of what is there.
fn put(
    ap: &meta::Applier,
    stage: &Path,
    out: &Path,
    merged: bool,
    cleared: &[aqr_archive::Cleared],
    tree: Option<&aqr_archive::Tree>,
) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let Some(t) = tree.filter(|_| merged) else {
        if fs::symlink_metadata(out).is_ok() {
            remove_node(out)?;
        }
        return fs::rename(stage, out).map_err(|e| err(out, e));
    };
    for (path, _) in cleared {
        remove_under(out, path)?;
    }
    // (the directories of the tree by their paths as names of this system, for their extras)
    let mut paths: Vec<Option<Vec<OsString>>> = Vec::with_capacity(t.entries.len());
    let mut dirs = HashMap::new();
    for (i, e) in t.entries.iter().enumerate() {
        let p = e.parent.map_or(Some(Vec::new()), |d| paths[d].clone()).and_then(|mut p| {
            p.push(os_name(&e.name)?);
            Some(p)
        });
        if let (Some(p), EntryNode::Dir) = (&p, &e.node) {
            dirs.insert(p.clone(), i);
        }
        paths.push(p);
    }
    merge(ap, stage, out, t, &dirs, &mut Vec::new())?;
    fs::remove_dir(stage).map_err(|e| err(stage, e))?;
    ap.apply(out, Kind::Dir, &t.root)
}

/// The nodes of staged directory `from` moved into directory `into`, at `path` of the tree: a
/// directory into one there (merged, its extra applied once what is in it is), anything else in
/// the place of what is there.
fn merge(
    ap: &meta::Applier,
    from: &Path,
    into: &Path,
    t: &aqr_archive::Tree,
    dirs: &HashMap<Vec<OsString>, usize>,
    path: &mut Vec<OsString>,
) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let real_dir = |m: &fs::Metadata| m.is_dir() && !m.file_type().is_symlink();
    // (its entries moved out of it, whatever its permissions)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = fs::metadata(from).map_err(|e| err(from, e))?;
        let mode = m.permissions().mode();
        if mode & 0o300 != 0o300 {
            fs::set_permissions(from, fs::Permissions::from_mode(mode | 0o700)).map_err(|e| err(from, e))?;
        }
    }
    for e in fs::read_dir(from).map_err(|e| err(from, e))? {
        let name = e.map_err(|e| err(from, e))?.file_name();
        let (src, dst) = (from.join(&name), into.join(&name));
        let sm = fs::symlink_metadata(&src).map_err(|e| err(&src, e))?;
        let dm = fs::symlink_metadata(&dst).ok();
        if real_dir(&sm) && dm.as_ref().is_some_and(real_dir) {
            path.push(name);
            merge(ap, &src, &dst, t, dirs, path)?;
            if let Some(&i) = dirs.get(&*path) {
                ap.apply(&dst, Kind::Dir, &t.entries[i].extra)?;
            }
            path.pop();
            fs::remove_dir(&src).map_err(|e| err(&src, e))?;
        } else {
            if dm.is_some() {
                remove_node(&dst)?;
            }
            fs::rename(&src, &dst).map_err(|e| err(&dst, e))?;
        }
    }
    Ok(())
}

/// Takes away what is at `path` (as entry names are encoded) under directory `dir`, where it is
/// reached through directories alone (nothing taken away through a link).
fn remove_under(dir: &Path, path: &[Vec<u8>]) -> Result<(), String> {
    let mut p = dir.to_owned();
    for (k, name) in path.iter().enumerate() {
        let Some(n) = os_name(name) else { return Ok(()) };
        p.push(n);
        let Ok(m) = fs::symlink_metadata(&p) else { return Ok(()) };
        if k + 1 < path.len() && (!m.is_dir() || m.file_type().is_symlink()) {
            return Ok(());
        }
    }
    match path.is_empty() {
        true => Ok(()),
        false => remove_node(&p),
    }
}

/// Takes away what is at `p`: a directory with all in it, anything else (a link itself).
fn remove_node(p: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", p.display());
    let m = fs::symlink_metadata(p).map_err(err)?;
    if m.is_dir() && !m.file_type().is_symlink() {
        return fs::remove_dir_all(p).map_err(err);
    }
    let r = fs::remove_file(p).or_else(|e| if cfg!(windows) && m.is_symlink() { fs::remove_dir(p) } else { Err(e) });
    // (a read-only file on Windows: writable first)
    #[cfg(windows)]
    let r = r.or_else(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied if m.permissions().readonly() => {
            let mut perm = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            fs::set_permissions(p, perm).and_then(|()| fs::remove_file(p))
        }
        _ => Err(e),
    });
    r.map_err(err)
}

/// Copies the base at `from` to `to` (not there), as compressing reads it: its nodes, a link as
/// a link, and their metadata (applied as extracting does, `-p` taken as it is).
fn copy_tree(a: &Args, from: &Path, to: &Path) -> Result<(), String> {
    let mut reader = meta::Reader::new(a.preserve);
    let ap = meta::Applier::new(a.preserve, a.quiet);
    copy_node(a, &mut reader, &ap, from, to)
}

fn copy_node(a: &Args, reader: &mut meta::Reader, ap: &meta::Applier, from: &Path, to: &Path) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let s = meta::stat(from, a.preserve).map_err(|e| err(from, e))?;
    let mut warn = |m: String| {
        if !a.quiet {
            eprintln!("aqr: {m}");
        }
    };
    let (x, forks) = reader.extra(from, &s, &mut warn);
    let t = s.m.file_type();
    let kind = if t.is_symlink() {
        let target = fs::read_link(from).map_err(|e| err(from, e))?;
        symlink(&target, to, &s.m).map_err(|e| err(to, e))?;
        Kind::Link
    } else if t.is_dir() {
        fs::create_dir(to).map_err(|e| err(to, e))?;
        for e in fs::read_dir(from).map_err(|e| err(from, e))? {
            let name = e.map_err(|e| err(from, e))?.file_name();
            copy_node(a, reader, ap, &from.join(&name), &to.join(&name))?;
        }
        Kind::Dir
    } else if t.is_file() {
        fs::copy(from, to).map_err(|e| err(to, e))?;
        Kind::File
    } else {
        match meta::special(&s.m) {
            Some(node) if ap.special(to, &node)? => Kind::Special,
            _ => return Ok(()),
        }
    };
    for f in &forks {
        ap.fork(to, kind, &f.name, &fs::read(&f.path).map_err(|e| err(&f.path, e))?);
    }
    ap.apply(to, kind, &x)
}

/// A link to `target` at `at`, of the kind on Windows that link `m` is (to a directory or not).
fn symlink(target: &Path, at: &Path, m: &fs::Metadata) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let _ = m;
        std::os::unix::fs::symlink(target, at)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        match m.file_type().is_symlink_dir() {
            true => std::os::windows::fs::symlink_dir(target, at),
            false => std::os::windows::fs::symlink_file(target, at),
        }
    }
}
