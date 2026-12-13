//! An archive edited in place ([`edit`]):
//!
//! - `--delete ARCHIVE PATH...`: the paths given taken out, by a segment of tombstones appended
//!   and committed (spec, "Appending to an archive"), one at the top of each path, with the
//!   directories on the way (without their metadata, which keeps theirs). What was taken out is
//!   only marked so: the file grows by the segment.
//! - `--move ARCHIVE PATH --rename TO...`: each path given (a directory with what is under it)
//!   moved to `TO`, in the order given, the directories on the way to it made (of no extra), by
//!   a segment appended and committed: a tombstone at each path moved, and the entries moved
//!   at their new paths, each file of them imported from where it was (spec, "Import block"; the
//!   files decoded for the checksums of their imports). Where that cannot tell the move (a file
//!   of forks or of a link group moved, or paths moved over others moved), and with
//!   `--compact`, the archive is written again as `--compact` writes it instead. `TO` there
//!   already, under the path moved, or under what is not a directory, is an error.
//! - `--compact ARCHIVE` (alone, or with `--delete`, the paths then taken out of the tree): the
//!   archive written again of what its tree holds ([`aqr_archive::rewrite`]), every block it still needs
//!   copied as it is (a non-leaf block solid with what is gone made again of what is left, the
//!   files made again evaluated to check them), segment by segment; what an append not committed, tombstones and entries
//!   replaced left in the file taken out of it. It is written beside the archive
//!   (`ARCHIVE.PID.part`), opened again and its tree checked against the one meant, then put in
//!   its place by a rename: the archive as it was or as edited, whatever happens meanwhile.
//!   Bytes before the archive in the file (a stub) are kept.
//!
//! The archive is opened as [`append::open`] opens it (locked, the bytes of an append not
//! committed made or cut off); an encrypted archive, one of a single file and one of a size hint
//! block are not edited. A path not in the archive is an error, before anything is written.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use aqr_archive::{Entry, EntryNode, Extra, SegmentWriter, Tree};

use crate::{Args, Mode, Points, append, exit, plural, stop};

/// How an archive is edited, besides `--compact`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// `--delete`: the paths given taken out.
    Delete,
    /// `--move`: the paths given moved (to where their `--rename` tells), the archive written
    /// again.
    Move,
}

impl Edit {
    pub fn option(self) -> &'static str {
        match self {
            Edit::Delete => "--delete",
            Edit::Move => "--move",
        }
    }
}

/// Edits the archive (the first input) as `a.mode` ([`Mode::Edit`], [`Mode::Compact`]) tells ([module](self)), the
/// hooks of `--run-before` and `--run-after` run on it ([`crate::hooks`]).
pub fn edit(a: &Args) -> Result<(), String> {
    let path = a.inputs.first().ok_or("no archive given")?;
    edit_in(a, path)?;
    crate::hooks::run(a, crate::hooks::When::After, path)?;
    crate::hooks::still_there(a, path)
}

/// What `a` edits (none of `--compact` alone), and whether it writes the archive again of what it holds.
fn edits(a: &Args) -> (Option<Edit>, bool) {
    match &a.mode {
        Mode::Edit { edit, compact } => (Some(*edit), compact.is_some()),
        Mode::Compact(_) => (None, true),
        _ => unreachable!("edit is of --delete, --move and --compact"),
    }
}

fn edit_in(a: &Args, path: &PathBuf) -> Result<(), String> {
    let start = Instant::now();
    let (edited, again) = edits(a);
    let mode = match edited {
        Some(Edit::Move) => "move",
        _ if again => "compact",
        _ => "delete",
    };
    crate::begin(mode, std::slice::from_ref(path), Some(path));
    let opened = append::open(path, a.quiet)?;
    crate::hooks::run(a, crate::hooks::When::Before, path)?;
    let gone = match &a.select {
        Some(sel) => {
            // (of a pattern, every entry matching it; of a path as it is, its one, in turn)
            let at = sel.find(opened.tree());
            if let Some(k) = at.iter().position(Vec::is_empty) {
                return Err(format!("{}: no {} in it", path.display(), sel.shown(k)));
            }
            let found: Vec<usize> = at.iter().map(Vec::len).collect();
            sel.renamed_once(&found).map_err(|e| format!("{}: {e}", path.display()))?;
            at.concat()
        }
        None => Vec::new(),
    };
    let told = |what: String| {
        if !a.quiet {
            eprintln!("{}: {what}", path.display());
        }
    };
    let paths = |n: usize| match edited {
        Some(Edit::Move) => format!("{n} path{} moved", plural(n)),
        _ => format!("{n} path{} deleted", plural(n)),
    };
    if edited == Some(Edit::Delete) && !again {
        let t = tombstones(opened.tree(), &gone);
        let added = commit(a, path, opened.into_prior(), &t)?;
        told(format!("{} (+{added} bytes; --compact takes them out of the file)", paths(gone.len())));
        crate::end(Some(path), 0, 0, added, start);
        return Ok(());
    }
    let t = match edited {
        Some(Edit::Move) => {
            let sel = a.select.as_ref().expect("the paths of the archive");
            let mut t = opened.tree().clone();
            for (k, &e) in gone.iter().enumerate() {
                let to = crate::path_names(sel.paths[k].1.as_deref().expect("--rename TO"))?;
                moved(&mut t, e, &to).map_err(|e| format!("{}: {}: {e}", path.display(), sel.shown(k)))?;
            }
            // (a segment of the move appended, where it tells it)
            match (again, move_segment(opened.tree(), &t)) {
                (false, Ok(m)) => {
                    let imports = imports_of(a, path, &opened, &m.contents)?;
                    let added = commit_with(a, path, opened.into_prior(), &m.tree, None, &imports)?;
                    told(format!("{} (+{added} bytes)", paths(gone.len())));
                    crate::end(Some(path), 0, 0, added, start);
                    return Ok(());
                }
                (false, Err(why)) => told(format!("written again: {why}")),
                (true, _) => {}
            }
            ordered(&t)
        }
        _ => without(opened.tree(), &gone),
    };
    let (before, r) = compact(a, path, &opened, &t)?;
    let mut what = format!("{} -> {} bytes", before, r.len);
    if r.segments.0 != r.segments.1 {
        what += &format!(", {} -> {} segments", r.segments.1, r.segments.0);
    }
    if !gone.is_empty() {
        what = format!("{}, {what}", paths(gone.len()));
    }
    told(what);
    if a.verbose {
        told(format!(
            "{} leaf and {} non-leaf blocks left out, {} non-leaf and {} formula blocks made again",
            r.leaves_left, r.non_leaf_left, r.non_leaf_packed, r.formulas_made
        ));
    }
    crate::end(Some(path), 0, before, r.len, start);
    Ok(())
}

/// Archive `path`, opened as `o`, written again of tree `t` (its own, edited) and put in its
/// place ([module](self)): the bytes of the archive before, and what was written.
fn compact(a: &Args, path: &Path, o: &append::Opened, t: &Tree) -> Result<(u64, aqr_archive::Rewritten), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let io = |e: std::io::Error| err(&exit::seen(e));
    // (a link to the archive: the archive written again where it is)
    let path = &fs::canonicalize(path).map_err(io)?;
    let p = o.prior();
    let part = crate::part_of(path);
    let (file, _guard) = stop::create(&part, || fs::OpenOptions::new().write(true).create_new(true).open(&part))
        .map_err(|e| format!("{}: {e}", part.display()))?;
    let r = (|| {
        let perr = |e: &dyn std::fmt::Display| format!("{}: {e}", part.display());
        // SAFETY: the archive is locked against other writers; where it changes all the same,
        // its checksums tell
        let map = unsafe { memmap2::Mmap::map(&p.file) }.map_err(io)?;
        let (lead, c) = (&map[..p.at.start as usize], &map[p.at.start as usize..p.at.end as usize]);
        let mut w = std::io::BufWriter::with_capacity(8 << 20, &file);
        w.write_all(lead).map_err(|e| perr(&e))?;
        let history = history_of(a, c).map_err(|e| err(&e))?;
        let r = aqr_archive::rewrite_as(c, t, a.opt.level, a.opt.threads, &mut w, history).map_err(|e| err(&e))?;
        w.flush().map_err(|e| perr(&e))?;
        drop(w);
        crate::sync_file(&file).map_err(|e| perr(&e))?;
        let lead = lead.len();
        drop(map);
        checked(a, &part, lead, t, o.sizes(), &r.made).map_err(|e| perr(&e))?;
        let perms = p.file.metadata().map_err(io)?.permissions();
        fs::set_permissions(&part, perms).map_err(|e| perr(&e))?;
        Ok((p.at.end - p.at.start, r))
    })();
    drop(file);
    match r {
        Ok(r) => {
            crate::replace(&part, path)?;
            Ok(r)
        }
        Err(e) => {
            _ = fs::remove_file(&part);
            Err(e)
        }
    }
}

/// What becomes of the journal points of archive `c` written again: as `--keep-since` and
/// `--drop-history` tell; an error where it has some and neither is given.
fn history_of(a: &Args, c: &[u8]) -> Result<aqr_archive::History, String> {
    let archive = aqr_archive::open(c, &crate::registry::NoModules).map_err(|e| e.to_string())?;
    let points = archive.journal();
    let kept = match &a.mode {
        Mode::Edit { compact: Some(kept), .. } | Mode::Compact(kept) => kept,
        // (a move written again for a segment it cannot append: the points are as they were)
        Mode::Edit { compact: None, .. } => &Points::Unsaid,
        _ => unreachable!("the journal points are kept by --compact"),
    };
    match kept {
        Points::Since(at) => {
            let p = crate::journal::pick(points, at).map_err(|e| format!("--keep-since: {e}"))?;
            Ok(aqr_archive::History::Keep { from: p.metadata, since: p.time })
        }
        Points::Drop => Ok(aqr_archive::History::Drop),
        Points::Unsaid if points.is_empty() => Ok(aqr_archive::History::Refuse),
        Points::Unsaid => Err(format!(
            "it has {} journal point{}: --keep-since SPEC keeps those from one on, --drop-history drops them all",
            points.len(),
            plural(points.len())
        )),
    }
}

/// Whether archive `part` (after `lead` bytes) holds tree `t` (its contents of `sizes`), as it
/// is opened: its paths, their kinds and metadata, and the bytes of each content; and whether
/// the leaves `made` again evaluate, their checksums verified.
fn checked(a: &Args, part: &PathBuf, lead: usize, t: &Tree, sizes: &[u64], made: &[usize]) -> Result<(), String> {
    let file = fs::File::open(part).map_err(|e| e.to_string())?;
    // SAFETY: a file of this process, not written to any more
    let c = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| e.to_string())?;
    let decoder = crate::Decoder::new(a.opt.threads);
    let archive = aqr_archive::open(&c[lead..], &decoder).map_err(|e| e.to_string())?;
    holds(a, &archive, t, sizes, made)
}

/// Whether `archive` (written again) holds tree `t` (its contents of `sizes`): its paths, their
/// kinds and metadata, and the bytes of each content; and whether the leaves `made` again
/// evaluate, their checksums verified.
pub(crate) fn holds(
    a: &Args,
    archive: &aqr_archive::Archive,
    t: &Tree,
    sizes: &[u64],
    made: &[usize],
) -> Result<(), String> {
    if !made.is_empty() {
        let mut only = vec![false; archive.leaves_len()];
        made.iter().for_each(|&l| only[l] = true);
        archive
            .each_leaf_only(a.opt.threads, &only, |_, r| r.map(drop))
            .map_err(|e| format!("a file made again does not decode (left as it was): {e}"))?;
    }
    let new = archive.tree().ok_or("no tree")?;
    let size = |k: usize| archive.content_size(k).unwrap_or(u64::MAX);
    if shape(new, &size) != shape(t, &|k| sizes.get(k).copied().unwrap_or(u64::MAX)) {
        return Err("the archive written again does not hold the tree meant (left as it was)".into());
    }
    Ok(())
}

/// Tree `t` as it is told apart: each entry by its path (sorted), its contents by their bytes.
fn shape(t: &Tree, size: &dyn Fn(usize) -> u64) -> Vec<(Vec<Vec<u8>>, EntryNode, Extra)> {
    let paths = append::paths(t);
    let mut out: Vec<_> = std::iter::once((Vec::new(), EntryNode::Dir, t.root.clone()))
        .chain(t.entries.iter().zip(paths).map(|(e, p)| (p, e.node.clone(), e.extra.clone())))
        .map(|(p, mut node, mut extra)| {
            if let EntryNode::File(k) = &mut node {
                *k = size(*k) as usize;
            }
            extra.forks.iter_mut().for_each(|f| f.1 = size(f.1) as usize);
            (p, node, extra)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Tree `t` with entry `e` (and what is under it) moved to path `to`, the directories on the way
/// made (of no extra, after the others) where they are not there. The entries keep their
/// indices, so that several are moved one after another; an entry may then come before its
/// parent, until the tree is [`ordered`].
fn moved(t: &mut Tree, e: usize, to: &[Vec<u8>]) -> Result<(), String> {
    let (name, dirs) = to.split_last().expect("a path of names");
    let mut parent = None;
    for (i, d) in dirs.iter().enumerate() {
        let there = t.entries.iter().position(|x| x.parent == parent && x.name == *d);
        parent = Some(match there {
            Some(k) if k == e => return Err("moved under itself".into()),
            Some(k) if matches!(t.entries[k].node, EntryNode::Dir) => k,
            Some(_) => return Err(format!("{} not a directory", crate::names::shown_path(&dirs[..=i]))),
            None => {
                t.entries.push(Entry { parent, name: d.clone(), node: EntryNode::Dir, extra: Extra::default() });
                t.entries.len() - 1
            }
        });
    }
    // (not under itself)
    let mut up = parent;
    while let Some(p) = up {
        if p == e {
            return Err("moved under itself".into());
        }
        up = t.entries[p].parent;
    }
    if t.entries.iter().enumerate().any(|(k, x)| k != e && x.parent == parent && x.name == *name) {
        return Err(format!("{} there already", crate::names::shown_path(to)));
    }
    (t.entries[e].parent, t.entries[e].name) = (parent, name.clone());
    Ok(())
}

/// The segment of a move ([`move_segment`]): its tree, and of each of its contents, the
/// content of the archive it is and the path of a file of it there, imported from it.
struct MoveSegment {
    tree: Tree,
    contents: Vec<(usize, Vec<Vec<u8>>)>,
}

/// The segment telling the move of archive tree `old` to `t` (the entries of `old` moved, at the
/// same indices, and the directories made after them; an entry maybe before its parent): a
/// tombstone at the top of each subtree moved (with the directories on the way, of no extra), and
/// each entry moved at its new path (with its extra), its file imported from where it was. Why it
/// cannot tell it where it cannot: an entry moved of forks (which no import takes) or of a link
/// group (numbered by segment), or paths moved to or from within others moved.
fn move_segment(old: &Tree, t: &Tree) -> Result<MoveSegment, &'static str> {
    let old_paths = append::paths(old);
    // (the paths of `t`, an entry maybe before its parent)
    let mut new_paths: Vec<Option<Vec<Vec<u8>>>> = vec![None; t.entries.len()];
    fn path_of(t: &Tree, k: usize, memo: &mut Vec<Option<Vec<Vec<u8>>>>) -> Vec<Vec<u8>> {
        if let Some(p) = &memo[k] {
            return p.clone();
        }
        let mut p = t.entries[k].parent.map_or_else(Vec::new, |q| path_of(t, q, memo));
        p.push(t.entries[k].name.clone());
        memo[k] = Some(p.clone());
        p
    }
    let new_paths: Vec<Vec<Vec<u8>>> = (0..t.entries.len()).map(|k| path_of(t, k, &mut new_paths)).collect();
    let n = old.entries.len();
    let moved: Vec<usize> = (0..t.entries.len()).filter(|&k| k >= n || new_paths[k] != old_paths[k]).collect();
    if moved.is_empty() {
        return Err("nothing moved");
    }
    let is_moved: std::collections::HashSet<usize> = moved.iter().copied().collect();
    for &k in &moved {
        let x = &t.entries[k].extra;
        if !x.forks.is_empty() {
            return Err("a file of forks moved");
        }
        if x.link_group.is_some() {
            return Err("a file of a link group moved");
        }
    }
    // the tops of the subtrees moved, where they were; none within another, nor around one
    let tops: Vec<usize> = (moved.iter().copied())
        .filter(|&k| k < n && old.entries[k].parent.is_none_or(|p| !is_moved.contains(&p)))
        .collect();
    let within = |a: &[Vec<u8>], b: &[Vec<u8>]| a.len() <= b.len() && b[..a.len()] == *a;
    for &g in &tops {
        for &k in &moved {
            if within(&old_paths[g], &new_paths[k]) || within(&new_paths[k], &old_paths[g]) {
                return Err("paths moved over others moved");
            }
        }
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut dirs: HashMap<Vec<Vec<u8>>, usize> = HashMap::new();
    // (the directory at path `p` of the segment, made of no extra where it is not yet)
    fn dir(p: &[Vec<u8>], entries: &mut Vec<Entry>, dirs: &mut HashMap<Vec<Vec<u8>>, usize>) -> Option<usize> {
        let mut parent = None;
        for i in 0..p.len() {
            let at = *dirs.entry(p[..=i].to_vec()).or_insert_with(|| {
                let name = p[i].clone();
                entries.push(Entry { parent, name, node: EntryNode::Dir, extra: Extra::default() });
                entries.len() - 1
            });
            parent = Some(at);
        }
        parent
    }
    for &g in &tops {
        let (up, name) = old_paths[g].split_at(old_paths[g].len() - 1);
        let parent = dir(up, &mut entries, &mut dirs);
        entries.push(Entry::tombstone(parent, name[0].clone()));
    }
    let mut order = moved.clone();
    order.sort_by(|&a, &b| new_paths[a].cmp(&new_paths[b]));
    let mut contents: Vec<(usize, Vec<Vec<u8>>)> = Vec::new();
    let mut content: HashMap<usize, usize> = HashMap::new();
    for k in order {
        let e = &t.entries[k];
        let (up, _) = new_paths[k].split_at(new_paths[k].len() - 1);
        let parent = dir(up, &mut entries, &mut dirs);
        let node = match e.node {
            EntryNode::File(c) => EntryNode::File(*content.entry(c).or_insert_with(|| {
                contents.push((c, old_paths[k].clone()));
                contents.len() - 1
            })),
            ref node => node.clone(),
        };
        entries.push(Entry { parent, name: e.name.clone(), node, extra: e.extra.clone() });
        if matches!(e.node, EntryNode::Dir) {
            dirs.insert(new_paths[k].clone(), entries.len() - 1);
        }
    }
    Ok(MoveSegment { tree: Tree { root: Extra::default(), entries }, contents })
}

/// The imports of `contents` (each a content of archive `path`, opened as `o`, and the path of a
/// file of it there): each content decoded for its checksums.
fn imports_of(
    a: &Args,
    path: &Path,
    o: &append::Opened,
    contents: &[(usize, Vec<Vec<u8>>)],
) -> Result<Vec<aqr_archive::Imported>, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let p = o.prior();
    // SAFETY: the archive is locked against other writers; where it changes all the same, its
    // checksums tell
    let map = unsafe { memmap2::Mmap::map(&p.file) }.map_err(|e| err(&e))?;
    let decoder = crate::Decoder::new(a.opt.threads);
    let archive = aqr_archive::open(&map[p.at.start as usize..p.at.end as usize], &decoder).map_err(|e| err(&e))?;
    let mut of: HashMap<usize, Vec<usize>> = HashMap::new();
    contents.iter().enumerate().for_each(|(k, (c, _))| of.entry(*c).or_default().push(k));
    let only: Vec<bool> = (0..archive.contents_len()).map(|c| of.contains_key(&c)).collect();
    let got: std::sync::Mutex<Vec<Option<aqr_archive::Imported>>> = std::sync::Mutex::new(vec![None; contents.len()]);
    archive
        .contents_of(a.opt.threads, Some(&only), |c, d| {
            let mut got = got.lock().unwrap();
            for &k in &of[&c] {
                got[k] = Some(aqr_archive::Imported::of(contents[k].1.clone(), &d));
            }
            Ok(())
        })
        .map_err(|e| err(&e))?;
    got.into_inner().unwrap().into_iter().map(|i| i.ok_or_else(|| err(&"a file moved not decoded"))).collect()
}

/// Tree `t` of its entries in an order each after its parent (each directory's as they were).
fn ordered(t: &Tree) -> Tree {
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); t.entries.len()];
    let mut top = Vec::new();
    for (k, e) in t.entries.iter().enumerate() {
        match e.parent {
            Some(p) => children[p].push(k),
            None => top.push(k),
        }
    }
    let mut index = vec![usize::MAX; t.entries.len()];
    let mut out = Tree { root: t.root.clone(), entries: Vec::with_capacity(t.entries.len()) };
    let mut stack: Vec<usize> = top.into_iter().rev().collect();
    while let Some(k) = stack.pop() {
        let e = &t.entries[k];
        index[k] = out.entries.len();
        out.entries.push(Entry { parent: e.parent.map(|p| index[p]), ..e.clone() });
        stack.extend(children[k].iter().rev());
    }
    out
}

/// Tree `t` without entries `gone` and what is under them.
fn without(t: &Tree, gone: &[usize]) -> Tree {
    let mut index: Vec<Option<usize>> = vec![None; t.entries.len()];
    let mut out = Tree { root: t.root.clone(), entries: Vec::new() };
    let mut dropped = vec![false; t.entries.len()];
    gone.iter().for_each(|&g| dropped[g] = true);
    for (k, e) in t.entries.iter().enumerate() {
        if dropped[k] || e.parent.is_some_and(|p| dropped[p]) {
            dropped[k] = true;
            continue;
        }
        index[k] = Some(out.entries.len());
        out.entries.push(Entry { parent: e.parent.map(|p| index[p].unwrap()), ..e.clone() });
    }
    out
}

/// The tree of a segment taking away entries `gone` of tree `t`: a tombstone at each, after the
/// directories on the way (of no extra, which keeps theirs).
fn tombstones(t: &Tree, gone: &[usize]) -> Tree {
    let mut entries: Vec<Entry> = Vec::new();
    // (by the entry of `t`, its directory in the segment)
    let mut dirs: HashMap<usize, usize> = HashMap::new();
    for &g in gone {
        let mut up = Vec::new();
        let mut p = t.entries[g].parent;
        while let Some(q) = p {
            up.push(q);
            p = t.entries[q].parent;
        }
        let mut parent = None;
        for &q in up.iter().rev() {
            let at = *dirs.entry(q).or_insert_with(|| {
                entries.push(Entry {
                    parent,
                    name: t.entries[q].name.clone(),
                    node: EntryNode::Dir,
                    extra: Extra::default(),
                });
                entries.len() - 1
            });
            parent = Some(at);
        }
        let name = t.entries[g].name.clone();
        entries.push(Entry::tombstone(parent, name));
    }
    Tree { root: Extra::default(), entries }
}

/// Appends a segment of no entries naming the archive's state again by `point` (a time and a
/// label, `-j`) to archive `path` as `p` found it, and commits it: the bytes the file grew by.
pub fn journal(a: &Args, path: &Path, p: append::Prior, point: &(u64, String)) -> Result<u64, String> {
    commit_with(a, path, p, &Tree::default(), Some(point), &[])
}

/// Appends a segment of tree `t` (of no contents) to archive `path` as `p` found it, and commits
/// it: the bytes the file grew by.
fn commit(a: &Args, path: &Path, p: append::Prior, t: &Tree) -> Result<u64, String> {
    commit_with(a, path, p, t, None, &[])
}

/// [`commit`], the segment naming a state by `point` where it is given, and of the files
/// `imports` (the contents of `t`, in turn) imported from the archive.
fn commit_with(
    a: &Args,
    path: &Path,
    p: append::Prior,
    t: &Tree,
    point: Option<&(u64, String)>,
    imports: &[aqr_archive::Imported],
) -> Result<u64, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let io = |e: std::io::Error| err(&exit::seen(e));
    let file = &p.file;
    let enc = aqr_archive::Encoder::with_threads(a.opt.level, a.opt.threads);
    let mut w = match p.kill {
        true => SegmentWriter::appending(p.footer.clone(), p.metadata),
        false => {
            // (a footer across a sector of the file written over, from where it starts)
            file.set_len(p.at.start + p.footer.start as u64).map_err(io)?;
            SegmentWriter::replacing(p.footer.start, p.metadata)
        }
    };
    // (stopped before the commit is whole, the bytes written are cut off by the next append, or
    // the commit completed by it: nothing to undo)
    let mut out = w.pad().to_vec();
    if let Some(point) = point {
        w.set_journal(vec![point.clone()]).map_err(|e| err(&e))?;
    }
    let mut leaf_at = Vec::with_capacity(imports.len());
    out.extend(w.imports(&enc, imports, &mut leaf_at).map_err(|e| err(&e))?);
    let contents: Vec<aqr_archive::ContentAt> = (leaf_at.iter().zip(imports))
        .map(|(&leaf, i)| aqr_archive::ContentAt { leaf, output: 0, size: i.size })
        .collect();
    out.extend(w.close_as(&enc, t, &contents, aqr_archive::Status::Complete).map_err(|e| err(&e))?);
    let (footer, before) = w.footer(p.at.start);
    out.extend(footer);
    let len = file.metadata().map_err(io)?.len();
    crate::write_at(file, len, &out).map_err(io)?;
    crate::sync_file(file).map_err(io)?;
    if let Some(f) = before {
        let k = aqr_archive::kill(f.len());
        crate::write_at(file, p.at.start + f.start as u64, &k).map_err(io)?;
        crate::sync_file(file).map_err(io)?;
        crate::write_at(file, p.at.start + (f.start + k.len()) as u64, &vec![0; f.len() - k.len()]).map_err(io)?;
    }
    Ok(file.metadata().map_err(io)?.len() - p.at.end)
}
