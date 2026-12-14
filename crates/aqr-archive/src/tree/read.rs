use super::*;

/// A fork as `forks` refers to it: the relative offset of its leaf block, its output and its
/// size.
pub(crate) type ForkRef = (u64, u64, u64);

/// The texts and bytes of the extensible metadata taken last, each shared by the entries taking
/// the same (most entries of an archive have the same owner and group names, and often the
/// same extended attributes).
struct Shared<'a> {
    recent: Vec<(&'a [u8], Arc<[u8]>)>,
    next: usize,
}

/// How many texts [`Shared`] keeps.
const SHARED: usize = 16;

impl<'a> Shared<'a> {
    fn new() -> Self {
        Shared { recent: Vec::with_capacity(SHARED), next: 0 }
    }

    /// `b` as an `Arc`, the one made last of the same bytes where it is kept.
    fn get(&mut self, b: Cow<'a, [u8]>) -> Arc<[u8]> {
        let b = match b {
            Cow::Borrowed(b) => b,
            Cow::Owned(b) => return b.into(),
        };
        if let Some((_, a)) = self.recent.iter().find(|(r, _)| *r == b) {
            return a.clone();
        }
        let a: Arc<[u8]> = b.into();
        if self.recent.len() < SHARED {
            self.recent.push((b, a.clone()));
        } else {
            self.recent[self.next] = (b, a.clone());
            self.next = (self.next + 1) % SHARED;
        }
        a
    }
}

/// The extras of the entries (from the root, by number) in extensible metadata `d`, of `n`
/// entries besides the root; their forks apart, as they refer to them (their extras' `forks`
/// left empty).
#[cfg(test)]
#[allow(clippy::type_complexity)]
pub(super) fn extras(d: &[u8], n: usize) -> Decoded<(Vec<Extra>, Vec<Vec<(Vec<u8>, ForkRef)>>)> {
    extras_given(d, n, None).map(|(out, forks, ..)| (out, forks))
}

/// The extras of [`extras`] and their forks, whether each has an entry extra (a map, not null
/// nor left out), and the segment's `segment-status`.
type Extras = (Vec<Extra>, Vec<Vec<(Vec<u8>, ForkRef)>>, Vec<bool>, Status, Journal, ArchiveExtra);

/// [`extras`], and whether each has an entry extra (a map, not null nor left out), and the
/// segment's `segment-status`. Of the entries `wanted` tells (by number from the root, where it
/// is given) alone: the others' entry extras gone over as CBOR, not read (left default, their
/// forks left out).
#[allow(clippy::type_complexity)]
pub(super) fn extras_given(d: &[u8], n: usize, wanted: Option<&[bool]>) -> Decoded<Extras> {
    let mut out = vec![Extra::default(); n + 1];
    let mut forks = vec![Vec::new(); n + 1];
    let mut given = vec![false; n + 1];
    let mut status = Status::None;
    let mut journal = Journal::new();
    let mut archive = ArchiveExtra::default();
    if d.is_empty() {
        return Ok((out, forks, given, status, journal, archive));
    }
    // Walked rather than read whole: the entry-extras an entry at a time, each a member at a
    // time (read whole, those of an archive of many entries took most of opening it).
    let mut at = 0;
    let (major, _, arg) = head_of(d, &mut at)?;
    if major != 5 {
        return invalid("extensible metadata not a map");
    }
    let top = count(d, at, arg)?;
    // the keys of the map read (`keys`), and of an entry extra (`members`, made once)
    let (mut keys, mut members): (Vec<Cbor>, Vec<Cbor>) = (Vec::new(), Vec::new());
    let mut shared = Shared::new();
    while !ended(d, &mut at, top, keys.len()) {
        let k = item(d, &mut at, 1)?;
        if top.is_none() && d.get(at) == Some(&0xff) {
            return invalid("bad CBOR in the extensible metadata");
        }
        let entry_extras = k == Cbor::Int(ENTRY_EXTRAS);
        let told = k == Cbor::Int(SEGMENT_STATUS);
        let points = k == Cbor::Int(JOURNAL);
        let comment = k == Cbor::Int(ARCHIVE_COMMENT);
        let label = k == Cbor::Int(ARCHIVE_LABEL);
        let extension: Option<Arc<[u8]>> = if let Cbor::Text(n) = &k { Some(n.as_ref().into()) } else { None };
        add_key(&mut keys, k)?;
        if told {
            status = status_of(item(d, &mut at, 1)?)?;
            continue;
        }
        if points {
            journal = journal_of(item(d, &mut at, 1)?)?;
            continue;
        }
        if !entry_extras {
            let start = at;
            let v = item(d, &mut at, 1)?;
            if comment {
                archive.comment = Some(aqr_text(v)?.as_ref().into());
            } else if label {
                archive.label = Some(aqr_text(v)?.as_ref().into());
            } else if let Some(k) = extension {
                archive.extensions.push((k, d[start..at].into()));
            }
            continue;
        }
        let (major, _, arg) = head_of(d, &mut at)?;
        if major != 4 {
            return invalid("entry-extras not an array");
        }
        let list = count(d, at, arg)?;
        let mut e = 0;
        while !ended(d, &mut at, list, e) {
            if e > n {
                return invalid("more entry-extras than entries");
            }
            let (x, f) = (&mut out[e], &mut forks[e]);
            e += 1;
            if wanted.is_some_and(|w| !w[e - 1]) {
                match d.get(at).map(|&b| b >> 5) {
                    _ if d.get(at) == Some(&0xf6) => at += 1,
                    Some(5) => {
                        given[e - 1] = true;
                        skip(d, &mut at, 2)?;
                    }
                    _ => return invalid("an entry extra not a map"),
                }
                continue;
            }
            match head_of(d, &mut at)? {
                (7, 22, _) => {}
                (5, _, arg) => {
                    given[e - 1] = true;
                    let m = count(d, at, arg)?;
                    members.clear();
                    while !ended(d, &mut at, m, members.len()) {
                        let (k, v, value) = pair_at(d, &mut at, 2, m)?;
                        match &k {
                            Cbor::Int(k) => member(x, f, &mut shared, *k, v)?,
                            Cbor::Text(name) => x.extensions.push((name[..].into(), d[value].into())),
                            _ => {}
                        }
                        add_key(&mut members, k)?;
                    }
                    no_duplicates(&mut members)?;
                }
                _ => return invalid("an entry extra not a map"),
            }
        }
    }
    no_duplicates(&mut keys)?;
    if at != d.len() {
        return invalid("bytes after the extensible metadata");
    }
    Ok((out, forks, given, status, journal, archive))
}

/// The `journal` of value `v`: times to labels, in the order of the times.
fn journal_of(v: Cbor) -> Decoded<Journal> {
    let Cbor::Map(m) = v else { return invalid("journal not a map") };
    let mut out = Journal::new();
    for (k, v) in m.pairs() {
        let Cbor::Int(t) = k else { return invalid("a journal time not an integer") };
        let t = u64::try_from(t).map_err(|_| crate::Failure::Invalid("a journal time out of range".into()))?;
        out.push((t, String::from_utf8_lossy(&aqr_text(v)?).into_owned()));
    }
    out.sort_by_key(|p| p.0);
    if out.windows(2).any(|w| w[0].0 == w[1].0) {
        return invalid("duplicate keys in journal");
    }
    Ok(out)
}

/// The `segment-status` of value `v`: `true`, or an `aqr-incomplete`, of its two keys alone (a
/// map of CDDL, of no extension keys: spec, A7).
fn status_of(v: Cbor) -> Decoded<Status> {
    let m = match v {
        Cbor::Simple(21) => return Ok(Status::Complete),
        Cbor::Map(m) => m,
        _ => return invalid("segment-status neither true nor a map"),
    };
    let (mut files, mut bytes) = (None, None);
    for (k, v) in m.pairs() {
        let field = match k {
            Cbor::Int(INCOMPLETE_FILES) => &mut files,
            Cbor::Int(INCOMPLETE_BYTES) => &mut bytes,
            _ => return invalid("segment-status: a key neither of files nor of bytes"),
        };
        if field.is_some() {
            return invalid("duplicate keys in segment-status");
        }
        *field = match v {
            Cbor::Int(n) => Some(
                u64::try_from(n).map_err(|_| crate::Failure::Invalid("segment-status: a count out of range".into()))?,
            ),
            _ => return invalid("segment-status: a count not an integer"),
        };
    }
    Ok(Status::Incomplete { files, bytes })
}

/// Takes member `k` of value `v` of an entry extra into `x` (its forks into `forks`), where it
/// is one this crate knows, its texts and bytes shared as `shared` has them.
fn member<'a>(
    x: &mut Extra,
    forks: &mut Vec<(Vec<u8>, ForkRef)>,
    shared: &mut Shared<'a>,
    k: i128,
    v: Cbor<'a>,
) -> Decoded<()> {
    let uint = |max: u64| match v {
        Cbor::Int(v) if (0..=max as i128).contains(&v) => Ok(v as u64),
        _ => invalid("a bad unsigned integer in an entry extra"),
    };
    // (`aqr-text`s of names, not empty)
    let name = |c: Cbor<'a>| -> Decoded<Cow<'a, [u8]>> {
        match aqr_text(c)? {
            n if n.is_empty() => invalid("an empty name in an entry extra"),
            n => Ok(n),
        }
    };
    match k {
        CRTIME => x.crtime = time(&v),
        CTIME => x.ctime = time(&v),
        MTIME => x.mtime = time(&v),
        ATIME => x.atime = time(&v),
        ARCTIME => x.arctime = time(&v),
        COMMENT => x.comment = Some(aqr_text(v)?.as_ref().into()),
        LINK_GROUP => match v {
            Cbor::Int(g) => x.link_group = Some(g),
            _ => return invalid("a bad link-group"),
        },
        REMAINING_SIZE => x.remaining_size = Some(uint(u64::MAX)?),
        XATTRS => {
            let Cbor::Map(m) = v else { return invalid("xattrs not a map") };
            for (k, v) in m.pairs() {
                let Cbor::Bytes(v) = v else { return invalid("an extended attribute not bytes") };
                x.xattrs.push((shared.get(name(k)?), shared.get(v)));
            }
        }
        FORKS => {
            let Cbor::Map(m) = v else { return invalid("forks not a map") };
            for (k, v) in m.pairs() {
                let r = match v {
                    Cbor::Array(a) => {
                        let mut a = a.iter();
                        match (a.next(), a.next(), a.next(), a.next()) {
                            (Some(Cbor::Int(o)), Some(Cbor::Int(i)), Some(Cbor::Int(s)), None)
                                if o >= 0 && i >= 0 && s >= 0 =>
                            {
                                Some((o as u64, i as u64, s as u64))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let Some(r) = r else { return invalid("a bad fork") };
                forks.push((name(k)?.into_owned(), r));
            }
        }
        WIN_LINK_TYPE => x.win_link_type = Some(uint(2)? as u8),
        WIN_ATTRS => match uint(u32::MAX as u64)? as u32 {
            a if a & !WIN_ATTRS_ALLOWED == 0 => x.win_attrs = Some(a),
            _ => return invalid("win-attrs of bits not allowed"),
        },
        UNIX_MODE => x.mode = Some(uint(0o7777)? as u32),
        UNIX_UID => x.uid = Some(uint(u64::MAX)?),
        UNIX_GID => x.gid = Some(uint(u64::MAX)?),
        UNIX_UNAME => x.uname = Some(shared.get(aqr_text(v)?)),
        UNIX_GNAME => x.gname = Some(shared.get(aqr_text(v)?)),
        MAC_FLAGS => match uint(u32::MAX as u64)? as u32 {
            f if f & !MAC_FLAGS_ALLOWED == 0 => x.mac_flags = Some(f),
            _ => return invalid("mac-flags of bits not allowed"),
        },
        ZIP_EXTRAS => {
            let Cbor::Map(m) = v else { return invalid("zip-extras not a map") };
            for (k, v) in m.pairs() {
                match (k, v) {
                    (Cbor::Int(k), Cbor::Bytes(b))
                        if i32::try_from(k).is_ok_and(|k| ZIP_EXTRA_KEYS.contains(&k)) && b.len() <= ZIP_EXTRA_MAX =>
                    {
                        x.zip_extras.push((k as i32, b.as_ref().into()))
                    }
                    _ => return invalid("a bad ZIP extra field"),
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The bytes of an `aqr-text`.
fn aqr_text(c: Cbor) -> Decoded<Cow<[u8]>> {
    match c {
        Cbor::Text(b) | Cbor::Bytes(b) => Ok(b),
        Cbor::Tag(TAG_WTF8, b) => match b.first() {
            Cbor::Bytes(b) if wtf8(&b) && std::str::from_utf8(&b).is_err() => Ok(b),
            _ => invalid("a bad WTF-8 text"),
        },
        _ => invalid("a bad text in an entry extra"),
    }
}

/// An `aqr-time`, where it is one this crate reads (else `None`: an extended time).
pub(super) fn time(t: &Cbor) -> Option<Time> {
    // a base time: in nanoseconds, and its scale
    let base = |t: &Cbor| -> Option<(i128, i128)> {
        let scale = match *t {
            Cbor::Int(_) => 1_000_000_000,
            // (the untagged scale's marker is no tag)
            Cbor::Tag(tag, _) if tag != u64::MAX => TAG_SCALES.iter().find(|s| s.0 == tag)?.1,
            _ => return None,
        };
        let v = match t {
            Cbor::Int(v) => *v,
            Cbor::Tag(_, v) => match v.first() {
                Cbor::Int(v) => v,
                _ => return None,
            },
            _ => return None,
        };
        Some((v.checked_mul(scale)?, scale))
    };
    let (ns, unit, zone) = match t {
        Cbor::Array(a) => {
            let mut items = a.iter();
            let (b, offset) = (items.next()?, items.next());
            if items.next().is_some() {
                return None;
            }
            let (ns, unit) = base(&b)?;
            match offset {
                None => (ns, unit, Zone::Local),
                Some(Cbor::Int(o)) if (-48..=56).contains(&o) && unit != DAY as i128 => {
                    (ns, unit, Zone::Offset(o as i8))
                }
                Some(_) => return None,
            }
        }
        t => {
            let (ns, unit) = base(t)?;
            (ns, unit, Zone::Utc)
        }
    };
    let secs = i64::try_from(ns.div_euclid(1_000_000_000)).ok()?;
    Some(Time { secs, nanos: ns.rem_euclid(1_000_000_000) as u32, zone, unit: unit as u64 })
}

/// A member of a map of the extensible metadata, as `members` gives it: its key where it is an
/// integer, and its key and value in CBOR's diagnostic notation (RFC 8949, section 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub key: Option<i128>,
    /// Whether its key is a text string: an extension key (spec, "Extension keys").
    pub extension: bool,
    pub key_text: String,
    pub value: String,
    /// The key and the value as they are encoded, whole whatever `cut` is.
    pub key_cbor: Vec<u8>,
    pub value_cbor: Vec<u8>,
    /// The value's text, where it is an `aqr-text` (of a comment, say).
    pub text: Option<Vec<u8>>,
    /// The value's fields, where it is a map of integers to byte strings (`zip-extras`).
    pub fields: Option<Vec<(i128, Vec<u8>)>>,
}

/// The members of extensible metadata `d` (well-formed, as [`extras_given`] read it): those of its
/// top-level map but `entry-extras`, and by entry (from the root, `n` besides it) those of its
/// entry extra (`None`: null, or none given), each as it is encoded. Byte and text strings
/// over `cut` bytes are cut there (`None`: none cut).
#[allow(clippy::type_complexity)]
pub(crate) fn members(d: &[u8], n: usize, cut: Option<usize>) -> Decoded<(Vec<Member>, Vec<Option<Vec<Member>>>)> {
    let (mut top, mut entries) = (Vec::new(), vec![None; n + 1]);
    if d.is_empty() {
        return Ok((top, entries));
    }
    let bad = || crate::Failure::Invalid("bad CBOR in the extensible metadata".into());
    // a member at `*at` of a map, and the key read as an item
    let member = |at: &mut usize| -> Decoded<(Member, Cbor<'_>)> {
        let k0 = *at;
        let k = item(d, at, 1)?;
        let k1 = *at;
        let v = item(d, at, 1)?;
        let key = if let Cbor::Int(v) = k { Some(v) } else { None };
        let extension = matches!(k, Cbor::Text(_));
        let value = diagnostic(&d[k1..*at], cut);
        let fields = match &v {
            Cbor::Map(m) => m
                .pairs()
                .map(|(k, v)| match (k, v) {
                    (Cbor::Int(k), Cbor::Bytes(b)) => Some((k, b.into_owned())),
                    _ => None,
                })
                .collect(),
            _ => None,
        };
        let text = aqr_text(v).ok().map(Cow::into_owned);
        let (key_cbor, value_cbor) = (d[k0..k1].to_vec(), d[k1..*at].to_vec());
        let key_text = diagnostic(&key_cbor, cut);
        Ok((Member { key, extension, key_text, value, key_cbor, value_cbor, text, fields }, k))
    };
    let mut at = 0;
    let (major, _, arg) = head_of(d, &mut at)?;
    if major != 5 {
        return invalid("extensible metadata not a map");
    }
    let top_n = count(d, at, arg)?;
    let mut k = 0;
    while !ended(d, &mut at, top_n, k) {
        k += 1;
        let k0 = at;
        let key = item(d, &mut at, 1)?;
        if key != Cbor::Int(ENTRY_EXTRAS) {
            at = k0;
            top.push(member(&mut at)?.0);
            continue;
        }
        let (major, _, arg) = head_of(d, &mut at)?;
        if major != 4 {
            return invalid("entry-extras not an array");
        }
        let list = count(d, at, arg)?;
        let mut e = 0;
        while !ended(d, &mut at, list, e) {
            let slot = entries.get_mut(e).ok_or_else(bad)?;
            e += 1;
            match head_of(d, &mut at)? {
                (7, 22, _) => {}
                (5, _, arg) => {
                    let m = count(d, at, arg)?;
                    let mut got = Vec::new();
                    while !ended(d, &mut at, m, got.len()) {
                        got.push(member(&mut at)?.0);
                    }
                    *slot = Some(got);
                }
                _ => return invalid("an entry extra not a map"),
            }
        }
    }
    Ok((top, entries))
}

/// A metadata block's internal structure read: the entries (by number) and the files'
/// parameters, with the relative offsets of the module and resource blocks.
pub(crate) struct Metadata {
    pub prev: u64,
    pub modules: Vec<u64>,
    pub resources: Vec<u64>,
    pub dictionaries: Vec<u64>,
    /// Of each entry from 1: its parent's number, its name, and what it is (for a file, the
    /// relative offset of its leaf block, its output, its size and its dictionary).
    pub entries: Vec<(usize, Vec<u8>, Read)>,
    /// From the root, by number: the extras, and the forks as they refer to them.
    pub extras: Vec<Extra>,
    pub forks: Vec<Vec<(Vec<u8>, ForkRef)>>,
    /// From the root, by number: whether each has an entry extra (not null).
    pub given: Vec<bool>,
    /// Its `segment-status`: a hint of repair and of what the writing left out, not of the
    /// archive's value.
    pub status: Status,
    /// Its `journal`.
    pub journal: Journal,
    /// The rest of its top-level members, as far as they are known.
    pub archive: ArchiveExtra,
    /// Where the extensible metadata is in the block's data.
    pub opt: std::ops::Range<usize>,
}

#[derive(Clone)]
pub(crate) enum Read {
    Dir,
    File {
        offset: u64,
        output: u64,
        size: u64,
        /// 1-based, zero for none.
        dictionary: u64,
    },
    Link(Vec<u8>),
    Fifo,
    Device {
        block: bool,
        major: u64,
        minor: u64,
    },
    /// A special entry this crate does not take (a tombstone or one undefined), by its kind
    /// and `special_data` (empty of a tombstone).
    Special(u64, Vec<u8>),
}

/// Reads the internal structure of a metadata block.
pub(crate) fn read(d: &[u8]) -> Decoded<Metadata> {
    read_with(d, &mut |_| None)
}

/// The entries of a metadata block (from 1: each its parent's number, its name, and what it is),
/// as [`read_with`] tells them.
pub(crate) type Entries = [(usize, Vec<u8>, Read)];

/// [`read`], the extras read of the entries alone that `wanted` tells, told the entries (by
/// number from the root; none: all of them): the others' left default, their forks left out.
pub(crate) fn read_with(d: &[u8], wanted: &mut dyn FnMut(&Entries) -> Option<Vec<bool>>) -> Decoded<Metadata> {
    let mut at = 0;
    let leb = |at: &mut usize| crate::leb(d, at);
    let prev = leb(&mut at)?;
    let mut counts = [0usize; 8];
    for c in &mut counts {
        *c = usize::try_from(leb(&mut at)?)
            .ok()
            .filter(|&n| n <= d.len())
            .ok_or_else(|| crate::Failure::Invalid("a count out of range".into()))?;
    }
    let [modules, resources, dictionaries, dirs, files, specials, entries_size, opt_size] = counts;
    let n = dirs + files + specials;
    let get_u = |at: &mut usize, bound: u64| -> Decoded<u64> {
        let w = width(bound);
        let b = d.get(*at..*at + w).ok_or_else(|| crate::Failure::Invalid("truncated metadata".into()))?;
        *at += w;
        let v = b.iter().rev().fold(0u64, |v, &x| (v << 8) | x as u64);
        if v > bound { invalid("a field out of range") } else { Ok(v) }
    };
    let module_offsets = (0..modules).map(|_| get_u(&mut at, prev)).collect::<Decoded<Vec<_>>>()?;
    let resource_offsets = (0..resources).map(|_| get_u(&mut at, prev)).collect::<Decoded<Vec<_>>>()?;
    let dictionary_offsets = (0..dictionaries).map(|_| get_u(&mut at, prev)).collect::<Decoded<Vec<_>>>()?;
    let mut parents = vec![0];
    for k in 2..=n {
        let p = get_u(&mut at, dirs as u64)? as usize;
        if p >= k {
            return invalid("a parent after its entry");
        }
        parents.push(p);
    }
    let mut params = Vec::new();
    for _ in 0..files {
        let dictionary = get_u(&mut at, dictionaries as u64)?;
        let offset = get_u(&mut at, prev)?;
        let output = match offset % 2 {
            1 => leb(&mut at)?.checked_add(1).ok_or_else(|| crate::Failure::Invalid("bad file output".into()))?,
            _ => 0,
        };
        params.push((offset - offset % 2, output, dictionary));
    }
    let offsets = (2..=n).map(|_| get_u(&mut at, entries_size as u64)).collect::<Decoded<Vec<_>>>()?;
    let entries = d.get(at..at + entries_size).ok_or_else(|| crate::Failure::Invalid("truncated entries".into()))?;
    at += entries_size;
    let opt =
        d.get(at..at + opt_size).ok_or_else(|| crate::Failure::Invalid("truncated extensible metadata".into()))?;
    if at + opt_size != d.len() {
        return invalid("bytes after the extensible metadata");
    }

    let mut out = Vec::with_capacity(n);
    let mut p = 0;
    for k in 1..=n {
        if k >= 2 && offsets[k - 2] as usize != p {
            return invalid("an entry offset not where its entry is");
        }
        let end = offsets.get(k - 1).map_or(entries.len(), |&o| o as usize);
        let e = entries.get(p..end).ok_or_else(|| crate::Failure::Invalid("bad entry offsets".into()))?;
        let mut q =
            e.iter().position(|&b| b == 0).ok_or_else(|| crate::Failure::Invalid("an unended entry name".into()))?;
        let name = e[..q].to_vec();
        if !valid_name(&name) {
            return invalid("an invalid entry name");
        }
        q += 1;
        let read = if k <= dirs {
            Read::Dir
        } else if k <= dirs + files {
            let size = crate::leb(e, &mut q)?;
            let (offset, output, dictionary) = params[k - dirs - 1];
            Read::File { offset, output, size, dictionary }
        } else {
            match crate::leb(e, &mut q)? {
                1 => {
                    let t = e[q..]
                        .iter()
                        .position(|&b| b == 0)
                        .ok_or_else(|| crate::Failure::Invalid("an unended link target".into()))?;
                    let target = e[q..q + t].to_vec();
                    if !valid_target(&target) {
                        return invalid("an invalid link target");
                    }
                    q += t + 1;
                    Read::Link(target)
                }
                0 => Read::Special(0, Vec::new()),
                2 => Read::Fifo,
                kind @ 3..=4 => {
                    let major = crate::leb(e, &mut q)?;
                    let minor = crate::leb(e, &mut q)?;
                    Read::Device { block: kind == 4, major, minor }
                }
                kind => {
                    let data = e[q..].to_vec();
                    q = e.len();
                    Read::Special(kind, data)
                }
            }
        };
        if q != e.len() {
            return invalid("bytes after an entry");
        }
        out.push((parents[k - 1], name, read));
        p = end;
    }
    if p != entries.len() {
        return invalid("bytes after the entries");
    }
    let wanted = wanted(&out);
    let (extras, forks, given, status, journal, archive) = extras_given(opt, n, wanted.as_deref())?;
    Ok(Metadata {
        prev,
        modules: module_offsets,
        resources: resource_offsets,
        dictionaries: dictionary_offsets,
        entries: out,
        extras,
        forks,
        given,
        status,
        journal,
        archive,
        opt: d.len() - opt_size..d.len(),
    })
}
