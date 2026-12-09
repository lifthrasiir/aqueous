//! aqr-disk as an entry formula (see aqr-formula): the image as the concatenation of its pieces
//! ([`crate::pieces`]), each file's contents a stream of its own (of its kind's class), the
//! rest slices of the stream `disk/rest` (its runs of zeros of a stream of zeros, of the same
//! class). `FORMAT.md` tells of the streams.

use std::borrow::Cow;
use std::ops::Range;

use aqr_formula::store::Writer;
use aqr_formula::{Bytes, Formula, Kind, Kinds, Node};

use crate::compressed::{By, STREAM_DATA};
use crate::{File, FileSystem, Piece};

/// The class of the stream of the rest of the image, stream 1 (of the prefix `disk`: [`rest`]).
pub const REST: &str = "disk/rest";

/// The class of the stream of the rest, of the classes' prefix `prefix` ([`Options::prefix`]).
pub fn rest(prefix: &str) -> String {
    format!("{prefix}/rest")
}

/// Whether `class` is that of the stream of the rest ([`rest`]) of one of `prefixes`.
pub fn is_rest(class: &str, prefixes: &[&str]) -> bool {
    class.strip_suffix("/rest").is_some_and(|p| prefixes.contains(&p))
}

#[derive(Debug, Clone)]
pub struct Options {
    /// The file systems read, the first that starts a volume taking it.
    pub file_systems: &'static [FileSystem],
    /// What a file's contents are by its path: the contents of each [`Kind`] are a content
    /// stream of their own (those of [`Kind::Unknown`] the stream `raw`, the others after it,
    /// `{prefix}/{kind}`, or `{prefix}/{name}` for a format). By default all are unknown.
    pub kind: Kinds,
    /// Threads the files stored compressed are taken apart on.
    pub threads: usize,
    /// The prefix of the streams' classes (`{prefix}/rest`, `{prefix}/kept`, of the kinds):
    /// by default `disk`; aqr-bundle's packs give their format's name.
    pub prefix: &'static str,
}

impl Default for Options {
    fn default() -> Options {
        Options { file_systems: &[], kind: Kinds::default(), threads: 1, prefix: "disk" }
    }
}

/// The formula of image `input` with `opt`, or None where none of its file systems is read or
/// no file of them has contents.
pub fn encode_with(input: &[u8], opt: &Options) -> Option<Formula> {
    if !crate::starts(input, opt.file_systems) {
        return None;
    }
    let files = crate::files(input, opt.file_systems);
    let pieces = crate::pieces(input, &files);
    (!pieces.is_empty()).then(|| build(input, &files, &pieces, opt))
}

/// The formula of `input` as `pieces` of `files` ([`crate::pieces`]).
pub fn build(input: &[u8], files: &[File], pieces: &[Piece], opt: &Options) -> Formula {
    // Each file's contents a stream of its own, of its kind's class: the streams of a class are
    // put together as the archive is encoded (in the order of their indices, by the first of
    // them), as one stream of the class would be. The contents of a file of one piece are shared
    // with `input` where it is known to the store (the file mapped, not copied), else copied, as
    // are those of several pieces, put together; these are split into their pieces, each in its
    // place. The streams are in the order of the classes' first files, and of the files' first
    // pieces, the first of `raw` (or an empty one) before the rest, stream 1, as `raw` is the
    // first class.
    const REST_AT: usize = 1;
    // each file's pieces, in its order
    let mut of: Vec<Vec<usize>> = vec![Vec::new(); files.len()];
    // (the runs of zeros of the rest, of the image, in order)
    let (mut rest_len, mut zeros) = (0, Vec::new());
    for (j, p) in pieces.iter().enumerate() {
        match p.file {
            Some((i, _)) => of[i].push(j),
            None => {
                zero_runs(input, p.span.clone(), &mut zeros);
                rest_len += p.span.len();
            }
        }
    }
    // (the work of the formula bounded by what it holds, as where it is of a container's disk,
    // whose zeros the container's output does not count: [`ZEROS_SHARE`] of the image at most, of
    // the shortest runs first)
    let most = input.len() / ZEROS_SHARE.1 * ZEROS_SHARE.0;
    if zeros.iter().map(Range::len).sum::<usize>() > most {
        let mut by_len: Vec<usize> = (0..zeros.len()).collect();
        by_len.sort_by_key(|&k| zeros[k].len());
        let (mut taken, mut keep) = (0, vec![false; zeros.len()]);
        for k in by_len {
            if taken + zeros[k].len() > most {
                break;
            }
            taken += zeros[k].len();
            keep[k] = true;
        }
        let mut keep = keep.into_iter();
        zeros.retain(|_| keep.next().expect("each"));
    }
    rest_len -= zeros.iter().map(Range::len).sum::<usize>();
    of.iter_mut().for_each(|js| js.sort_by_key(|&j| pieces[j].file.map(|f| f.1)));
    // the files stored compressed taken apart (their contents their data), on up to `threads`
    let packed: Vec<usize> = (0..files.len())
        .filter(|&i| {
            !of[i].is_empty()
                && files[i].compressed.as_ref().is_some_and(|c| !matches!(c, crate::Compressed::Opaque { .. }))
        })
        .collect();
    let made = aqr_common::pool::par_map(packed.len(), opt.threads.max(1), |k| {
        let i = packed[k];
        let s: Vec<u8> = of[i].iter().flat_map(|&j| input[pieces[j].span.clone()].iter().copied()).collect();
        let mut u = crate::compressed::unpack(&s, files[i].compressed.as_ref().expect("compressed"))?;
        // (the data to the store as it is made, where one is set: of thousands of files, not
        // all held at once)
        let mut data: Bytes = std::mem::take(&mut u.data).into();
        aqr_formula::store::spill(&mut data);
        Some((data, u))
    });
    let mut unpacked: Vec<Option<crate::compressed::Unpacked>> = (0..files.len()).map(|_| None).collect();
    let mut datas: Vec<Option<Bytes>> = vec![None; files.len()];
    for (i, u) in packed.into_iter().zip(made) {
        if let Some((d, u)) = u {
            (datas[i], unpacked[i]) = (Some(d), Some(u));
        }
    }
    // the kinds in the order of the files' first pieces, `raw` first, and the files of each (a
    // file stored compressed and not taken apart of compressed data, whatever its name)
    let mut kinds: Vec<(Kind, Vec<usize>)> = vec![(Kind::Unknown, Vec::new())];
    let mut seen = vec![false; files.len()];
    for p in pieces {
        let Some((i, _)) = p.file else { continue };
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let kind = match files[i].compressed.is_some() && datas[i].is_none() {
            true => Kind::Compressed,
            false => opt.kind.of(&files[i].name),
        };
        match kinds.iter_mut().find(|k| k.0 == kind) {
            Some(k) => k.1.push(i),
            None => kinds.push((kind, vec![i])),
        }
    }
    let class = |kind: Kind| -> Cow<'static, str> {
        match kind {
            Kind::Unknown => "raw".into(),
            Kind::Format(name) => format!("{}/{name}", opt.prefix).into(),
            kind => format!("{}/{kind}", opt.prefix).into(),
        }
    };
    let mut contents = |i: usize| {
        if let Some(d) = datas[i].take() {
            return d;
        }
        let spans = || of[i].iter().map(|&j| &input[pieces[j].span.clone()]);
        if let [j] = of[i][..]
            && let Some(b) = aqr_formula::store::find(&input[pieces[j].span.clone()])
        {
            return b;
        }
        // (of the store where one is set: aqr-compress's spill, see aqr_formula::store)
        let mut b = Writer::new(Some(spans().map(<[u8]>::len).sum()));
        spans().for_each(|d| b.write(d));
        b.into_bytes()
    };
    let mut f = Formula::default();
    let mut stream_of = vec![usize::MAX; files.len()];
    let raws = &kinds[0].1;
    match raws.first() {
        Some(&i) => {
            f.push_content("raw", Kind::Unknown, contents(i));
            stream_of[i] = 0;
        }
        None => _ = f.push_content("raw", Kind::Unknown, Vec::new()),
    }
    // (filled below, in the order of the pieces)
    let mut rest = Writer::new(Some(rest_len));
    f.push(self::rest(opt.prefix), Vec::new());
    for (n, (kind, is)) in kinds.iter().enumerate() {
        // (the first of `raw` stream 0, if any)
        for &i in is.iter().skip((n == 0) as usize) {
            f.push_content(class(*kind), *kind, contents(i));
            stream_of[i] = f.streams.len() - 1;
        }
    }
    // the outputs of each file of several pieces, by piece; of each file of one, the node of it
    // (where stored compressed: an application rebuilding its bytes from its data)
    let mut split: Vec<Vec<Option<Node>>> = vec![Vec::new(); files.len()];
    let mut whole: Vec<Option<Node>> = vec![None; files.len()];
    for (i, js) in of.iter().enumerate().filter(|(_, js)| !js.is_empty()) {
        let sizes: Vec<u64> = js.iter().map(|&j| pieces[j].span.len() as u64).collect();
        let all = match unpacked[i].take() {
            Some(u) => {
                let len = files[i].compressed.as_ref().expect("compressed").len();
                // applications of streams of chunks, each of 32 MiB of data at most (as the module
                // holds it whole), the chunk table kept before the first stream
                let mut kept = Some((f.push(format!("{}/kept", opt.prefix), u.table.clone()), u.table.len() as u64));
                let (mut at, mut apps) = (0, Vec::new());
                let mut streams = u.streams.into_iter().peekable();
                let stream_data = STREAM_DATA.get();
                while streams.peek().is_some() {
                    let (mut group, mut data_len, mut bytes) = (Vec::new(), 0, 0);
                    while let Some(p) = streams.next_if(|p| group.is_empty() || data_len + p.data <= stream_data) {
                        let (kept, n) = kept.take().unwrap_or_else(|| (Node::concat(Vec::new()), 0));
                        let data = Node::slice(stream_of[i], at, p.data as u64);
                        at += p.data as u64;
                        (data_len, bytes) = (data_len + p.data, bytes + n + p.bytes as u64);
                        group.push((kept, data, p.record));
                    }
                    let tail = Node::concat(Vec::new());
                    apps.push(match u.by {
                        By::Lzx => {
                            let group = group.into_iter().map(|(kept, data, record)| aqr_lzx::formula::Stream {
                                kept,
                                data,
                                record,
                            });
                            aqr_lzx::formula::apply(&mut f, group.collect(), tail, bytes)
                        }
                        By::Xpress => {
                            let group = group.into_iter().map(|(kept, data, record)| aqr_xpress::formula::Stream {
                                kept,
                                data,
                                record,
                            });
                            aqr_xpress::formula::apply(&mut f, group.collect(), tail, bytes)
                        }
                        By::Lznt1 => {
                            let group = group.into_iter().map(|(kept, data, record)| aqr_lznt1::formula::Stream {
                                kept,
                                data,
                                record,
                            });
                            aqr_lznt1::formula::apply(&mut f, group.collect(), tail, bytes)
                        }
                    });
                }
                debug_assert_eq!(at, len);
                Node::concat(apps)
            }
            None => Node::slice(stream_of[i], 0, sizes.iter().sum()),
        };
        match js.len() {
            1 => whole[i] = Some(all),
            _ => split[i] = f.split_node(all, sizes).into_iter().map(Some).collect(),
        }
    }
    // the runs of zeros of the rest slices of a stream of zeros, of the class of the rest (put
    // after it as the archive is encoded), as long as the longest run but [`ZEROS_MOST`]
    let zeros_at = f.streams.len();
    if let Some(most) = zeros.iter().map(Range::len).max() {
        f.push(self::rest(opt.prefix), vec![0; most.min(ZEROS_MOST)]);
    }
    let mut zeros = zeros.into_iter().peekable();
    let mut at = 0;
    let mut parts = Vec::with_capacity(pieces.len());
    for p in pieces {
        parts.push(match p.file {
            None => {
                let (mut ns, mut from) = (Vec::new(), p.span.start);
                let mut bytes = |r: Range<usize>, ns: &mut Vec<Node>| {
                    if !r.is_empty() {
                        rest.write(&input[r.clone()]);
                        ns.push(Node::slice(REST_AT, at as u64, r.len() as u64));
                        at += r.len();
                    }
                };
                while let Some(z) = zeros.next_if(|z| z.end <= p.span.end) {
                    bytes(from..z.start, &mut ns);
                    let mut n = z.len();
                    while n > 0 {
                        let k = n.min(ZEROS_MOST);
                        ns.push(Node::slice(zeros_at, 0, k as u64));
                        n -= k;
                    }
                    from = z.end;
                }
                bytes(from..p.span.end, &mut ns);
                match ns.len() {
                    1 => ns.pop().expect("one"),
                    _ => Node::concat(ns),
                }
            }
            Some((i, _)) if of[i].len() == 1 => whole[i].take().expect("its node"),
            Some((i, k)) => split[i][k].take().expect("each piece once"),
        });
    }
    f.root = Node::concat(parts);
    f.streams[REST_AT].data = rest.into_bytes();
    debug_assert_eq!(f.root.len(), input.len() as u64);
    f
}

/// The least run of zeros of the rest that is a slice of the stream of zeros: shorter ones cost
/// more as nodes than as bytes of the rest.
pub const ZEROS_LEAST: usize = 256;

/// Of the image, the share at most that slices of the stream of zeros take (2/3): the formula then
/// holds a third of the image at least, so its work (the image pushed a few times over) stays
/// within the bound of the spec (F57, 32 times its basis) also where it is nested and its output
/// counts for nothing, as a container's disk is.
const ZEROS_SHARE: (usize, usize) = (2, 3);

/// The longest slice of the stream of zeros (and its length at most).
const ZEROS_MOST: usize = 1 << 20;

/// Appends to `out` the runs of zeros of at least [`ZEROS_LEAST`] bytes of `d[span]`, in order.
fn zero_runs(d: &[u8], span: Range<usize>, out: &mut Vec<Range<usize>>) {
    // (each run of at least twice `W` holds a chunk of `W` zeros aligned in `d`: found by
    // chunks, then stretched to its bytes)
    const W: usize = ZEROS_LEAST / 2;
    let zero = |r: Range<usize>| d[r].iter().fold(0, |a, &b| a | b) == 0;
    let mut c = span.start.next_multiple_of(W);
    while c + W <= span.end {
        if !zero(c..c + W) {
            c += W;
            continue;
        }
        let mut start = c;
        while start > span.start && d[start - 1] == 0 {
            start -= 1;
        }
        let mut end = c + W;
        while end + W <= span.end && zero(end..end + W) {
            end += W;
        }
        while end < span.end && d[end] == 0 {
            end += 1;
        }
        if end - start >= ZEROS_LEAST {
            out.push(start..end);
        }
        c = end.next_multiple_of(W);
    }
}
