//! Appending to an archive (`-a`; spec, "Appending to an archive"): what the inputs hold that the
//! archive does not, as a tree of segments to append ([`open`], [`Opened::against`]).
//!
//! The archive is opened to be written, locked against another writer, and located in its file
//! (after a stub, say). Bytes after it are those of an append not committed, cut off (even where
//! they end with a commit written whole: it was not committed); bytes after it that are not
//! blocks are not taken away, and the archive is not appended to.
//! An encrypted archive is not appended to (its nonces would be used again), nor one of mirror
//! blocks (what is appended would go unmirrored), nor one of a single file, nor one of a size
//! hint block (to be written over).
//!
//! The entries of the inputs are compared with the archive's tree, merged, by path: a file is
//! taken again where it is not there, is there of another kind, size or modification time (as
//! rsync's quick check has it); a link where its target differs; a directory where it is not
//! there. The directories on the way to those taken are taken too, without their metadata where
//! they are there already (which keeps it).
//!
//! Synchronizing (`-s`), what the archive holds and the inputs do not is taken away too (a
//! tombstone at the top of each such subtree), so that the archive holds what `-c` of the inputs
//! would, as the quick check sees it. Its file still grows: what is taken away is only marked so.
//!
//! A file taken that the archive holds already, at its path or at another (moved, renamed, copied,
//! or of another modification time alone), is imported from it rather than archived again
//! (spec, "Import block"; [`reuse`]): one of [`REUSE_MIN`] bytes at least, of no forks, whose
//! bytes are those of a file of the archive of the same size and of the checksum its leaf block
//! tells, the archive's file decoded to compare them.
//!
//! A file taken that the archive holds an earlier version of, at its path, is patched against
//! the blocks that version is made of where that is smaller ([`earlier`], `aqr_compress::delta`):
//! one of [`DELTA_MIN`] bytes at least, of no forks.

use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::Path;

use aqr_archive::{Entry, EntryNode, Extra, Tree};

use crate::Gathered;

/// The archive appended to, as it is in its file.
pub struct Prior {
    pub file: fs::File,
    /// Where it is in the file, and where its footer and last metadata block are (from its start).
    pub at: Range<u64>,
    pub footer: Range<usize>,
    pub metadata: usize,
    /// The least archive-wide link group of its tree (0: none).
    pub link_groups: i128,
    /// Whether its footer can be made a spacer block in place (else written over: the file cut
    /// there already).
    pub kill: bool,
    /// Its segments.
    pub segments: usize,
}

/// The archive appended to, opened before the inputs are gathered (so that an archive not to be
/// appended to is told at once), with what it holds.
pub struct Opened {
    prior: Prior,
    old: Tree,
    sizes: Vec<u64>,
    /// By content, the XXH64 its leaf block tells it is to have ([`aqr_archive::Archive::content_sums`]).
    sums: Vec<Option<u64>>,
}

/// Archive `path` opened to be appended to: locked, located, the bytes after it of an append not
/// committed cut off ([module](self)).
pub fn open(path: &Path, quiet: bool) -> Result<Opened, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| err(&e))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Err(err(&"being written by another")),
        Err(fs::TryLockError::Error(e)) => return Err(err(&e)),
    }
    // (the file cut where an append not committed is cut off: once it is no longer mapped, as
    // Windows does not cut a file mapped)
    let mut cut = None;
    let (at, footer, metadata, kill, old, sizes, segments) = {
        // SAFETY: the archive is locked against other writers; where it changes all the same, its
        // checksums tell
        let c = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| err(&e))?;
        if aqr_archive::envelope::is_encrypted(&c) || aqr_archive::envelope::is_damaged_encrypted(&c) {
            return Err(err(&"an encrypted archive is not appended to (its nonces would be used again)"));
        }
        let at = aqr_archive::locate(&c).ok_or_else(|| err(&"no archive found in it (aqr -K tells more)"))?;
        // (an archive after other bytes, a self-extracting program's say, is read alone: what
        // reads it there may not read what is appended, docs/sfx-config-design.md, 7)
        if at.start > 0 {
            return Err(err(&format!(
                "an archive after {} bytes of other data (a self-extracting program's, say) is not appended to nor edited",
                at.start
            )));
        }
        if at.end < c.len() {
            cut = Some(tail(&c, at.clone(), path)?);
        }
        let a = &c[at.clone()];
        let (footer, metadata) = aqr_archive::footer_of(a).ok_or_else(|| err(&"no footer"))?;
        let metadata = metadata.ok_or_else(|| err(&"an archive of a single file, not of paths"))?;
        // (what is written after the mirror blocks would be unmirrored, or the footer's mirror kept stale)
        let m = aqr_archive::mirror::check(a);
        if !m.mirrors.is_empty() || m.broken > 0 {
            return Err(err(&"an archive of mirror blocks (-A) is not appended to nor edited in place"));
        }
        if aqr_archive::block_at(a, aqr_archive::HEADER_MAGIC.len()).is_some_and(|(ty, _)| ty == 4) {
            return Err(err(&"an archive of a size hint block is not appended to"));
        }
        let archive = aqr_archive::open(a, &crate::registry::NoModules).map_err(|e| err(&e))?;
        let old = archive.tree().cloned().ok_or_else(|| err(&"an archive of a single file, not of paths"))?;
        let sizes: Vec<u64> = (0..archive.contents_len()).map(|c| archive.content_size(c).unwrap_or(0)).collect();
        let sums = archive.content_sums().unwrap_or_default();
        let segments = archive.segments_len().map_err(|e| err(&e))?;
        let kill = !aqr_archive::crossing(at.start as u64 + footer.start as u64, aqr_archive::kill(footer.len()).len());
        ((at.start as u64)..(at.end as u64), footer, metadata, kill, old, (sizes, sums), segments)
    };
    let (sizes, sums) = sizes;
    if let Some(n) = cut {
        file.set_len(at.end).map_err(|e| err(&e))?;
        crate::sync_file(&file).map_err(|e| err(&e))?;
        if !quiet {
            eprintln!("{}: an append not committed cut off ({n} bytes)", path.display());
        }
    }
    let link_groups = old.entries.iter().filter_map(|e| e.extra.link_group).min().unwrap_or(0).min(0);
    let prior = Prior { file, at, footer, metadata, link_groups, kill, segments };
    Ok(Opened { prior, old, sizes, sums })
}

impl Opened {
    /// Of `g` (gathered of the inputs; `sync`: synchronizing): `g` left as what is to be appended
    /// ([module](self)), the files the archive holds already among it imported ([`reuse`], its
    /// files decoded on up to `threads` threads), the archive, and whether anything is to be (else
    /// the archive is left as it is).
    pub fn against(self, g: &mut Gathered, sync: bool, threads: usize) -> (Prior, bool) {
        let any = diff(g, &self.old, &self.sizes, sync);
        if any {
            reuse(g, &self, threads);
            if aqr_compress::delta::on() {
                g.earlier = earlier(g, &self).map(std::sync::Arc::new);
            }
        }
        (self.prior, any)
    }

    /// The archive's tree, and the bytes of each of its contents.
    pub fn tree(&self) -> &Tree {
        &self.old
    }

    pub fn sizes(&self) -> &[u64] {
        &self.sizes
    }

    /// The archive as it is in its file.
    pub fn prior(&self) -> &Prior {
        &self.prior
    }

    /// The archive, to be appended to as it is.
    pub fn into_prior(self) -> Prior {
        self.prior
    }
}

/// The bytes after the archive `at` of file `c`, where some follow it: those of an append not
/// committed, to be cut off (which the caller does once `c` is not mapped), how many; where they
/// are not blocks, an error.
///
/// An append whose commit was written whole but for its footer before made a spacer block is cut
/// off too, not made: until then the file was the archive before (what a reader saw of it), and
/// what was not committed is not to be seen afterwards (spec, "Appending to an archive": the
/// trailing bytes removed).
fn tail(c: &[u8], at: Range<usize>, path: &Path) -> Result<usize, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    // (blocks after the footer, and its padding byte, as an append writes them)
    let mut e = at.end + (at.end - at.start) % 2;
    let ours = e >= c.len() || aqr_archive::block_at(c, e).is_some() || c.len() - e < 16;
    while let Some((_, end)) = aqr_archive::block_at(c, e) {
        e = end;
    }
    if !ours {
        return Err(err(&"bytes after the archive not of an append: not appended to"));
    }
    Ok(c.len() - at.end)
}

aqr_common::zopt! {
    /// Files of fewer bytes are archived again rather than imported from the archive appended to
    /// ([`reuse`]): an import takes about a hundred bytes (a formula block, its import's path and
    /// checksum), and the archive's file is decoded to tell it is the same.
    pub(crate) static REUSE_MIN: Opt<usize> = Opt::size("reuse-min", 1 << 10, "files of fewer bytes are archived again, not imported from the archive appended to");
}

/// The contents of `g` (what is to be appended to archive `o`) that the archive holds already,
/// marked to be imported from it ([`Gathered::imports`]): each of [`REUSE_MIN`] bytes at least,
/// of an entry of no forks, whose bytes are those of a content of the archive of the same size
/// and XXH64 (as its leaf block tells it), decoded to compare them (on up to `threads` threads).
/// The path imported is that of a file of the content as the archive is. What does not read or
/// decode is archived again.
fn reuse(g: &mut Gathered, o: &Opened, threads: usize) {
    use aqr_compress::Source;
    g.imports = vec![None; g.contents.len()];
    let min = REUSE_MIN.get().max(1) as u64;
    // the archive's contents by size and checksum, each with a path of a file of it
    let old_paths = paths(&o.old);
    // (by size and checksum: the content, and a path of a file of it)
    type Held<'a> = (usize, &'a [Vec<u8>]);
    let mut by: HashMap<(u64, u64), Held> = HashMap::new();
    for (k, e) in o.old.entries.iter().enumerate() {
        if let EntryNode::File(c) = e.node
            && let (Some(&size), Some(&Some(sum))) = (o.sizes.get(c), o.sums.get(c))
            && size >= min
        {
            by.entry((size, sum)).or_insert((c, &old_paths[k]));
        }
    }
    if by.is_empty() {
        return;
    }
    // the contents taken of entries of no forks, of a size of the archive's
    let sizes: std::collections::HashSet<u64> = by.keys().map(|k| k.0).collect();
    let mut forked = vec![false; g.contents.len()];
    g.tree.root.forks.iter().for_each(|f| forked[f.1] = true);
    for e in &g.tree.entries {
        if !e.extra.forks.is_empty() {
            e.extra.forks.iter().for_each(|f| forked[f.1] = true);
            if let EntryNode::File(c) = e.node {
                forked[c] = true;
            }
        }
    }
    let candidates: Vec<usize> =
        (0..g.contents.len()).filter(|&c| !forked[c] && sizes.contains(&g.contents[c].2)).collect();
    // (their checksums, each read)
    let found = aqr_common::pool::par_map(candidates.len(), threads, |k| {
        let c = candidates[k];
        let d = g.read(c).ok()?;
        by.get(&(d.len() as u64, aqr_archive::checksum(&d))).map(|&(old, path)| (c, old, path.to_vec()))
    });
    let found: Vec<(usize, usize, Vec<Vec<u8>>)> = found.into_iter().flatten().collect();
    if found.is_empty() {
        return;
    }
    // the archive's contents decoded, each compared with the files of it
    let mut of: HashMap<usize, Vec<usize>> = HashMap::new();
    found.iter().enumerate().for_each(|(k, f)| of.entry(f.1).or_default().push(k));
    // SAFETY: the archive is locked against other writers; where it changes all the same, its
    // checksums tell
    let Ok(c) = (unsafe { memmap2::Mmap::map(&o.prior.file) }) else { return };
    let a = &c[o.prior.at.start as usize..o.prior.at.end as usize];
    let decoder = crate::decompress::Decoder::new(threads);
    let Ok(archive) = aqr_archive::open(a, &decoder) else { return };
    let only: Vec<bool> = (0..archive.contents_len()).map(|c| of.contains_key(&c)).collect();
    let same = std::sync::Mutex::new(Vec::new());
    let _ = archive.contents_of(threads, Some(&only), |old, d| {
        for &k in &of[&old] {
            let (c, _, ref path) = found[k];
            if g.read(c).is_ok_and(|n| n[..] == d[..]) {
                same.lock().unwrap().push((c, aqr_archive::Imported::of(path.clone(), &d)));
            }
        }
        Ok(())
    });
    for (c, i) in same.into_inner().unwrap() {
        g.imports[c] = Some(i);
    }
}

aqr_common::zopt! {
    /// Files of fewer bytes are archived again whole rather than patched against their earlier
    /// version in the archive appended to ([`earlier`]): a patch takes some tens of bytes (a data
    /// pointer block, a formula block's Patch instruction), and the earlier version is read.
    pub(crate) static DELTA_MIN: Opt<usize> = Opt::size("delta:min", 4 << 10, "files of fewer bytes are archived whole, not patched against their earlier version in the archive appended to");
}

/// The earlier versions of the contents to append in the archive appended to ([`earlier`]):
/// what each is made of, and where its blocks are in `file`, read as they are needed. Not
/// mapped, as the file is cut as it is appended to; on Windows not read from the archive's file
/// either, which its lock keeps other handles from and whose position a read through its own
/// moves (under the writer's): copied to a file of their own first (the blocks pointed to alone,
/// compressed).
pub(crate) struct Earlier {
    file: fs::File,
    /// Where the blocks' ranges start in `file`.
    base: u64,
    sources: Vec<Option<Vec<aqr_archive::Sourced>>>,
    at: HashMap<usize, aqr_archive::ItemAt>,
}

impl Earlier {
    /// What the earlier version of content `c` is made of (empty where it is of a leaf data
    /// block, which no data pointer block points to), where it has one.
    pub(crate) fn sources(&self, c: usize) -> Option<Vec<aqr_archive::Sourced>> {
        self.sources.get(c).cloned().flatten()
    }

    /// The content of the block of item `item`, read and decoded.
    pub(crate) fn block(&self, item: usize) -> Option<aqr_formula::Bytes> {
        let at = self.at.get(&item)?;
        let read = |r: &Range<usize>| {
            let mut d = vec![0; r.len()];
            aqr_common::fsio::read_exact_at(&self.file, &mut d, self.base + r.start as u64).ok().map(|()| d)
        };
        let data = read(&at.data)?;
        let dictionary = match &at.dictionary {
            Some(r) => Some(read(r)?),
            None => None,
        };
        at.decode(&data, dictionary.as_deref()).ok().map(Into::into)
    }
}

/// The earlier versions of the contents of `g` (what is to be appended to archive `o`) at their
/// paths in the archive ([module](self)): of each file of [`DELTA_MIN`] bytes at least, of no
/// forks and not imported, that the archive holds a file at the path of, what that file is made
/// of (none of a file of a leaf data block, empty of one of no ranges of blocks to point to).
fn earlier(g: &Gathered, o: &Opened) -> Option<Earlier> {
    let min = DELTA_MIN.get().max(1) as u64;
    let (new_paths, old_paths) = (paths(&g.tree), paths(&o.old));
    let was: HashMap<&[Vec<u8>], usize> = old_paths.iter().enumerate().map(|(k, p)| (&p[..], k)).collect();
    let mut forked = vec![false; g.contents.len()];
    g.tree.root.forks.iter().for_each(|f| forked[f.1] = true);
    let mut of = vec![None; g.contents.len()];
    for (k, e) in g.tree.entries.iter().enumerate() {
        e.extra.forks.iter().for_each(|f| forked[f.1] = true);
        if let EntryNode::File(c) = e.node
            && e.extra.forks.is_empty()
            && g.contents[c].2 >= min
            && g.imports.get(c).is_none_or(Option::is_none)
            && let Some(&w) = was.get(&new_paths[k][..])
            && let EntryNode::File(old) = o.old.entries[w].node
            && o.old.entries[w].extra.forks.is_empty()
        {
            of[c] = Some(old);
        }
    }
    (0..of.len()).filter(|&c| forked[c]).for_each(|c| of[c] = None);
    if of.iter().all(Option::is_none) {
        return None;
    }
    // SAFETY: the archive is locked against other writers; where it changes all the same, its
    // checksums tell
    let c = unsafe { memmap2::Mmap::map(&o.prior.file) }.ok()?;
    let a = &c[o.prior.at.start as usize..o.prior.at.end as usize];
    let archive = aqr_archive::open(a, &aqr_archive::NoModules).ok()?;
    let mut only = vec![false; archive.contents_len()];
    of.iter().flatten().for_each(|&old| only[old] = true);
    let made = archive.content_sources(&only).ok()?;
    let sources: Vec<Option<Vec<aqr_archive::Sourced>>> =
        of.iter().map(|o| o.map(|old| made.get(old).cloned().flatten().unwrap_or_default())).collect();
    let mut at = HashMap::new();
    for s in sources.iter().flatten().flatten() {
        if let std::collections::hash_map::Entry::Vacant(v) = at.entry(s.item) {
            v.insert(archive.item_at(a, s.item).ok()?);
        }
    }
    #[cfg(unix)]
    let (file, base) = (o.prior.file.try_clone().ok()?, o.prior.at.start);
    #[cfg(not(unix))]
    let (file, base) = {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(aqr_common::fsio::temp_file("aqr-earlier").ok()?);
        let mut copied: HashMap<Range<usize>, Range<usize>> = HashMap::new();
        let mut len = 0;
        let mut copy = |r: &mut Range<usize>| -> Option<()> {
            let to = match copied.get(r) {
                Some(to) => to.clone(),
                None => {
                    f.write_all(a.get(r.clone())?).ok()?;
                    let to = len..len + r.len();
                    len = to.end;
                    copied.insert(r.clone(), to.clone());
                    to
                }
            };
            *r = to;
            Some(())
        };
        for i in at.values_mut() {
            copy(&mut i.data)?;
            if let Some(d) = &mut i.dictionary {
                copy(d)?;
            }
        }
        (f.into_inner().ok()?, 0)
    };
    Some(Earlier { file, base, sources, at })
}

/// The path of each entry of `t`, by its names.
pub fn paths(t: &Tree) -> Vec<Vec<Vec<u8>>> {
    let mut out: Vec<Vec<Vec<u8>>> = Vec::with_capacity(t.entries.len());
    for e in &t.entries {
        let mut p = e.parent.map_or_else(Vec::new, |q| out[q].clone());
        p.push(e.name.clone());
        out.push(p);
    }
    out
}

/// `g` left as what is to be appended to the archive of tree `old` (its contents of `sizes`):
/// whether anything is ([module](self)).
fn diff(g: &mut Gathered, old: &Tree, sizes: &[u64], sync: bool) -> bool {
    let (new_paths, old_paths) = (paths(&g.tree), paths(old));
    let was: HashMap<&[Vec<u8>], usize> = old_paths.iter().enumerate().map(|(k, p)| (&p[..], k)).collect();
    let is: HashMap<&[Vec<u8>], usize> = new_paths.iter().enumerate().map(|(k, p)| (&p[..], k)).collect();
    let n = g.tree.entries.len();
    let mut taken = vec![false; n];
    for (k, e) in g.tree.entries.iter().enumerate() {
        let before = was.get(&new_paths[k][..]).map(|&o| &old.entries[o]);
        taken[k] = match (&e.node, before.map(|b| &b.node)) {
            (_, None) => true,
            // (a file archived as another, `--lossy`, by the size it was)
            (&EntryNode::File(c), Some(&EntryNode::File(o))) => {
                let was = aqr_compress::lossy::Mark::of(&before.unwrap().extra.extensions).map(|m| m.size);
                g.contents[c].2 != was.or(sizes.get(o).copied()).unwrap_or(u64::MAX)
                    || e.extra.mtime != before.unwrap().extra.mtime
            }
            (EntryNode::Dir, Some(EntryNode::Dir)) => false,
            (a, Some(b)) => a != b,
        };
    }
    // the directories on the way, and whether each is taken for itself
    let own = taken.clone();
    for k in (0..n).rev() {
        if taken[k]
            && let Some(p) = g.tree.entries[k].parent
        {
            taken[p] = true;
        }
    }
    // synchronizing, what the archive holds and the inputs do not, at the top of each such
    // subtree (the directory it is in still a directory; else it is taken away or replaced)
    let mut gone: Vec<(Option<usize>, Vec<u8>)> = Vec::new();
    if sync {
        for (o, p) in old_paths.iter().enumerate() {
            if is.contains_key(&p[..]) {
                continue;
            }
            let up = match old.entries[o].parent {
                None => None,
                Some(q) => match is.get(&old_paths[q][..]) {
                    Some(&k) if matches!(g.tree.entries[k].node, EntryNode::Dir) => Some(k),
                    _ => continue,
                },
            };
            if let Some(k) = up {
                taken[k] = true;
                let mut q = g.tree.entries[k].parent;
                while let Some(j) = q {
                    taken[j] = true;
                    q = g.tree.entries[j].parent;
                }
            }
            gone.push((up, old.entries[o].name.clone()));
        }
    }
    if !taken.iter().any(|&t| t) && gone.is_empty() {
        return false;
    }
    // the tree of what is taken, its contents numbered anew
    let mut contents = Vec::new();
    let mut number: HashMap<usize, usize> = HashMap::new();
    let mut content = |c: usize, contents: &mut Vec<(std::path::PathBuf, Vec<u8>, u64)>| {
        *number.entry(c).or_insert_with(|| {
            contents.push(g.contents[c].clone());
            contents.len() - 1
        })
    };
    let mut at = vec![None; n];
    let mut entries: Vec<Entry> = Vec::new();
    for k in (0..n).filter(|&k| taken[k]) {
        let e = &g.tree.entries[k];
        // (a directory there already, taken on the way: its metadata kept)
        let keep = !own[k] && was.contains_key(&new_paths[k][..]);
        let mut extra = if keep { Extra::default() } else { e.extra.clone() };
        extra.forks.iter_mut().for_each(|f| f.1 = content(f.1, &mut contents));
        let node = match e.node {
            EntryNode::File(c) => EntryNode::File(content(c, &mut contents)),
            ref other => other.clone(),
        };
        at[k] = Some(entries.len());
        let parent = e.parent.map(|p| at[p].expect("a directory on the way taken"));
        entries.push(Entry { parent, name: e.name.clone(), node, extra });
    }
    for (up, name) in gone {
        let parent = up.map(|k| at[k].expect("a directory taken"));
        entries.push(Entry::tombstone(parent, name));
    }
    let mut root = g.tree.root.clone();
    root.forks.iter_mut().for_each(|f| f.1 = content(f.1, &mut contents));
    // (the kinds the attributes tell, of the contents numbered anew)
    if let Some(kinds) = &g.kinds {
        let mut was = vec![0; contents.len()];
        number.iter().for_each(|(&old, &new)| was[new] = old);
        g.kinds = Some(was.iter().map(|&c| kinds[c]).collect());
    }
    g.tree = Tree { root, entries };
    g.contents = contents;
    true
}

/// `g` left as what an overlay archive of the inputs is to give the base `b` (`-c --base`): what
/// differs from it, as appending judges it ([module](self)), and what it does not hold taken
/// away by tombstones where synchronizing (`-s`); the files of the bytes of a file of the base
/// imported from it ([`reuse_base`]). The base is read as the inputs are (`--base`:
/// its metadata, without its files' bytes; `-x` and `-L` as they do to the inputs), or as the
/// tree of a standalone archive (`--base-archive`). An error where nothing differs: an overlay
/// archive of no entry is not made (spec, S34).
pub(crate) fn overlay(a: &crate::Args, b: &crate::args::BaseGiven, g: &mut Gathered) -> Result<(), String> {
    use crate::args::BaseGiven;
    let base_err = |p: &Path, e: &dyn std::fmt::Display| {
        crate::exit::note(crate::exit::Code::Base);
        format!("{} (the base): {e}", p.display())
    };
    let sync = a.append() == Some(crate::args::Append::Sync);
    let nothing = || Err("nothing differs from the base (an overlay archive of nothing is not made)".into());
    match b {
        BaseGiven::Path(p) => {
            let m = fs::metadata(p).map_err(|e| base_err(p, &e))?;
            if !m.is_dir() {
                return Err(base_err(p, &"not a directory (an overlay archive of a single file is not made here)"));
            }
            let mapper = crate::Mapper::new().map_err(|e| format!("files not to be mapped: {e}"))?;
            let mut base = Gathered::new(mapper, a.preserve).unmarked(true);
            let (paths, renames) = ([p.clone()], [None]);
            let inputs = crate::args::Inputs { paths: &paths, given: &paths, renames: &renames };
            crate::gather::gather_listed(a, inputs, &mut base).map_err(|e| base_err(p, &e))?;
            if !a.quiet {
                base.skipped.iter().for_each(|s| eprintln!("skipped {s} (the base)"));
            }
            let sizes: Vec<u64> = base.contents.iter().map(|c| c.2).collect();
            if !diff(g, &base.tree, &sizes, sync) {
                return nothing();
            }
            // (the base's files of a size of a file to archive read, for their checksums)
            let wanted = wanted_sizes(g);
            let sums = aqr_common::pool::par_map(sizes.len(), a.opt.threads, |c| {
                use aqr_compress::Source;
                (wanted.contains(&sizes[c]) && sizes[c] > 0)
                    .then(|| base.read(c).ok().map(|d| aqr_archive::checksum(&d)))
                    .flatten()
            });
            let read = |only: &[bool], f: &(dyn Fn(usize, &[u8]) + Sync)| {
                use aqr_compress::Source;
                let cs: Vec<usize> = (0..only.len()).filter(|&c| only[c]).collect();
                aqr_common::pool::par_map(cs.len(), a.opt.threads, |k| {
                    if let Ok(d) = base.read(cs[k]) {
                        f(cs[k], &d);
                    }
                });
            };
            reuse_base(g, &base.tree, &sizes, &sums, &read, a.opt.threads);
        }
        BaseGiven::Archive(p) => {
            let c = crate::map_archive(p, &"reading").map_err(|e| base_err(p, &e))?;
            let sealed = aqr_archive::envelope::is_encrypted(&c);
            let decrypted = match sealed {
                true => Some(crate::decrypt(&c, p, a.opt.threads).map_err(|e| base_err(p, &e))?.0),
                false => None,
            };
            let payload = match decrypted.as_deref() {
                Some(d) => d,
                None => crate::located(&c, p, a.quiet),
            };
            if payload.starts_with(&aqr_archive::OVERLAY_HEADER_MAGIC) {
                return Err(base_err(p, &"an overlay archive, not the value of one"));
            }
            let archive = match sealed {
                true => aqr_archive::open_payload(payload, &crate::registry::NoModules),
                false => aqr_archive::open(payload, &crate::registry::NoModules),
            }
            .map_err(|e| base_err(p, &e))?;
            let old =
                archive.tree().cloned().ok_or_else(|| base_err(p, &"an archive of a single file, not of paths"))?;
            let sizes: Vec<u64> = (0..archive.contents_len()).map(|c| archive.content_size(c).unwrap_or(0)).collect();
            if !diff(g, &old, &sizes, sync) {
                return nothing();
            }
            let sums = archive.content_sums().unwrap_or_default();
            // (decoded with the modules, as the base is read through them)
            let decoder = crate::decompress::Decoder::new(a.opt.threads);
            let decoding = match sealed {
                true => aqr_archive::open_payload(payload, &decoder),
                false => aqr_archive::open(payload, &decoder),
            };
            if let Ok(decoding) = decoding {
                let read = |only: &[bool], f: &(dyn Fn(usize, &[u8]) + Sync)| {
                    let _ = decoding.contents_of(a.opt.threads, Some(only), |c, d| {
                        f(c, &d);
                        Ok(())
                    });
                };
                reuse_base(g, &old, &sizes, &sums, &read, a.opt.threads);
            }
        }
    }
    Ok(())
}

/// The base's contents read ([`reuse_base`]): those marked, each given to the function with its
/// number.
type BaseReader<'a> = dyn Fn(&[bool], &(dyn Fn(usize, &[u8]) + Sync)) + 'a;

/// The sizes of the contents of `g` that may be imported ([`REUSE_MIN`] bytes at least, of no
/// forks).
fn wanted_sizes(g: &Gathered) -> std::collections::HashSet<u64> {
    let min = REUSE_MIN.get().max(1) as u64;
    let forked = forked(g);
    (0..g.contents.len()).filter(|&c| !forked[c] && g.contents[c].2 >= min).map(|c| g.contents[c].2).collect()
}

/// Whether each content of `g` is of an entry of forks (or one).
fn forked(g: &Gathered) -> Vec<bool> {
    let mut forked = vec![false; g.contents.len()];
    g.tree.root.forks.iter().for_each(|f| forked[f.1] = true);
    for e in &g.tree.entries {
        if !e.extra.forks.is_empty() {
            e.extra.forks.iter().for_each(|f| forked[f.1] = true);
            if let EntryNode::File(c) = e.node {
                forked[c] = true;
            }
        }
    }
    forked
}

/// The files of `g` (what an overlay archive is to give a base of tree `old`, its contents of
/// `sizes` and of the checksums `sums`) of the bytes of a file of the base, marked to be imported
/// from it ([`Gathered::imports`], external imports): each of [`REUSE_MIN`] bytes at least, of no
/// forks, the file of the base at its path taken where it is of those bytes (a file of which
/// only the modification time changed), else any (one moved, renamed or copied). The base's
/// files are read through `read` (the contents of those `only` marks, each given to the
/// function), and compared with those of `g`.
fn reuse_base(g: &mut Gathered, old: &Tree, sizes: &[u64], sums: &[Option<u64>], read: &BaseReader, threads: usize) {
    use aqr_compress::Source;
    g.imports = vec![None; g.contents.len()];
    let min = REUSE_MIN.get().max(1) as u64;
    let old_paths = paths(old);
    // the base's contents by size and checksum, each with a path of a file of it; and by path
    type Held<'a> = (usize, &'a [Vec<u8>]);
    let mut by: HashMap<(u64, u64), Held> = HashMap::new();
    let mut at: HashMap<&[Vec<u8>], usize> = HashMap::new();
    for (k, e) in old.entries.iter().enumerate() {
        if let EntryNode::File(c) = e.node
            && let (Some(&size), Some(&Some(sum))) = (sizes.get(c), sums.get(c))
            && size >= min
        {
            by.entry((size, sum)).or_insert((c, &old_paths[k]));
            at.insert(&old_paths[k], c);
        }
    }
    if by.is_empty() {
        return;
    }
    // the contents of `g` taken of entries of no forks, of a size of the base's, each at a path
    let new_paths = paths(&g.tree);
    let mut path_of: Vec<Option<&[Vec<u8>]>> = vec![None; g.contents.len()];
    for (k, e) in g.tree.entries.iter().enumerate() {
        if let EntryNode::File(c) = e.node {
            path_of[c].get_or_insert(&new_paths[k]);
        }
    }
    let held: std::collections::HashSet<u64> = by.keys().map(|k| k.0).collect();
    let forked = forked(g);
    let candidates: Vec<usize> =
        (0..g.contents.len()).filter(|&c| !forked[c] && held.contains(&g.contents[c].2)).collect();
    // (their checksums, each read: the base's file at the same path first)
    let found = aqr_common::pool::par_map(candidates.len(), threads, |k| {
        let c = candidates[k];
        let d = g.read(c).ok()?;
        let key = (d.len() as u64, aqr_archive::checksum(&d));
        let same = path_of[c].and_then(|p| at.get(p)).filter(|&&o| sizes[o] == key.0 && sums[o] == Some(key.1));
        match same {
            Some(&o) => Some((c, o, path_of[c].unwrap().to_vec())),
            None => by.get(&key).map(|&(o, path)| (c, o, path.to_vec())),
        }
    });
    let found: Vec<(usize, usize, Vec<Vec<u8>>)> = found.into_iter().flatten().collect();
    if found.is_empty() {
        return;
    }
    // the base's contents read, each compared with the files of it
    let mut of: HashMap<usize, Vec<usize>> = HashMap::new();
    found.iter().enumerate().for_each(|(k, f)| of.entry(f.1).or_default().push(k));
    let only: Vec<bool> = (0..sizes.len()).map(|c| of.contains_key(&c)).collect();
    let same = std::sync::Mutex::new(Vec::new());
    read(&only, &|old, d| {
        for &k in &of[&old] {
            let (c, _, ref path) = found[k];
            if g.read(c).is_ok_and(|n| n[..] == d[..]) {
                same.lock().unwrap().push((c, aqr_archive::Imported::of(path.clone(), d).external()));
            }
        }
    });
    for (c, i) in same.into_inner().unwrap() {
        g.imports[c] = Some(i);
    }
}
