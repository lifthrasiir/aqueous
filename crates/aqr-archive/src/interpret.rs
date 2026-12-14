//! The archive value of an archive (spec, "Archive model"), as the conformance suite writes it
//! (`conformance/case.cddl`, `archive-value`): CBOR made by [`archive_value`], shown in EDN by
//! [`edn`].
//!
//! The archive is interpreted as [`super::open`] interprets it, its failures the archive's; what
//! the decoder's tree doesn't keep is taken from the segments [`inspect`]ed, by the path of each
//! node: the entry extras as they are encoded (or null), the fork names as the items they are,
//! the data of unknown nodes. Every map is in its order in the archive value: the children of a
//! directory as the decoder's tree has them, an extra's members as they are encoded.

use std::collections::HashMap;

use super::cbor::{head, int};
use super::inspect::{self, Node, Origin, State};
use super::tree::{self, FORKS, JOURNAL, SEGMENT_STATUS, count, ended, head_of, skip};
use super::{Decoded, EntryNode, Runner, Tree, Value, invalid};

/// The archive value of archive `c` (the payload of an encrypted archive where `sealed`), its
/// modules run by `runner` on up to `threads` threads, as CBOR: a map of `root` and, where it
/// is not empty, `extra`; each node a map of what it has (`children`, `content`, `target`,
/// `kind` and `device`, `kind` and `data`; `link_group`, `extra` and `forks` where not null or
/// empty). Link groups are numbers, apart for those apart.
pub fn archive_value(c: &[u8], sealed: bool, runner: &dyn Runner, threads: usize) -> Decoded<Vec<u8>> {
    Ok(own_value(c, sealed, runner, threads)?.0)
}

/// [`archive_value`] of an overlay archive `c` applied to the base whose archive value is
/// `base` (as [`archive_value`] makes it), its external imports read from `runner`'s base
/// ([`super::Runner::base`], which is to hold the same files): the base's value, cleared where
/// the archive's segments clear it, the archive's merged into it ([`overlaid`]). Of a
/// standalone archive, its own value (a base changes nothing).
pub fn overlay_value(c: &[u8], sealed: bool, runner: &dyn Runner, threads: usize, base: &[u8]) -> Decoded<Vec<u8>> {
    let (own, cleared) = own_value(c, sealed, runner, threads)?;
    match cleared {
        Some(cleared) => overlaid(base, &own, &cleared),
        None => Ok(own),
    }
}

/// The archive value of `value` ([`archive_value`]'s CBOR), of its nodes and contents alone: no
/// extra, link group or fork (as of a base read from a file system, whose metadata is not
/// compared: `aqr -Z interpret --base PATH`). Each directory's children in the order of its
/// entries.
pub fn bare_value(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    head(&mut out, 5, 1);
    text(&mut out, "root");
    match value {
        Value::File(d) => {
            head(&mut out, 5, 1);
            text(&mut out, "content");
            bytes(&mut out, d);
        }
        Value::Tree(t, contents) => {
            let mut children: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
            for (k, e) in t.entries.iter().enumerate() {
                children.entry(e.parent).or_default().push(k);
            }
            bare_node(&mut out, t, contents, &children, None);
        }
    }
    out
}

fn bare_node(
    out: &mut Vec<u8>,
    t: &Tree,
    contents: &[Vec<u8>],
    children: &HashMap<Option<usize>, Vec<usize>>,
    k: Option<usize>,
) {
    let node = k.map_or(&EntryNode::Dir, |k| &t.entries[k].node);
    let device = matches!(node, EntryNode::Device { .. } | EntryNode::Special(_));
    head(out, 5, 1 + device as u64);
    match node {
        EntryNode::Dir => {
            text(out, "children");
            let of = children.get(&k).map_or(&[][..], Vec::as_slice);
            head(out, 5, of.len() as u64);
            for &c in of {
                encoded_name(out, &t.entries[c].name);
                bare_node(out, t, contents, children, Some(c));
            }
        }
        EntryNode::File(c) => {
            text(out, "content");
            bytes(out, &contents[*c]);
        }
        EntryNode::Link(target) => {
            text(out, "target");
            encoded_name(out, target);
        }
        EntryNode::Fifo => {
            text(out, "kind");
            text(out, "fifo");
        }
        EntryNode::Device { block, major, minor } => {
            text(out, "kind");
            text(out, if *block { "block-device" } else { "char-device" });
            text(out, "device");
            head(out, 4, 2);
            head(out, 0, *major);
            head(out, 0, *minor);
        }
        EntryNode::Special(kind) => {
            text(out, "kind");
            head(out, 0, *kind);
            text(out, "data");
            bytes(out, &[]);
        }
    }
}

/// [`archive_value`], and what the archive clears of its base where it is an overlay archive
/// ([`super::Archive::overlay_cleared`]).
fn own_value(
    c: &[u8],
    sealed: bool,
    runner: &dyn Runner,
    threads: usize,
) -> Decoded<(Vec<u8>, Option<Vec<tree::Cleared>>)> {
    let a = match sealed {
        true => super::open_payload(c, runner)?,
        false => super::open(c, runner)?,
    };
    let value = a.value(threads)?;
    let cleared = a.overlay_cleared().map(<[_]>::to_vec);
    drop(a);
    let own = match value {
        Value::File(d) => written(c, sealed, None, &[Some(d)], runner),
        Value::Tree(t, contents) => {
            written(c, sealed, Some(&t), &contents.into_iter().map(Some).collect::<Vec<_>>(), runner)
        }
    }?;
    Ok((own, cleared))
}

/// An archive value as CBOR ([`archive_value`]), its maps read to be changed: a map of its
/// pairs (each key as it is encoded), anything else as it is encoded.
#[derive(Clone)]
enum V {
    Raw(Vec<u8>),
    Map(Vec<(Vec<u8>, V)>),
}

impl V {
    fn read(d: &[u8], at: &mut usize) -> Decoded<V> {
        let start = *at;
        let (major, _, arg) = head_of(d, &mut at.clone())?;
        if major == 5
            && let Some(n) = arg
        {
            head_of(d, at)?;
            let mut pairs = Vec::new();
            for _ in 0..n {
                let k = *at;
                skip(d, at, 1)?;
                let key = d[k..*at].to_vec();
                pairs.push((key, V::read(d, at)?));
            }
            return Ok(V::Map(pairs));
        }
        skip(d, at, 1)?;
        Ok(V::Raw(d[start..*at].to_vec()))
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            V::Raw(d) => out.extend_from_slice(d),
            V::Map(pairs) => {
                head(out, 5, pairs.len() as u64);
                for (k, v) in pairs {
                    out.extend_from_slice(k);
                    v.write(out);
                }
            }
        }
    }

    fn get(&self, key: &[u8]) -> Option<&V> {
        match self {
            V::Map(p) => p.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            V::Raw(_) => None,
        }
    }

    fn get_mut(&mut self, key: &[u8]) -> Option<&mut V> {
        match self {
            V::Map(p) => p.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            V::Raw(_) => None,
        }
    }

    /// Of a map, `key` set to `v`: in its place where it is there, else after the others.
    fn set(&mut self, key: &[u8], v: V) {
        if let V::Map(p) = self {
            match p.iter_mut().find(|(k, _)| k == key) {
                Some(e) => e.1 = v,
                None => p.push((key.to_vec(), v)),
            }
        }
    }

    fn remove(&mut self, key: &[u8]) {
        if let V::Map(p) = self {
            p.retain(|(k, _)| k != key);
        }
    }
}

/// A key of the maps of an archive value.
fn key(t: &str) -> Vec<u8> {
    let mut out = Vec::new();
    text(&mut out, t);
    out
}

/// The archive value of an overlay archive applied to a base (spec, "Interpreting an
/// archive"), of the base's value `base` and the archive's own `own` (its segments merged among
/// themselves), CBOR as [`archive_value`] makes them, and the paths its segments clear
/// (`cleared`, [`super::Archive::overlay_cleared`]), in order: a node replaced by one not a
/// directory in its place (all under it gone), a tombstone's taken away. The archive's tree is
/// then merged into what is left as segments merge: a directory into one of its name (its extra
/// replaced where it has one), anything else in place of what has its name, or after the
/// others. An archive of no metadata block (a single file) replaces its base whole.
pub fn overlaid(base: &[u8], own: &[u8], cleared: &[tree::Cleared]) -> Decoded<Vec<u8>> {
    let (base, own) = (V::read(base, &mut 0)?, V::read(own, &mut 0)?);
    let (root, children, extra) = (key("root"), key("children"), key("extra"));
    let own_root = own.get(&root).cloned().ok_or_else(|| super::Failure::Invalid("no root".into()))?;
    if own_root.get(&children).is_none() {
        let mut out = Vec::new();
        own.write(&mut out);
        return Ok(out);
    }
    let mut result = match base.get(&root) {
        Some(r) if r.get(&children).is_some() => r.clone(),
        _ => V::Map(vec![(children.clone(), V::Map(Vec::new()))]),
    };
    // (a node other than a directory in the place of what is there, of no matter which: told
    // apart from a directory by having no children)
    let placeholder = V::Map(Vec::new());
    for (path, tombstone) in cleared {
        let Some((last, dirs)) = path.split_last() else { continue };
        let mut dir = Some(&mut result);
        for name in dirs {
            dir = dir.and_then(|d| d.get_mut(&children)).and_then(|c| c.get_mut(&name_key(name)));
        }
        let Some(c) = dir.and_then(|d| d.get_mut(&children)) else { continue };
        let k = name_key(last);
        match tombstone {
            true => c.remove(&k),
            false if c.get(&k).is_some() => c.set(&k, placeholder.clone()),
            false => {}
        }
    }
    merge(&mut result, &own_root, &children, &extra);
    let mut archive_extra = base.get(&extra).cloned().unwrap_or(V::Map(Vec::new()));
    if let Some(V::Map(pairs)) = own.get(&extra) {
        for (k, v) in pairs {
            archive_extra.set(k, v.clone());
        }
    }
    let mut value = V::Map(vec![(root, result)]);
    if matches!(&archive_extra, V::Map(p) if !p.is_empty()) {
        value.set(&extra, archive_extra);
    }
    let mut out = Vec::new();
    value.write(&mut out);
    Ok(out)
}

/// An entry name as a key of `children` ([`encoded_name`]).
fn name_key(name: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encoded_name(&mut out, name);
    out
}

/// Directory `later` merged into directory `into` ([`overlaid`]): its extra (and forks) where
/// it has one, each child in turn.
fn merge(into: &mut V, later: &V, children: &[u8], extra: &[u8]) {
    let forks = key("forks");
    if later.get(extra).is_some() {
        into.set(extra, later.get(extra).cloned().expect("there"));
        match later.get(&forks) {
            Some(f) => into.set(&forks, f.clone()),
            None => into.remove(&forks),
        }
    }
    let Some(V::Map(own)) = later.get(children) else { return };
    let Some(c) = into.get_mut(children) else { return };
    for (name, node) in own {
        match node.get(children) {
            Some(_) => {
                if c.get(name).is_none_or(|e| e.get(children).is_none()) {
                    c.set(name, V::Map(vec![(children.to_vec(), V::Map(Vec::new()))]));
                }
                merge(c.get_mut(name).expect("set"), node, children, extra);
            }
            None => c.set(name, node.clone()),
        }
    }
}

/// [`archive_value`] of archive `c` salvaged (recovery.bs, "Salvage"; [`super::open_salvaging`],
/// of its bytes repaired as salvaging does): a file or a fork lost, its leaf block failing or
/// not there, has `null` in place of its content (`content`, or its value in `forks`). Files
/// whose names are not known, salvaged apart, are left out. A resource failure is still the
/// archive's, never a loss.
pub fn salvaged_value(c: &[u8], sealed: bool, runner: &dyn Runner, threads: usize) -> Decoded<Vec<u8>> {
    use std::sync::Mutex;
    let a = super::open_salvaging(c, runner, sealed)?;
    // (each lost where it fails, but for a resource failure, the archive's)
    let got = |r: Decoded<Vec<u8>>| match r {
        Ok(d) => Ok(Some(d)),
        Err(e @ super::Failure::Resource(_)) => Err(e),
        Err(_) => Ok(None),
    };
    match a.tree() {
        None => {
            let leaves: Mutex<Vec<Option<Vec<u8>>>> = Mutex::new(vec![None; a.leaves_len()]);
            a.each_leaf(threads, |i, outputs| {
                leaves.lock().unwrap()[i] = got(outputs.map(|o| o.concat()))?;
                Ok(())
            })?;
            let leaves = leaves.into_inner().unwrap();
            let content = leaves.iter().all(Option::is_some).then(|| leaves.into_iter().flatten().flatten().collect());
            drop(a);
            written(c, sealed, None, &[content], runner)
        }
        Some(t) => {
            let t = t.clone();
            let files: Mutex<Vec<Option<Vec<u8>>>> = Mutex::new(vec![None; a.contents_len()]);
            a.each_content(threads, |k, d| {
                files.lock().unwrap()[k] = got(d)?;
                Ok(())
            })?;
            drop(a);
            written(c, sealed, Some(&t), &files.into_inner().unwrap(), runner)
        }
    }
}

/// The archive value of archive `c` (the payload of an encrypted archive where `sealed`) as
/// CBOR, of its tree `t` (none: of a single file) and its contents (by [`EntryNode::File`]; a
/// content lost, salvaging, `null`).
fn written(
    c: &[u8],
    sealed: bool,
    t: Option<&Tree>,
    contents: &[Option<Vec<u8>>],
    runner: &dyn Runner,
) -> Decoded<Vec<u8>> {
    let mut out = Vec::new();
    match t {
        None => {
            head(&mut out, 5, 1);
            text(&mut out, "root");
            head(&mut out, 5, 1);
            text(&mut out, "content");
            content(&mut out, &contents[0]);
        }
        Some(t) => {
            let i = inspect::inspect_with(c, sealed, &|_| None, None, runner)?;
            let extra = archive_extra(&i)?;
            head(&mut out, 5, if extra.is_empty() { 1 } else { 2 });
            text(&mut out, "root");
            Nodes::new(&i, t, contents).node(&mut out, None, &mut Vec::new())?;
            if !extra.is_empty() {
                text(&mut out, "extra");
                head(&mut out, 5, extra.len() as u64);
                for (k, v) in extra {
                    out.extend_from_slice(k);
                    out.extend_from_slice(v);
                }
            }
        }
    }
    Ok(out)
}

/// A content as a byte string, or `null` where it is lost.
fn content(out: &mut Vec<u8>, d: &Option<Vec<u8>>) {
    match d {
        Some(d) => bytes(out, d),
        None => out.push(0xf6),
    }
}

/// The archive-wide members of the segments, each set in turn (spec, "Interpreting an
/// archive"): a key's later value in place of its earlier one.
fn archive_extra<'i>(i: &'i inspect::Inspection) -> Decoded<Vec<(&'i [u8], &'i [u8])>> {
    let mut extra: Vec<(&[u8], &[u8])> = Vec::new();
    for m in i.segments.iter().flat_map(|g| &g.archive_extra) {
        if matches!(m.key, Some(SEGMENT_STATUS | JOURNAL)) {
            continue;
        }
        let key = tree::whole_item(&m.key_cbor)?;
        let mut found = None;
        for (k, (kb, _)) in extra.iter().enumerate() {
            if tree::whole_item(kb)? == key {
                found = Some(k);
                break;
            }
        }
        match found {
            Some(k) => extra[k].1 = &m.value_cbor,
            None => extra.push((&m.key_cbor, &m.value_cbor)),
        }
    }
    Ok(extra)
}

/// The decoder's tree with what the segments inspected have of each node.
struct Nodes<'a, 'c> {
    i: &'a inspect::Inspection<'c>,
    tree: &'a Tree,
    contents: &'a [Option<Vec<u8>>],
    /// By entry (by index in the tree, or the root), its entries.
    children: HashMap<Option<usize>, Vec<usize>>,
    /// By path (names as they are encoded), the entry of a segment that is the node, and the
    /// one whose entry extra it has (none: null).
    of_path: HashMap<Vec<Vec<u8>>, (Origin, Option<Origin>)>,
}

impl<'a, 'c> Nodes<'a, 'c> {
    fn new(i: &'a inspect::Inspection<'c>, tree: &'a Tree, contents: &'a [Option<Vec<u8>>]) -> Self {
        let mut children: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for (k, e) in tree.entries.iter().enumerate() {
            children.entry(e.parent).or_default().push(k);
        }
        let mut of_path = HashMap::new();
        for (s, (g, states)) in i.segments.iter().zip(i.merged()).enumerate() {
            for (k, (e, state)) in g.entries.iter().zip(states).enumerate() {
                if let State::Current { extra } = state {
                    of_path.insert(e.names.clone(), (Origin { segment: s, entry: k }, extra));
                }
            }
        }
        Nodes { i, tree, contents, children, of_path }
    }

    fn entry(&self, o: Origin) -> &'a inspect::Entry {
        &self.i.segments[o.segment].entries[o.entry]
    }

    /// The node of entry `k` (or the root) at `path`.
    fn node(&self, out: &mut Vec<u8>, k: Option<usize>, path: &mut Vec<Vec<u8>>) -> Decoded<()> {
        let Some(&(node, extra_of)) = self.of_path.get(path) else {
            return invalid("an entry of the tree not among those of the segments inspected");
        };
        let (node_of, x) = match k {
            None => (&EntryNode::Dir, &self.tree.root),
            Some(k) => (&self.tree.entries[k].node, &self.tree.entries[k].extra),
        };
        // the entry extra (but its forks) and the fork names, as they are encoded
        let (mut members, mut fork_names) = (None, Vec::new());
        if let Some(o) = extra_of {
            let all = self.entry(o).members.as_deref().unwrap_or_default();
            let mut kept = Vec::new();
            for m in all {
                match m.key {
                    Some(FORKS) => fork_names = map_keys(&m.value_cbor)?,
                    _ => kept.push(m),
                }
            }
            members = Some(kept);
        }
        if fork_names.len() != x.forks.len() {
            return invalid("forks other than the segment inspected has");
        }
        let link_group = match node_of {
            EntryNode::File(_) => x.link_group,
            _ => None,
        };
        let n = 1
            + matches!(node_of, EntryNode::Device { .. } | EntryNode::Special(_)) as u64
            + link_group.is_some() as u64
            + members.is_some() as u64
            + !x.forks.is_empty() as u64;
        head(out, 5, n);
        match node_of {
            EntryNode::Dir => {
                text(out, "children");
                let none = Vec::new();
                let children = self.children.get(&k).unwrap_or(&none);
                head(out, 5, children.len() as u64);
                for &c in children {
                    let name = &self.tree.entries[c].name;
                    encoded_name(out, name);
                    path.push(name.clone());
                    self.node(out, Some(c), path)?;
                    path.pop();
                }
            }
            EntryNode::File(c) => {
                text(out, "content");
                content(out, &self.contents[*c]);
            }
            EntryNode::Link(target) => {
                text(out, "target");
                encoded_name(out, target);
            }
            EntryNode::Fifo => {
                text(out, "kind");
                text(out, "fifo");
            }
            EntryNode::Device { block, major, minor } => {
                text(out, "kind");
                text(out, if *block { "block-device" } else { "char-device" });
                text(out, "device");
                head(out, 4, 2);
                head(out, 0, *major);
                head(out, 0, *minor);
            }
            EntryNode::Special(kind) => {
                let Node::Special(_, data) = &self.entry(node).node else {
                    return invalid("an unknown node not one of the segment inspected");
                };
                text(out, "kind");
                head(out, 0, *kind);
                text(out, "data");
                bytes(out, data);
            }
        }
        if let Some(g) = link_group {
            text(out, "link_group");
            int(out, g);
        }
        if let Some(members) = members {
            text(out, "extra");
            head(out, 5, members.len() as u64);
            for m in members {
                out.extend_from_slice(&m.key_cbor);
                out.extend_from_slice(&m.value_cbor);
            }
        }
        if !x.forks.is_empty() {
            text(out, "forks");
            head(out, 5, x.forks.len() as u64);
            for (name, (_, c)) in fork_names.iter().zip(&x.forks) {
                out.extend_from_slice(name);
                content(out, &self.contents[*c]);
            }
        }
        Ok(())
    }
}

/// The keys of map `d` as they are encoded.
fn map_keys(d: &[u8]) -> Decoded<Vec<Vec<u8>>> {
    let mut at = 0;
    let (major, _, arg) = head_of(d, &mut at)?;
    if major != 5 {
        return invalid("forks not a map");
    }
    let n = count(d, at, arg)?;
    let mut keys = Vec::new();
    while !ended(d, &mut at, n, keys.len()) {
        let k = at;
        skip(d, &mut at, 1)?;
        keys.push(d[k..at].to_vec());
        skip(d, &mut at, 1)?;
    }
    Ok(keys)
}

fn text(out: &mut Vec<u8>, t: &str) {
    head(out, 3, t.len() as u64);
    out.extend_from_slice(t.as_bytes());
}

fn bytes(out: &mut Vec<u8>, b: &[u8]) {
    head(out, 2, b.len() as u64);
    out.extend_from_slice(b);
}

/// An entry name or link target as an aqr-text: a text string of a "wtf-8" one of UTF-8, tag
/// 273 of its bytes of one of lone surrogates, a byte string of a "raw" one.
fn encoded_name(out: &mut Vec<u8>, name: &[u8]) {
    match tree::name_bytes(name) {
        (b, true) => bytes(out, b),
        (b, false) if std::str::from_utf8(b).is_ok() => {
            head(out, 3, b.len() as u64);
            out.extend_from_slice(b);
        }
        (b, false) => {
            head(out, 6, 273);
            bytes(out, b);
        }
    }
}

/// Well-formed CBOR data item `d` in EDN (RFC 8610, appendix G), by its data model: lengths
/// and widths not told; byte strings of printable UTF-8 as `'...'`, others in hexadecimal; an
/// array or map on several lines, indented, where it doesn't fit on one.
pub fn edn(d: &[u8]) -> String {
    let mut at = 0;
    match edn_item(d, &mut at, 0) {
        Ok(s) if at == d.len() => s,
        _ => "<bad CBOR>".into(),
    }
}

/// The width an array or map is put on one line within.
const LINE: usize = 100;

/// The deepest [`edn`] goes: an archive value of a tree as deep as the spec's guaranteed limit
/// (1024 entry names, G9) nests its maps twice as deep, its extras' items 64 deeper.
const EDN_DEPTH: usize = 4096;

fn edn_item(d: &[u8], at: &mut usize, depth: usize) -> Decoded<String> {
    use std::fmt::Write;
    if depth > EDN_DEPTH {
        return super::resource("CBOR nested too deep");
    }
    let (major, ai, arg) = head_of(d, at)?;
    let string = |major: u8, arg: Option<u64>, at: &mut usize| -> Decoded<Vec<u8>> {
        let mut s = Vec::new();
        match arg {
            Some(n) => {
                let n = usize::try_from(n).ok().filter(|&n| n <= d.len() - *at);
                let n = n.ok_or(super::Failure::Invalid("bad CBOR length".into()))?;
                s.extend_from_slice(&d[*at..*at + n]);
                *at += n;
            }
            None => {
                while d.get(*at) != Some(&0xff) {
                    let (m, _, n) = head_of(d, at)?;
                    let n = n.and_then(|n| usize::try_from(n).ok()).filter(|&n| m == major && n <= d.len() - *at);
                    let n = n.ok_or(super::Failure::Invalid("bad CBOR chunk".into()))?;
                    s.extend_from_slice(&d[*at..*at + n]);
                    *at += n;
                }
                *at += 1;
            }
        }
        Ok(s)
    };
    Ok(match (major, arg) {
        (0, Some(v)) => v.to_string(),
        (1, Some(v)) => (-1 - v as i128).to_string(),
        (2, arg) => {
            let b = string(2, arg, at)?;
            match std::str::from_utf8(&b) {
                Ok(t) if !t.is_empty() && t.chars().all(|c| !c.is_control() || matches!(c, '\n' | '\t')) => {
                    quoted(t, '\'')
                }
                _ => {
                    let mut s = String::from("h'");
                    b.iter().for_each(|x| _ = write!(s, "{x:02x}"));
                    s + "'"
                }
            }
        }
        (3, arg) => {
            let b = string(3, arg, at)?;
            match std::str::from_utf8(&b) {
                Ok(t) => quoted(t, '"'),
                Err(_) => {
                    let mut s = String::from("/ not UTF-8 / h'");
                    b.iter().for_each(|x| _ = write!(s, "{x:02x}"));
                    s + "'"
                }
            }
        }
        (4 | 5, arg) => {
            let n = count(d, *at, arg)?;
            let mut items = Vec::new();
            while !ended(d, at, n, items.len()) {
                let mut s = edn_item(d, at, depth + 1)?;
                if major == 5 {
                    s += ": ";
                    s += &edn_item(d, at, depth + 1)?;
                }
                items.push(s);
            }
            let (open, close) = if major == 4 { ('[', ']') } else { ('{', '}') };
            let one = items.iter().map(|s| s.len() + 2).sum::<usize>() + 2 * depth < LINE;
            if items.is_empty() {
                format!("{open}{close}")
            } else if one && items.iter().all(|s| !s.contains('\n')) {
                format!("{open}{}{close}", items.join(", "))
            } else {
                let pad = "  ".repeat(depth + 1);
                let mut s = format!("{open}\n");
                for i in items {
                    // (an item over lines already indented by its depth)
                    _ = writeln!(s, "{pad}{i},");
                }
                s + &"  ".repeat(depth) + &close.to_string()
            }
        }
        (6, Some(tag)) => format!("{tag}({})", edn_item(d, at, depth + 1)?),
        (7, Some(v)) => match ai {
            20 => "false".into(),
            21 => "true".into(),
            22 => "null".into(),
            23 => "undefined".into(),
            0..=24 => format!("simple({v})"),
            25..28 => tree::float_text(ai, v),
            _ => return invalid("bad CBOR"),
        },
        _ => return invalid("bad CBOR"),
    })
}

/// Text `t` quoted by `q`, escaped as JSON's strings are.
fn quoted(t: &str, q: char) -> String {
    use std::fmt::Write;
    let mut s = String::from(q);
    for c in t.chars() {
        match c {
            '\\' => s += "\\\\",
            '\n' => s += "\\n",
            '\t' => s += "\\t",
            '\r' => s += "\\r",
            c if c == q => _ = write!(s, "\\{c}"),
            c if c.is_control() => _ = write!(s, "\\u{:04x}", c as u32),
            c => s.push(c),
        }
    }
    s.push(q);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edn_by_data_model() {
        // {_ "a": (_ h'01', h'02'), -7: [1.5, simple(16), 273('x')]}
        let d = [
            0xbf, 0x61, b'a', 0x5f, 0x41, 1, 0x41, 2, 0xff, 0x26, 0x83, 0xf9, 0x3e, 0x00, 0xf0, 0xd9, 0x01, 0x11, 0x41,
            b'x', 0xff,
        ];
        assert_eq!(edn(&d), r#"{"a": h'0102', -7: [1.5, simple(16), 273('x')]}"#);
        assert_eq!(edn(&[0x63, b'"', b'\\', 0x01]), r#""\"\\\u0001""#);
    }
}
