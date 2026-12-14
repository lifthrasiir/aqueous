use super::*;

/// A segment as its metadata block tells it, for the archive to be written again segment by
/// segment: its tree, `segment-status` and `journal`.
#[derive(Clone)]
pub(crate) struct SegmentInfo {
    pub tree: SegmentTree,
    pub status: Status,
    pub journal: Journal,
    pub archive: ArchiveExtra,
}

/// The tree of a segment as its metadata block tells it (spec, "Interpreting a segment"), before
/// it is merged into those of the segments before it ([`merge`]).
#[derive(Clone)]
pub(crate) struct SegmentTree {
    /// The entries (but tombstones), their contents numbered among those of the segment.
    pub tree: Tree,
    /// Of each content: its leaf (among all of the archive), its output and its size.
    pub refs: Vec<(usize, usize, u64)>,
    /// Whether the root and each entry (by index, after the root's) has an entry extra (not null).
    pub given: Vec<bool>,
    /// The tombstones: the directory each is in (by index, or the root) and its name.
    pub tombstones: Vec<(Option<usize>, Vec<u8>)>,
}

/// An entry of a segment, among those given to `resolve`: the segment (by index) and the
/// entry (by its index among the segment's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Origin {
    pub segment: usize,
    pub entry: usize,
}

/// What became of an entry of a segment, segments merged (spec, "Merging segments"), where it
/// is not in the tree as it is: each by the entry that did it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// Replaced by an entry of its name (a directory by one not a directory, and anything else
    /// by anything but a tombstone).
    Replaced(Origin),
    /// Taken away by a tombstone.
    Removed(Origin),
    /// A directory merged into a later one of its name, which took its place (and its extra,
    /// where it has one); what became of that is that of the later one.
    Merged(Origin),
    /// Taken away with a directory above it, by that directory's entry (its own fate telling
    /// why).
    WithAncestor(Origin),
}

/// An entry of a segment as [`resolve`] takes it.
pub(crate) struct Shape<'a> {
    /// The directory it is in (by its index among the segment's), or the root.
    pub parent: Option<usize>,
    pub name: &'a [u8],
    pub kind: Kind,
    /// Whether it has an entry extra (not null).
    pub given: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Dir,
    Tombstone,
    /// Anything else: a file, a link, a special file.
    Other,
}

/// Segments merged ([`resolve`]): the tree as it is, each entry by the entries of the segments
/// it is of.
pub(crate) struct Resolved {
    /// The segment whose root extra the root has (none: no segment has one).
    pub root: Option<usize>,
    /// The entries, each after its parent.
    pub entries: Vec<Resolution>,
}

pub(crate) struct Resolution {
    /// The directory it is in (by index in [`Resolved::entries`]), or the root.
    pub parent: Option<usize>,
    /// The entry it is (the latest of a directory merged), and the one whose extra it has: of
    /// a directory the latest of those merged with one (else the first), of anything else its
    /// own.
    pub node: Origin,
    pub extra: Origin,
}

/// The entries of segments `segments` (each entry after its parent; `roots` telling whether each
/// segment's root has an entry extra) merged, in their order (spec, "Merging segments"): a
/// directory merges with one of its name before it, its extra replaced only where it has one;
/// any other entry replaces what had its name, a directory with all under it; a tombstone takes
/// away what has its name. `dropped` is told of each entry not in the tree as it is, and why.
pub(crate) fn resolve(roots: &[bool], segments: &[Vec<Shape>], dropped: &mut dyn FnMut(Origin, Fate)) -> Resolved {
    struct Made {
        parent: Option<usize>,
        node: Origin,
        extra: Origin,
        dir: bool,
        alive: bool,
        /// The entry made in its place, which replaced it (children are an ordered map: a key
        /// set again keeps its place).
        by: Option<usize>,
        /// Whether it replaced one, in whose place it goes.
        replaces: bool,
    }
    // the entries made, in their order: each after its parent
    let mut made: Vec<Made> = Vec::new();
    // by directory made (or the root) and name, the entry there
    let mut at: HashMap<(Option<usize>, &[u8]), usize> = HashMap::new();
    let mut root = None;
    for (s, shapes) in segments.iter().enumerate() {
        if roots[s] {
            root = Some(s);
        }
        // by the segment's entry, the entry made or merged into (none: a tombstone)
        let mut index: Vec<Option<usize>> = Vec::with_capacity(shapes.len());
        for (i, sh) in shapes.iter().enumerate() {
            let o = Origin { segment: s, entry: i };
            let parent = sh.parent.map(|p| index[p].expect("a directory"));
            let key = (parent, sh.name);
            if sh.kind == Kind::Tombstone {
                if let Some(x) = at.remove(&key) {
                    made[x].alive = false;
                    dropped(made[x].node, Fate::Removed(o));
                }
                index.push(None);
                continue;
            }
            let existing = at.get(&key).copied();
            if sh.kind == Kind::Dir
                && let Some(x) = existing.filter(|&x| made[x].dir)
            {
                dropped(made[x].node, Fate::Merged(o));
                made[x].node = o;
                if sh.given {
                    made[x].extra = o;
                }
                index.push(Some(x));
                continue;
            }
            if let Some(x) = existing {
                made[x].alive = false;
                made[x].by = Some(made.len());
                dropped(made[x].node, Fate::Replaced(o));
            }
            at.insert(key, made.len());
            index.push(Some(made.len()));
            let (dir, replaces) = (sh.kind == Kind::Dir, existing.is_some());
            made.push(Made { parent, node: o, extra: o, dir, alive: true, by: None, replaces });
        }
    }
    // those left (not taken away, nor under one taken away)
    let mut new = vec![None; made.len()];
    // (by entry made, the nearest of it and those above it taken away)
    let mut gone: Vec<Option<usize>> = vec![None; made.len()];
    let mut entries = Vec::new();
    // each in the place of those it replaced (after its parent all the same: the parent of
    // what it replaced, made before it)
    let order =
        (0..made.len()).filter(|&k| !made[k].replaces).flat_map(|k| std::iter::successors(Some(k), |&j| made[j].by));
    for k in order {
        let m = &made[k];
        let above = m.parent.and_then(|p| gone[p]);
        gone[k] = if m.alive { above } else { Some(k) };
        match above {
            _ if !m.alive => {}
            Some(a) => dropped(m.node, Fate::WithAncestor(made[a].node)),
            None => {
                new[k] = Some(entries.len());
                let parent = m.parent.map(|p| new[p].expect("kept"));
                entries.push(Resolution { parent, node: m.node, extra: m.extra });
            }
        }
    }
    Resolved { root, entries }
}

/// The trees of the segments of an archive, in their order, merged ([`resolve`]), with their
/// contents as one: those of the files left in the tree alone, in their order. Link groups of a
/// segment's own (not negative) are renumbered apart from those of the other segments, those of
/// the first segment kept as they are.
pub(crate) fn merge(mut trees: Vec<SegmentTree>) -> (Tree, Vec<(usize, usize, u64)>) {
    let roots: Vec<bool> = trees.iter().map(|t| t.given[0]).collect();
    let shapes: Vec<Vec<Shape>> = (trees.iter())
        .map(|t| {
            let entries = t.tree.entries.iter().enumerate().map(|(i, e)| Shape {
                parent: e.parent,
                name: &e.name,
                kind: if e.node == EntryNode::Dir { Kind::Dir } else { Kind::Other },
                given: t.given[i + 1],
            });
            let tombstones = (t.tombstones.iter()).map(|(parent, name)| Shape {
                parent: *parent,
                name,
                kind: Kind::Tombstone,
                given: false,
            });
            entries.chain(tombstones).collect()
        })
        .collect();
    let r = resolve(&roots, &shapes, &mut |_, _| {});
    drop(shapes);
    // the contents and link groups of each segment renumbered among those of all
    let mut refs = Vec::new();
    // (the first link group free for those of a segment's own after the first)
    let own = |t: &Tree| t.entries.iter().filter_map(|e| e.extra.link_group).filter(|&g| g >= 0).max();
    let mut free = trees.first().and_then(|t| own(&t.tree)).map_or(0, |g| g + 1);
    for (s, st) in trees.iter_mut().enumerate() {
        let first = refs.len();
        refs.append(&mut st.refs);
        let mut groups = HashMap::new();
        let mut renumber = |x: &mut Extra| {
            for f in &mut x.forks {
                f.1 += first;
            }
            if s > 0
                && let Some(g) = x.link_group.filter(|&g| g >= 0)
            {
                x.link_group = Some(*groups.entry(g).or_insert_with(|| {
                    free += 1;
                    free - 1
                }));
            }
        };
        if st.given[0] {
            renumber(&mut st.tree.root);
        }
        for e in &mut st.tree.entries {
            renumber(&mut e.extra);
            if let EntryNode::File(c) = &mut e.node {
                *c += first;
            }
        }
    }
    let root = r.root.map(|s| std::mem::take(&mut trees[s].tree.root)).unwrap_or_default();
    let mut tree = Tree { root, entries: Vec::with_capacity(r.entries.len()) };
    for m in r.entries {
        let e = &mut trees[m.node.segment].tree.entries[m.node.entry];
        let (name, node) = (std::mem::take(&mut e.name), std::mem::replace(&mut e.node, EntryNode::Dir));
        let extra = std::mem::take(&mut trees[m.extra.segment].tree.entries[m.extra.entry].extra);
        tree.entries.push(Entry { parent: m.parent, name, node, extra });
    }
    drop(trees);
    // the contents the files left take
    let mut taken = vec![None; refs.len()];
    let mut kept = Vec::new();
    let mut take = |c: &mut usize| {
        *c = *taken[*c].get_or_insert_with(|| {
            kept.push(refs[*c]);
            kept.len() - 1
        });
    };
    for x in std::iter::once(&mut tree.root).chain(tree.entries.iter_mut().map(|e| &mut e.extra)) {
        x.forks.iter_mut().for_each(|f| take(&mut f.1));
    }
    for e in &mut tree.entries {
        if let EntryNode::File(c) = &mut e.node {
            take(c);
        }
    }
    (tree, kept)
}

/// A path an overlay archive clears of its base ([`crate::Archive::overlay_cleared`]): its
/// names, and whether a tombstone is there (else a node other than a directory).
pub type Cleared = (Vec<Vec<u8>>, bool);

/// The paths a segment gives (spec, "Interpreting an archive"), of an overlay archive: those
/// of its nodes, of any kind, a tombstone among them; and a path under one of them other than a
/// directory. The root is given by every segment of a metadata block.
pub(crate) struct Given {
    nodes: std::collections::HashSet<Vec<Vec<u8>>>,
    /// Those of nodes other than directories (and tombstones, told so), in the order of the
    /// entries (the tombstones after).
    other: Vec<Cleared>,
    other_set: std::collections::HashSet<Vec<Vec<u8>>>,
}

impl Given {
    pub(crate) fn of(t: &SegmentTree) -> Given {
        let mut paths: Vec<Vec<Vec<u8>>> = Vec::with_capacity(t.tree.entries.len());
        let path_of = |paths: &[Vec<Vec<u8>>], parent: Option<usize>, name: &[u8]| {
            let mut p = parent.map_or_else(Vec::new, |d| paths[d].clone());
            p.push(name.to_vec());
            p
        };
        let mut other = Vec::new();
        for e in &t.tree.entries {
            let p = path_of(&paths, e.parent, &e.name);
            if !matches!(e.node, EntryNode::Dir) {
                other.push((p.clone(), false));
            }
            paths.push(p);
        }
        for (parent, name) in &t.tombstones {
            other.push((path_of(&paths, *parent, name), true));
        }
        let mut nodes: std::collections::HashSet<_> = paths.into_iter().collect();
        nodes.extend(other.iter().map(|o| o.0.clone()));
        nodes.insert(Vec::new());
        let other_set = other.iter().map(|o| o.0.clone()).collect();
        Given { nodes, other, other_set }
    }

    /// Whether path `path` is given.
    pub(crate) fn gives(&self, path: &[Vec<u8>]) -> bool {
        self.nodes.contains(path) || (1..path.len()).any(|n| self.other_set.contains(&path[..n]))
    }

    /// The paths of the nodes other than directories, and whether each is of a tombstone.
    pub(crate) fn cleared(self) -> Vec<Cleared> {
        self.other
    }
}
