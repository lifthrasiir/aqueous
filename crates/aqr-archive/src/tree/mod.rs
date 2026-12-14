//! The entries of an archive of several files (spec, "Archive model" and "Metadata block"): a
//! [`Tree`] of directories, files, links and special nodes, with the extensible metadata that this
//! crate knows of each ([`Extra`]: timestamps, ownership, permissions, flags, extended
//! attributes and forks), and its metadata block.
//!
//! The extensible metadata is CBOR: this module writes the little it needs of it, and reads any
//! well-formed CBOR, taking what it knows and leaving the rest.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use aqr_common::varint;

use super::{Decoded, invalid};

/// The entries of an archive, below its root directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    /// Of the root directory.
    pub root: Extra,
    /// Each after its parent.
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The directory it is in (by index in [`Tree::entries`]), or the root.
    pub parent: Option<usize>,
    /// The name as an entry name is encoded ([`name_from`]): a non-empty WTF-8 string, or
    /// `C1` and any bytes.
    pub name: Vec<u8>,
    pub node: EntryNode,
    pub extra: Extra,
}

impl Entry {
    /// A tombstone of `name` in directory `parent`: what is at that name in the segments before
    /// is taken away.
    pub fn tombstone(parent: Option<usize>, name: Vec<u8>) -> Entry {
        Entry { parent, name, node: EntryNode::TOMBSTONE, extra: Extra::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryNode {
    Dir,
    /// A file of a content (by index, among the contents archived).
    File(usize),
    /// A symbolic link, its target encoded as a name is.
    Link(Vec<u8>),
    Fifo,
    /// A character device (or a block one, where `block`) of its device number.
    Device {
        block: bool,
        major: u64,
        minor: u64,
    },
    /// A special entry of a kind undefined (`special_kind` beyond 4), as an archive decoded
    /// holds it, not encoded; or, of kind 0, a tombstone to encode (spec, "Merging segments": what
    /// is at its name in the segments before taken away, it of no extra), as one decoded is
    /// among `SegmentTree::tombstones` rather than an entry.
    Special(u64),
}

impl EntryNode {
    /// The special entry of kind 0: a tombstone.
    pub const TOMBSTONE: EntryNode = EntryNode::Special(0);
}

/// An extended attribute: its name (as `aqr-text`'s bytes) and value (shared by the entries of
/// the same as they are read).
pub type Xattr = (Arc<[u8]>, Arc<[u8]>);

/// An extension key (spec, "Extension keys"): the key's text and its value as it is encoded (one
/// CBOR data item).
pub type Extension = (Arc<[u8]>, Arc<[u8]>);

/// What the top-level map of a segment's extensible metadata has but its entries' extras,
/// `segment-status` and `journal`, as far as this crate knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveExtra {
    /// `archive-comment` (as `aqr-text`'s bytes).
    pub comment: Option<Arc<[u8]>>,
    /// `archive-label` (as `aqr-text`'s bytes): a volume label, as GNU tar's `--label`.
    pub label: Option<Arc<[u8]>>,
    /// Extension keys, carried as they are, in the order read.
    pub extensions: Vec<Extension>,
}

impl ArchiveExtra {
    pub fn is_empty(&self) -> bool {
        *self == ArchiveExtra::default()
    }

    /// `later`'s members merged into these, as the segments' are (spec, "Interpreting an
    /// archive"): each replacing the one of its key.
    pub fn merge(&mut self, later: ArchiveExtra) {
        if later.comment.is_some() {
            self.comment = later.comment;
        }
        if later.label.is_some() {
            self.label = later.label;
        }
        for (k, v) in later.extensions {
            match self.extensions.iter_mut().find(|e| e.0 == k) {
                Some(e) => e.1 = v,
                None => self.extensions.push((k, v)),
            }
        }
    }

    pub(crate) fn check(&self) -> Result<(), &'static str> {
        check_extensions(&self.extensions)
    }
}

/// What an entry has of the extensible metadata, as far as this crate knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extra {
    pub crtime: Option<Time>,
    pub ctime: Option<Time>,
    pub mtime: Option<Time>,
    pub atime: Option<Time>,
    pub arctime: Option<Time>,
    /// `comment` (as `aqr-text`'s bytes).
    pub comment: Option<Arc<[u8]>>,
    /// `link-group` (of files alone).
    pub link_group: Option<i128>,
    /// `remaining-size` (of files alone): the bytes that later segments are to append to the
    /// file (spec, "Continuing a file"), or 0 where not known.
    pub remaining_size: Option<u64>,
    /// `xattrs`.
    pub xattrs: Vec<Xattr>,
    /// `forks`: names (as `aqr-text`'s bytes) and contents (by index, as [`EntryNode::File`]).
    pub forks: Vec<(Vec<u8>, usize)>,
    /// `win-link-type` (of links alone): a link to a file (0), to a directory (1), or a
    /// junction (2).
    pub win_link_type: Option<u8>,
    /// `win-attrs` ([`WIN_ATTRS_ALLOWED`]).
    pub win_attrs: Option<u32>,
    /// `unix-mode`: the permission bits (0o7777).
    pub mode: Option<u32>,
    pub uid: Option<u64>,
    pub gid: Option<u64>,
    /// `unix-uname` and `unix-gname` (as `aqr-text`'s bytes).
    pub uname: Option<Arc<[u8]>>,
    pub gname: Option<Arc<[u8]>>,
    /// `mac-flags` ([`MAC_FLAGS_ALLOWED`]).
    pub mac_flags: Option<u32>,
    /// `zip-extras`: each extra field's key (the header ID, or -1 less it of the central header)
    /// and data, in the order read.
    pub zip_extras: Vec<(i32, Arc<[u8]>)>,
    /// Extension keys, carried as they are, in the order read.
    pub extensions: Vec<Extension>,
}

impl Extra {
    pub fn is_empty(&self) -> bool {
        *self == Extra::default()
    }

    /// Of the times, only the points in time: the local times of an unknown time zone left out,
    /// as what applies them to files takes them.
    pub fn instants(&self) -> Cow<'_, Extra> {
        let times = [self.crtime, self.ctime, self.mtime, self.atime, self.arctime];
        if times.iter().flatten().all(Time::is_instant) {
            return Cow::Borrowed(self);
        }
        let mut x = self.clone();
        for t in [&mut x.crtime, &mut x.ctime, &mut x.mtime, &mut x.atime, &mut x.arctime] {
            *t = t.filter(Time::is_instant);
        }
        Cow::Owned(x)
    }
}

/// The bits `win-attrs` may have: read-only, hidden, system, archive, temporary and not
/// content-indexed.
pub const WIN_ATTRS_ALLOWED: u32 = 0x1 | 0x2 | 0x4 | 0x20 | 0x100 | 0x2000;
/// The bits `mac-flags` may have: `UF_NODUMP`, `UF_IMMUTABLE`, `UF_APPEND`, `UF_OPAQUE`,
/// `UF_HIDDEN`, `SF_ARCHIVED`, `SF_IMMUTABLE`, `SF_APPEND` and `SF_NOUNLINK`.
pub const MAC_FLAGS_ALLOWED: u32 = 0xf | 0x8000 | 0x1_0000 | 0x2_0000 | 0x4_0000 | 0x10_0000;

/// An `aqr-time` this crate reads: seconds and nanoseconds since 1970-01-01T00:00:00Z (a local
/// time in an unknown time zone as if it were UTC), with what it tells of its time zone and its
/// quantization interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Time {
    pub secs: i64,
    pub nanos: u32,
    pub zone: Zone,
    /// The quantization interval, in nanoseconds: the scale of its encoding (1, a nanosecond, up
    /// to a day's).
    pub unit: u64,
}

/// What an `aqr-time` tells of its time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// A point in time, of no time zone told.
    Utc,
    /// A point in time, recorded where the offset from UTC was this many 15 minutes (east
    /// positive).
    Offset(i8),
    /// A local time in an unknown time zone: no point in time.
    Local,
}

impl Time {
    /// A point in time of nanoseconds, of no time zone told.
    pub const fn new(secs: i64, nanos: u32) -> Time {
        Time { secs, nanos, zone: Zone::Utc, unit: 1 }
    }

    /// Whether it is a point in time (not a local time of an unknown time zone).
    pub fn is_instant(&self) -> bool {
        self.zone != Zone::Local
    }

    /// The date and time of day as recorded (of UTC where no time zone is told; at its offset
    /// where one is; a local time as it is): year, month, day, hour, minute and second.
    pub fn civil(&self) -> (i64, u32, u32, u32, u32, u32) {
        let secs = match self.zone {
            Zone::Offset(o) => self.secs.saturating_add(900 * o as i64),
            _ => self.secs,
        };
        let (days, s) = (secs.div_euclid(86400), secs.rem_euclid(86400) as u32);
        // (Howard Hinnant's days_from_civil, inverted)
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let y = yoe + era * 400 + (m <= 2) as i64;
        (y, m, d, s / 3600, s / 60 % 60, s % 60)
    }

    /// The time as a [`SystemTime`](std::time::SystemTime) (its zone ignored: a local time as its
    /// seconds say). A time beyond what the platform's `SystemTime` holds is neither an error nor
    /// another time: it saturates to the platform's earliest or latest one.
    pub fn to_system_time(&self) -> std::time::SystemTime {
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        // The platforms differ in their range, so it is found, once, by a halving search of the
        // whole seconds from the epoch that `checked_add` / `checked_sub` take.
        fn reach(f: impl Fn(Duration) -> Option<SystemTime>) -> (u64, SystemTime) {
            let (mut ok, mut bad) = (0u64, u64::MAX);
            if f(Duration::from_secs(bad)).is_some() {
                ok = bad;
            }
            while bad - ok > 1 && ok != u64::MAX {
                let mid = ok + (bad - ok) / 2;
                match f(Duration::from_secs(mid)) {
                    Some(_) => ok = mid,
                    None => bad = mid,
                }
            }
            (ok, f(Duration::from_secs(ok)).unwrap_or(UNIX_EPOCH))
        }
        static LIMITS: std::sync::OnceLock<((u64, SystemTime), (u64, SystemTime))> = std::sync::OnceLock::new();
        let ((past, first), (future, last)) =
            *LIMITS.get_or_init(|| (reach(|d| UNIX_EPOCH.checked_sub(d)), reach(|d| UNIX_EPOCH.checked_add(d))));
        let nanos = Duration::from_nanos(self.nanos.into());
        // (the nanoseconds go forward in time whatever the sign of the seconds)
        let (secs, limit, end) = if self.secs >= 0 {
            (self.secs.unsigned_abs(), future, last)
        } else {
            (self.secs.unsigned_abs(), past, first)
        };
        if secs > limit {
            return end;
        }
        let base = if self.secs >= 0 {
            UNIX_EPOCH + Duration::from_secs(secs)
        } else {
            UNIX_EPOCH - Duration::from_secs(secs)
        };
        base.checked_add(nanos).unwrap_or(end)
    }
}

/// The encoding of an entry name or link target of `bytes`: as they are where they are UTF-8
/// (WTF-8 even), else after `C1`.
pub fn name_from(bytes: &[u8]) -> Vec<u8> {
    if wtf8(bytes) { bytes.to_vec() } else { [&[0xc1][..], bytes].concat() }
}

/// The bytes of an encoded name or link target, and whether they were not WTF-8.
pub fn name_bytes(name: &[u8]) -> (&[u8], bool) {
    match name.split_first() {
        Some((0xc1, rest)) => (rest, true),
        _ => (name, false),
    }
}

/// Whether `d` is WTF-8: UTF-8, with surrogates allowed alone (a pair is 4 bytes).
fn wtf8(d: &[u8]) -> bool {
    let mut i = 0;
    let mut high = false;
    while i < d.len() {
        let b = d[i];
        let (n, min) = match b {
            0x00..=0x7f => (1, 0),
            0xc2..=0xdf => (2, 0x80),
            0xe0..=0xef => (3, 0x800),
            0xf0..=0xf4 => (4, 0x1_0000),
            _ => return false,
        };
        let Some(cont) = d.get(i + 1..i + n) else { return false };
        if cont.iter().any(|&c| c & 0xc0 != 0x80) {
            return false;
        }
        let mut c = if n == 1 { b as u32 } else { (b as u32) & (0x7f >> n) };
        cont.iter().for_each(|&x| c = (c << 6) | (x & 0x3f) as u32);
        if c < min || c > 0x10_ffff {
            return false;
        }
        // a high surrogate followed by a low one is a pair, which WTF-8 takes in 4 bytes
        let low = (0xdc00..0xe000).contains(&c);
        if high && low {
            return false;
        }
        high = (0xd800..0xdc00).contains(&c);
        i += n;
    }
    true
}

/// Whether encoded `name` is an entry name the spec allows.
pub(crate) fn valid_name(name: &[u8]) -> bool {
    let (bytes, raw) = name_bytes(name);
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b == 0 || b == b'/')
        && bytes != b"."
        && bytes != b".."
        && (raw || wtf8(bytes))
}

/// Whether encoded `target` is a link target the spec allows.
fn valid_target(target: &[u8]) -> bool {
    let (bytes, raw) = name_bytes(target);
    !bytes.is_empty() && !bytes.contains(&0) && (raw || wtf8(bytes))
}

/// The entries numbered as a metadata block does: directories, then files, then links, each in
/// the order of the tree (so that a directory comes before what it holds). By the entry's
/// index, its number (from 1).
pub(crate) fn numbers(t: &Tree) -> Vec<usize> {
    let mut number = vec![0; t.entries.len()];
    let mut n = 0;
    for pass in 0..3 {
        for (i, e) in t.entries.iter().enumerate() {
            let p = match e.node {
                EntryNode::Dir => 0,
                EntryNode::File(_) => 1,
                _ => 2,
            };
            if p == pass {
                n += 1;
                number[i] = n;
            }
        }
    }
    number
}

/// Checks that `t` is a tree the spec allows: each entry after its parent, which is a
/// directory, of a valid name not taken in it already. (That the first segment has an entry is
/// the writer's to check, and the reader's.)
pub(crate) fn check(t: &Tree, contents: usize) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    for (i, e) in t.entries.iter().enumerate() {
        if let Some(p) = e.parent
            && (p >= i || t.entries[p].node != EntryNode::Dir)
        {
            return Err(format!("entry #{i} not after its directory"));
        }
        if !valid_name(&e.name) {
            return Err(format!("entry #{i} of an invalid name"));
        }
        if !names.insert((e.parent, &e.name[..])) {
            return Err(format!("entry #{i} of a name taken"));
        }
        match &e.node {
            EntryNode::File(c) if *c >= contents => return Err(format!("entry #{i} of no content")),
            EntryNode::Link(target) if !valid_target(target) => return Err(format!("entry #{i} of an invalid target")),
            EntryNode::Special(0) if !e.extra.is_empty() => return Err(format!("tombstone #{i} of an extra")),
            EntryNode::Special(0) => {}
            EntryNode::Special(_) => return Err(format!("entry #{i} of a special kind")),
            _ => {}
        }
        if e.extra.link_group.is_some() && !matches!(e.node, EntryNode::File(_)) {
            return Err(format!("entry #{i} in a link group but not a file"));
        }
        if e.extra.remaining_size.is_some() && !matches!(e.node, EntryNode::File(_)) {
            return Err(format!("entry #{i} of a remaining size but not a file"));
        }
        if e.extra.win_link_type.is_some() && !matches!(e.node, EntryNode::Link(_)) {
            return Err(format!("entry #{i} of a link type but not a link"));
        }
        check_extra(&e.extra, contents).map_err(|m| format!("entry #{i} of {m}"))?;
    }
    check_extra(&t.root, contents).map_err(|m| format!("the root of {m}"))
}

/// Checks that extension keys `x` are of UTF-8 keys, each once, and values of one CBOR data item
/// each.
fn check_extensions(x: &[Extension]) -> Result<(), &'static str> {
    let mut keys = std::collections::HashSet::new();
    for (k, v) in x {
        if std::str::from_utf8(k).is_err() || !keys.insert(&k[..]) {
            return Err("an extension key not UTF-8, or given twice");
        }
        let mut at = 0;
        if skip(v, &mut at, 3).is_err() || at != v.len() {
            return Err("an extension key's value not one CBOR data item");
        }
    }
    Ok(())
}

fn check_extra(x: &Extra, contents: usize) -> Result<(), &'static str> {
    if x.mode.is_some_and(|m| m > 0o7777) {
        return Err("a mode beyond its permissions");
    }
    if x.win_link_type.is_some_and(|t| t > 2) {
        return Err("a link type undefined");
    }
    if x.link_group.is_some_and(|g| !(-(1 << 64)..1 << 64).contains(&g)) {
        return Err("a link group beyond the integers of CBOR");
    }
    if x.win_attrs.is_some_and(|a| a & !WIN_ATTRS_ALLOWED != 0)
        || x.mac_flags.is_some_and(|f| f & !MAC_FLAGS_ALLOWED != 0)
    {
        return Err("attributes or flags not allowed");
    }
    let mut ids = std::collections::HashSet::new();
    for (k, v) in &x.zip_extras {
        if !(ZIP_EXTRA_KEYS).contains(k) || v.len() > ZIP_EXTRA_MAX || !ids.insert(k) {
            return Err("a ZIP extra field of a bad key or size, or given twice");
        }
    }
    check_extensions(&x.extensions)?;
    fn names<'a>(mut n: impl Iterator<Item = &'a [u8]>) -> bool {
        let mut seen = std::collections::HashSet::new();
        n.all(|n| !n.is_empty() && seen.insert(n))
    }
    if !names(x.xattrs.iter().map(|a| &a.0[..])) || !names(x.forks.iter().map(|f| &f.0[..])) {
        return Err("an empty or repeated name of an attribute or a fork");
    }
    if x.forks.iter().any(|f| f.1 >= contents) {
        return Err("a fork of no content");
    }
    Ok(())
}

mod cbor;
mod diag;
mod keys;
mod read;
mod resolve;
#[cfg(test)]
mod tests;
mod write;

pub use cbor::*;
pub use diag::*;
pub(crate) use keys::*;
pub use read::*;
pub use resolve::*;
pub use write::*;
