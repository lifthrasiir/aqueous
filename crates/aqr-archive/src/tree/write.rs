use super::*;

/// What a file's parameters in a metadata block point to: a leaf block (by where it starts in
/// the archive), its output, and the dictionary it takes (by index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileParam {
    pub leaf: usize,
    pub output: u64,
    pub size: u64,
    pub dictionary: Option<usize>,
}

/// The journal points of a segment (spec, "`journal`"): each a time (milliseconds since the
/// epoch, UTC) and a label, in the order of their times.
pub type Journal = Vec<(u64, String)>;

/// What a segment's metadata block tells of the writing it ends (spec, "`segment-status`").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Status {
    /// No footer meant directly after the segment.
    #[default]
    None,
    /// The last segment of a writing that completed.
    Complete,
    /// The end of a commit of a writing that did not complete, and what it left out where known.
    Incomplete { files: Option<u64>, bytes: Option<u64> },
}

/// The internal structure of the metadata block at `at` (in the archive), the one before it at
/// `prev` (the end of the header magic, less 1, where it is the first), of a segment of the
/// module, resource and dictionary blocks at `modules`, `resources` and `dictionaries`; where
/// each content is (by [`EntryNode::File`]); its `segment-status` `status`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn metadata(
    t: &Tree,
    at: usize,
    prev: usize,
    status: Status,
    journal: &[(u64, String)],
    archive: &ArchiveExtra,
    modules: &[usize],
    resources: &[usize],
    dictionaries: &[usize],
    contents: &[FileParam],
) -> Vec<u8> {
    let param = |i: usize| match t.entries[i].node {
        EntryNode::File(c) => contents[c],
        _ => unreachable!("a file's parameters"),
    };
    let number = numbers(t);
    let n = t.entries.len();
    // by number - 1, the entries' indices
    let mut order = vec![0; n];
    number.iter().enumerate().for_each(|(i, &k)| order[k - 1] = i);
    let count = |p: fn(&EntryNode) -> bool| t.entries.iter().filter(|e| p(&e.node)).count();
    let dirs = count(|n| matches!(n, EntryNode::Dir));
    let nfiles = count(|n| matches!(n, EntryNode::File(_)));

    let prev = (at - prev) as u64;
    let mut entries = Vec::new();
    let mut entry_offsets = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        if k > 0 {
            entry_offsets.push(entries.len() as u64);
        }
        let e = &t.entries[i];
        entries.extend_from_slice(&e.name);
        entries.push(0);
        match &e.node {
            EntryNode::Dir => {}
            EntryNode::File(_) => varint::put(&mut entries, param(i).size),
            EntryNode::Link(target) => {
                varint::put(&mut entries, 1);
                entries.extend_from_slice(target);
                entries.push(0);
            }
            EntryNode::Fifo => varint::put(&mut entries, 2),
            &EntryNode::Device { block, major, minor } => {
                varint::put(&mut entries, 3 + block as u64);
                varint::put(&mut entries, major);
                varint::put(&mut entries, minor);
            }
            EntryNode::Special(0) => varint::put(&mut entries, 0),
            EntryNode::Special(_) => unreachable!("checked"),
        }
    }
    let fork_at = |c: usize| {
        let p = contents[c];
        [(at - p.leaf) as u64, p.output, p.size]
    };
    let opt = optional(t, &order, &fork_at, status, journal, archive);

    let mut m = Vec::new();
    varint::put(&mut m, prev);
    let counts = [modules.len(), resources.len(), dictionaries.len(), dirs, nfiles, n - dirs - nfiles];
    for x in counts.into_iter().chain([entries.len(), opt.len()]) {
        varint::put(&mut m, x as u64);
    }
    for &b in modules.iter().chain(resources).chain(dictionaries) {
        put_u(&mut m, prev, (at - b) as u64);
    }
    for &i in order.iter().skip(1) {
        put_u(&mut m, dirs as u64, t.entries[i].parent.map_or(0, |p| number[p]) as u64);
    }
    for &i in order.iter().skip(dirs).take(nfiles) {
        let p = param(i);
        let offset = (at - p.leaf) as u64;
        // (1-based, zero for none: zero-sized where the segment has no dictionary)
        put_u(&mut m, dictionaries.len() as u64, p.dictionary.map_or(0, |d| d as u64 + 1));
        put_u(&mut m, prev, offset + (p.output > 0) as u64);
        if p.output > 0 {
            varint::put(&mut m, p.output - 1);
        }
    }
    for o in entry_offsets {
        put_u(&mut m, entries.len() as u64, o);
    }
    m.extend_from_slice(&entries);
    m.extend_from_slice(&opt);
    m
}

/// The most bytes that entry `e` takes of a metadata block decoded (spec, "Metadata block"):
/// its parent, file parameters and offset (at their widest), its name and node, and its extra
/// (its forks' at their widest).
pub fn entry_len(e: &Entry) -> usize {
    let node = match &e.node {
        EntryNode::Link(target) => 11 + target.len(),
        EntryNode::Device { .. } => 21,
        _ => 10,
    };
    let mut x = Vec::new();
    match e.extra.is_empty() {
        true => x.push(NULL),
        false => extra(&mut x, &e.extra, &|_| [u64::MAX; 3]),
    }
    // (a parent and an offset of 8 bytes each, file parameters of 1 + 8 + 10)
    35 + e.name.len() + 1 + node + x.len()
}

/// Bytes of `u(n)`.
pub(crate) fn width(n: u64) -> usize {
    match n {
        0 => 0,
        1..0x100 => 1,
        0x100..0x1_0000 => 2,
        0x1_0000..0x1_0000_0000 => 4,
        _ => 8,
    }
}

/// Appends `v` as `u(n)`.
fn put_u(out: &mut Vec<u8>, n: u64, v: u64) {
    debug_assert!(v <= n);
    out.extend_from_slice(&v.to_le_bytes()[..width(n)]);
}

/// The extensible metadata of `t`, its entries in `order`, its forks' contents where `fork_at`
/// tells (`aqr-fork`: offset, output and size): `entry-extras` where any entry has an extra, and
/// `segment-status` where `status` is not [`Status::None`]; else nothing (an empty map).
pub(super) fn optional(
    t: &Tree,
    order: &[usize],
    fork_at: &dyn Fn(usize) -> [u64; 3],
    status: Status,
    journal: &[(u64, String)],
    archive: &ArchiveExtra,
) -> Vec<u8> {
    let extras: Vec<&Extra> = std::iter::once(&t.root).chain(order.iter().map(|&i| &t.entries[i].extra)).collect();
    let last = extras.iter().rposition(|e| !e.is_empty());
    let told = status != Status::None;
    if last.is_none() && !told && journal.is_empty() && archive.is_empty() {
        return Vec::new();
    }
    let mut c = Vec::new();
    let members = last.is_some() as u64 + told as u64 + !journal.is_empty() as u64;
    let named = archive.comment.is_some() as u64 + archive.label.is_some() as u64;
    head(&mut c, 5, members + named + archive.extensions.len() as u64);
    if let Some(comment) = &archive.comment {
        int(&mut c, ARCHIVE_COMMENT);
        text(&mut c, comment);
    }
    if let Some(last) = last {
        int(&mut c, ENTRY_EXTRAS);
        head(&mut c, 4, last as u64 + 1);
        for e in &extras[..=last] {
            if e.is_empty() {
                c.push(NULL);
                continue;
            }
            extra(&mut c, e, fork_at);
        }
    }
    match status {
        Status::None => {}
        Status::Complete => {
            int(&mut c, SEGMENT_STATUS);
            c.push(TRUE);
        }
        Status::Incomplete { files, bytes } => {
            int(&mut c, SEGMENT_STATUS);
            head(&mut c, 5, files.is_some() as u64 + bytes.is_some() as u64);
            for (k, v) in [(INCOMPLETE_FILES, files), (INCOMPLETE_BYTES, bytes)] {
                if let Some(v) = v {
                    int(&mut c, k);
                    head(&mut c, 0, v);
                }
            }
        }
    }
    if !journal.is_empty() {
        int(&mut c, JOURNAL);
        head(&mut c, 5, journal.len() as u64);
        for (time, label) in journal {
            head(&mut c, 0, *time);
            head(&mut c, 3, label.len() as u64);
            c.extend_from_slice(label.as_bytes());
        }
    }
    if let Some(label) = &archive.label {
        int(&mut c, ARCHIVE_LABEL);
        text(&mut c, label);
    }
    extensions(&mut c, &archive.extensions);
    c
}

/// An `aqr-entry-extra` of `e`.
fn extra(out: &mut Vec<u8>, e: &Extra, fork_at: &dyn Fn(usize) -> [u64; 3]) {
    // (the members, counted as they are written)
    let mut m = Vec::new();
    let mut n = 0;
    let mut key = |m: &mut Vec<u8>, k: i128| {
        n += 1;
        int(m, k);
    };
    for (k, t) in [(CRTIME, e.crtime), (CTIME, e.ctime), (MTIME, e.mtime), (ATIME, e.atime), (ARCTIME, e.arctime)] {
        if let Some(t) = t {
            key(&mut m, k);
            time_of(&mut m, t);
        }
    }
    if let Some(c) = &e.comment {
        key(&mut m, COMMENT);
        text(&mut m, c);
    }
    if let Some(g) = e.link_group {
        key(&mut m, LINK_GROUP);
        int(&mut m, g);
    }
    if let Some(n) = e.remaining_size {
        key(&mut m, REMAINING_SIZE);
        int(&mut m, n as i128);
    }
    if !e.xattrs.is_empty() {
        key(&mut m, XATTRS);
        head(&mut m, 5, e.xattrs.len() as u64);
        for (name, value) in &e.xattrs {
            text(&mut m, name);
            head(&mut m, 2, value.len() as u64);
            m.extend_from_slice(value);
        }
    }
    if !e.forks.is_empty() {
        key(&mut m, FORKS);
        head(&mut m, 5, e.forks.len() as u64);
        for (name, c) in &e.forks {
            text(&mut m, name);
            head(&mut m, 4, 3);
            fork_at(*c).into_iter().for_each(|v| head(&mut m, 0, v));
        }
    }
    let uints = [
        (WIN_LINK_TYPE, e.win_link_type.map(u64::from)),
        (WIN_ATTRS, e.win_attrs.map(u64::from)),
        (UNIX_MODE, e.mode.map(u64::from)),
        (UNIX_UID, e.uid),
        (UNIX_GID, e.gid),
    ];
    for (k, v) in uints {
        if let Some(v) = v {
            key(&mut m, k);
            head(&mut m, 0, v);
        }
    }
    for (k, name) in [(UNIX_UNAME, &e.uname), (UNIX_GNAME, &e.gname)] {
        if let Some(name) = name {
            key(&mut m, k);
            text(&mut m, name);
        }
    }
    if let Some(f) = e.mac_flags {
        key(&mut m, MAC_FLAGS);
        head(&mut m, 0, f as u64);
    }
    if !e.zip_extras.is_empty() {
        key(&mut m, ZIP_EXTRAS);
        head(&mut m, 5, e.zip_extras.len() as u64);
        for (k, v) in &e.zip_extras {
            int(&mut m, *k as i128);
            head(&mut m, 2, v.len() as u64);
            m.extend_from_slice(v);
        }
    }
    n += extensions(&mut m, &e.extensions);
    head(out, 5, n);
    out.extend_from_slice(&m);
}

/// Appends extension keys `x` (their values as they are), and returns how many.
fn extensions(out: &mut Vec<u8>, x: &[Extension]) -> u64 {
    for (k, v) in x {
        head(out, 3, k.len() as u64);
        out.extend_from_slice(k);
        out.extend_from_slice(v);
    }
    x.len() as u64
}

/// An `aqr-time` of `t`, at the precision of nanoseconds (that of the file systems whose times
/// this crate is given); in seconds where those do not fit an integer of CBOR.
pub(super) fn time_of(out: &mut Vec<u8>, t: Time) {
    let ns = t.secs as i128 * 1_000_000_000 + t.nanos as i128;
    // (a day has no offset: of seconds then)
    let unit = match t.zone {
        Zone::Offset(_) if t.unit == DAY => 1_000_000_000,
        _ => t.unit as i128,
    };
    match t.zone {
        Zone::Utc => {}
        Zone::Offset(_) => head(out, 4, 2),
        Zone::Local => head(out, 4, 1),
    }
    let scaled = TAG_SCALES
        .iter()
        .find(|s| s.1 == unit && ns % unit == 0 && (-(1i128 << 64)..1i128 << 64).contains(&(ns / unit)));
    match scaled {
        Some(_) if unit == 1_000_000_000 => int(out, ns / unit),
        Some(&(tag, unit)) => {
            head(out, 6, tag);
            int(out, ns / unit);
        }
        None if (-(1i128 << 64)..1i128 << 64).contains(&ns) => {
            head(out, 6, TAG_NS);
            int(out, ns);
        }
        None => int(out, t.secs as i128),
    }
    if let Zone::Offset(o) = t.zone {
        int(out, o as i128);
    }
}

/// An `aqr-text` of `b`: a text string where it is UTF-8, WTF-8 (tagged) where it is that, and
/// a byte string otherwise.
fn text(out: &mut Vec<u8>, b: &[u8]) {
    if std::str::from_utf8(b).is_ok() {
        head(out, 3, b.len() as u64);
    } else {
        if wtf8(b) {
            head(out, 6, TAG_WTF8);
        }
        head(out, 2, b.len() as u64);
    }
    out.extend_from_slice(b);
}
