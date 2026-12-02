//! The images of one program planned together ([`plan`]): the remaps of their code ([`Remap`]), the
//! deltas of their ARM64 code streams ([`Delta`]), and the references resolved ([`resolve`]).

use super::*;

/// The remap of an image of code of either architecture.
pub(crate) enum Remap {
    Arm64(arm64::remap::Remap),
    X86(x86::remap::Remap),
}

impl Remap {
    pub(super) fn compose(self, parent: &Remap) -> Remap {
        match (self, parent) {
            (Remap::Arm64(r), Remap::Arm64(p)) => Remap::Arm64(r.compose(p)),
            (Remap::X86(r), Remap::X86(p)) => Remap::X86(r.compose(p)),
            (r, _) => r,
        }
    }

    pub(super) fn is_identity(&self) -> bool {
        match self {
            Remap::Arm64(r) => r.is_identity(),
            Remap::X86(r) => r.is_identity(),
        }
    }
}

/// The remaps of the images of Mach-O and ELF files, by where each file's data is: of each
/// image of the file, its remap where it has one; and of the ARM64 images, what their code is
/// to the others' of their tree ([`Delta`]).
#[derive(Default)]
pub(crate) struct Remaps(
    HashMap<usize, Vec<Option<Arc<Remap>>>>,
    HashMap<usize, Vec<Option<Delta>>>,
    HashMap<usize, HashMap<usize, Delta>>,
);

impl Remaps {
    /// The remaps of the images of the file whose data is `d`.
    pub fn of(&self, d: &[u8]) -> &[Option<Arc<Remap>>] {
        self.0.get(&(d.as_ptr() as usize)).map_or(&[], |r| r)
    }

    /// The deltas of the images of the file whose data is `d`.
    pub fn deltas(&self, d: &[u8]) -> &[Option<Delta>] {
        self.1.get(&(d.as_ptr() as usize)).map_or(&[], |r| r)
    }

    /// The deltas of the sections of data ([`POINTERS`]) of the Mach-O file whose data is `d`, by
    /// their offsets in it: those of the images of a tree, coded against the root's.
    pub fn data(&self, d: &[u8]) -> Option<&HashMap<usize, Delta>> {
        self.2.get(&(d.as_ptr() as usize))
    }
}

/// The sections of data of a Mach-O image kept apart from the rest of the file, by name: tables
/// of pointers and such, of 4 or 8 bytes a value, which archive smaller on their own than amid
/// the rest, and of an image of a tree are coded against its root's (`exe-recons/arm64-delta`),
/// their words copied with their differences where LZ takes them as new.
///
/// On their own, the applications of `docs/macos-app-todo.md` archive to 1048.17 -> 1039.19 MB
/// (-0.86%; Discord.app, its Electron Framework's `__DATA_CONST,__const` of 6.5 MB, -4.6%;
/// Deskflow and Blender +0.1%). Chrome Framework's `__DATA_CONST,__const` (arm64, 12.5 MB) of
/// 156.0.8078.49 against .47's, at zstd -19: alone 1.73 MB, against .47's by LZ (`--patch-from`)
/// 0.92 MB, by bsdiff 0.25 MB, by words 0.44 MB; .76's against .49's 1.67, 1.56, 0.65 and 0.71
/// MB; of Electron 44 against 43, 1.03, 0.96, 1.43 and 0.88 MB. Against the root, the
/// applications 1053.10 -> 1048.17 MB (Chrome -1.3%). Strings and constants (`__cstring`,
/// `__TEXT,__const`) are not taken: their bytes move by any bytes, and LZ does better
/// (Electron's `__cstring` 2.37 MB alone, 0.15 MB by LZ, 1.94 MB by words); nor `__unwind_info`,
/// whose words do not move alike (0.43 MB alone and by words).
pub(super) const POINTERS: [&[u8]; 3] = [b"__DATA_CONST,__const", b"__DATA,__const", b"__AUTH_CONST,__const"];

/// The class of the pieces of a root's sections of data ([`POINTERS`]), apart.
pub(super) const DATA: &str = "macho/data";

/// The class of the data of a PE image's resources ([`Arch::Resource`]).
pub(super) const RESOURCE: &str = "pe/rsrc";

/// Whether formula `f` cuts the resources of a PE image apart ([`Arch::Resource`]): it takes the
/// image's place though it applies nothing, as a resource is then stored once with the same one
/// of other images (`takes_place`).
pub(crate) fn resources_apart(f: &Formula) -> bool {
    f.streams.iter().any(|s| s.class == RESOURCE)
}

/// The class of the copy of the root's code stream or section of data in a formula of an image
/// coded against it, which [`resolve`] makes the root's own.
pub(crate) const REFERENCE: &str = "exe/root";

/// The class of the code streams of ARM64 images, as `arm64::STREAM_NAMES` makes it.
pub(super) const CODE: &str = "arm64/CODE";

/// What the code stream of an ARM64 image's largest section, at `va`, or a section of data is to
/// the others of its tree: the root's, stored in pieces of `root_piece` bytes (`root` the
/// stream), or coded against the root's in pieces of `piece`.
#[derive(Clone)]
pub(crate) struct Delta {
    pub(super) va: u64,
    pub(super) root: Arc<Vec<u8>>,
    pub(super) is_root: bool,
    pub(super) root_piece: usize,
    pub(super) piece: usize,
}

/// The remaps of the ARM64 and x86 images of the Mach-O and ELF files among `files`: of those of
/// more than `min` bytes of code (half a solid block's bound), a maximum spanning forest of how
/// alike they are (`Signature`; not at all, of different architectures), each image remapped to
/// its parent's, composed with its parent's own. (Streams over half the bound of a solid block
/// are cut into pieces put with those alike of other streams; shorter ones go one after another
/// as their files do, rarely with their parents': remapped, they cost more.) Of each ARM64 tree,
/// the deltas of its images ([`Delta`]).
pub(crate) fn plan(files: &[&[u8]], threads: usize, min: usize) -> Remaps {
    if !REMAP.get() {
        return Remaps::default();
    }
    // each image: its file, its index in the file, its architecture (x86-64, x86-32 or ARM64)
    // and its code sections
    let mut images = Vec::new();
    for (i, d) in files.iter().enumerate() {
        for (arch, code) in code_images(d) {
            let k = match arch {
                Arch::X86(_, k) | Arch::Arm64(k) => k,
                _ => unreachable!("an image of code"),
            };
            let secs: Vec<(u64, &[u8])> = code.iter().map(|&(va, off, size)| (va, &d[off..off + size])).collect();
            if secs.iter().map(|s| s.1.len()).sum::<usize>() > min {
                images.push((i, k, arch, secs));
            }
        }
    }
    if images.len() < 2 {
        return Remaps::default();
    }
    // (x86 code parsed once, for its signature and its matches)
    let parsed = aqr_common::pool::par_map(images.len(), threads, |i| match images[i].2 {
        Arch::X86(is64, _) => Some(x86::remap::Image::new(&images[i].3, is64)),
        _ => None,
    });
    let signatures = aqr_common::pool::par_map(images.len(), threads, |i| match &parsed[i] {
        Some(image) => image.signature(),
        None => arm64::remap::signature(&images[i].3),
    });
    let n = images.len();
    let same = |i: usize, j: usize| match (images[i].2, images[j].2) {
        (Arch::X86(a, _), Arch::X86(b, _)) => a == b,
        (a, b) => std::mem::discriminant(&a) == std::mem::discriminant(&b),
    };
    let rows = aqr_common::pool::par_map(n, threads, |i| {
        (0..n)
            .map(|j| match () {
                _ if i == j => 1.0,
                _ if !same(i, j) => 0.0,
                _ => signatures[i].alike(&signatures[j]),
            })
            .collect()
    });
    let (order, parents) = crate::sets::tree(&rows, MIN_ALIKE.get());
    let raw = aqr_common::pool::par_map(n, threads, |i| {
        let p = parents[i]?;
        let (a, b) = (order[p], order[i]);
        Some(match (&parsed[a], &parsed[b]) {
            (Some(a), Some(b)) => Remap::X86(x86::remap::Remap::of(a, b)),
            _ => Remap::Arm64(arm64::remap::Remap::new(&images[a].3, &images[b].3)),
        })
    });
    drop(parsed);
    // (in order, parents first)
    let mut composed: Vec<Option<Arc<Remap>>> = Vec::with_capacity(n);
    for (i, r) in raw.into_iter().enumerate() {
        let r = r.map(|r| match parents[i].and_then(|p| composed[p].as_deref()) {
            Some(p) => r.compose(p),
            None => r,
        });
        composed.push(r.filter(|r| !r.is_identity()).map(Arc::new));
    }
    let mut out: HashMap<usize, Vec<Option<Arc<Remap>>>> = HashMap::new();
    for (i, r) in composed.into_iter().enumerate() {
        let Some(r) = r else { continue };
        let (file, k, ..) = &images[order[i]];
        let v = out.entry(files[*file].as_ptr() as usize).or_default();
        v.resize(v.len().max(k + 1), None);
        v[*k] = Some(r);
    }
    // the ARM64 trees: each image of a parent coded against its root, whose code stream (of its
    // largest section) is made here for them
    let root_of = |mut i: usize| {
        while let Some(p) = parents[i] {
            i = p;
        }
        i
    };
    let largest = |i: usize| images[order[i]].3.iter().copied().max_by_key(|s| s.1.len());
    let roots: Vec<usize> = (0..n)
        .filter(|&i| matches!(images[order[i]].2, Arch::Arm64(_)) && parents[i].is_some())
        .map(root_of)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let codes = aqr_common::pool::par_map(roots.len(), threads, |r| {
        let (va, code) = largest(roots[r]).expect("an image of code");
        Arc::new(arm64::encode(code, va).streams()[0].clone())
    });
    let code_of: HashMap<usize, Arc<Vec<u8>>> = roots.into_iter().zip(codes).collect();
    let piece_min = PIECE_MIN.get();
    let (piece, root_piece) = ((min * 2 / PIECE_SHARE.get()).max(piece_min), (min * 2).max(piece_min));
    let mut deltas: HashMap<usize, Vec<Option<Delta>>> = HashMap::new();
    for i in (0..n).filter(|&i| matches!(images[order[i]].2, Arch::Arm64(_))) {
        let Some(root) = code_of.get(&root_of(i)) else { continue };
        let ((file, k, ..), (va, _)) = (&images[order[i]], largest(i).expect("an image of code"));
        let v = deltas.entry(files[*file].as_ptr() as usize).or_default();
        v.resize(v.len().max(k + 1), None);
        v[*k] = Some(Delta { va, root: root.clone(), is_root: parents[i].is_none(), root_piece, piece });
    }
    // the sections of data of the Mach-O images of each tree, of either architecture: those of
    // the root that one of its images has too (by name), each against the root's
    let sections = |i: usize| -> Vec<(Vec<u8>, usize, usize)> {
        let (file, k, ..) = images[order[i]];
        let Some(image) = macho::images(files[file]).and_then(|mut v| (k < v.len()).then(|| v.swap_remove(k))) else {
            return Vec::new();
        };
        image.data.into_iter().filter(|s| POINTERS.contains(&&s.0[..]) && s.2 >= piece_min).collect()
    };
    let of: Vec<Vec<(Vec<u8>, usize, usize)>> = aqr_common::pool::par_map(n, threads, sections);
    let mut data: HashMap<usize, HashMap<usize, Delta>> = HashMap::new();
    for i in (0..n).filter(|&i| parents[i].is_some()) {
        let r = root_of(i);
        let file = |i: usize| files[images[order[i]].0];
        for (name, off, _) in &of[i] {
            let Some(&(_, roff, rsize)) = of[r].iter().find(|s| &s.0 == name) else { continue };
            let root = data.entry(file(r).as_ptr() as usize).or_default().entry(roff).or_insert_with(|| Delta {
                va: 0,
                root: Arc::new(file(r)[roff..roff + rsize].to_vec()),
                is_root: true,
                root_piece,
                piece,
            });
            let child = Delta { is_root: false, ..root.clone() };
            data.entry(file(i).as_ptr() as usize).or_default().insert(*off, child);
        }
    }
    Remaps(out, deltas, data)
}

/// The code stream `code` of a section at `va` of an image of `delta`, in `f`: in pieces apart
/// of the root's, or coded against it in pieces; as it is otherwise.
/// The application of `module` (ARM64's, with or without remaps) to the `streams` of a section at `va`,
/// its first the code (against `delta`, if it is of this section), the others by `names`.
pub(super) fn arm64_apply(
    f: &mut Formula,
    module: aqr_formula::Module,
    streams: &[Vec<u8>],
    names: &[&str],
    va: u64,
    delta: Option<&Option<Delta>>,
    size: u64,
) -> Node {
    let delta = delta.and_then(Option::as_ref);
    let inputs = std::iter::zip(streams, names)
        .enumerate()
        .map(|(i, (s, name))| match i {
            0 => code_stream(f, s, va, delta),
            _ => f.push(format!("arm64/{name}"), s.clone()),
        })
        .collect();
    Node::apply(module, va.to_le_bytes().to_vec(), inputs, size)
}

/// Orders `sections` by offset, a CIL section before those within it.
pub(super) fn sort_sections(sections: &mut [(u64, usize, usize, Arch)]) {
    sections.sort_by_key(|s| (s.1, !matches!(s.3, Arch::Cil(_))));
}

pub(super) fn code_stream(f: &mut Formula, code: &[u8], va: u64, delta: Option<&Delta>) -> Node {
    match delta.filter(|d| d.va == va) {
        Some(d) => against(f, code, d, CODE, "arm64-delta"),
        None => f.push(CODE, code.to_vec()),
    }
}

/// `code` (a stream of code or a section of data, of `class`) of `d`, in `f`: in pieces apart
/// of the root's, or coded against it in pieces (their streams of `delta`'s classes); as it is
/// otherwise.
pub(super) fn against(f: &mut Formula, code: &[u8], d: &Delta, class: &'static str, delta: &str) -> Node {
    if d.is_root {
        if code != &d.root[..] {
            return f.push(class, code.to_vec());
        }
        return Node::concat(code.chunks(d.root_piece).map(|p| f.push_apart(class, p.to_vec())));
    }
    let size = d.root_piece;
    let refs = arm64::delta::references(&d.root, size, code, d.piece, MOST.get(), SAMPLE.get());
    let Node::Slice { stream: root, .. } = f.push_apart(REFERENCE, Bytes::shared(d.root.clone())) else {
        unreachable!("a stream's slice")
    };
    let piece = |j: usize| (j * size, (d.root.len() - j * size).min(size));
    let parts = refs.iter().zip(code.chunks(d.piece)).map(|(js, b)| {
        let a: Vec<u8> = js.iter().flat_map(|&j| &d.root[piece(j).0..][..piece(j).1]).copied().collect();
        let st = arm64::delta::encode(&a, b);
        // (where little of it is copied, as it is)
        if js.is_empty() || st[arm64::delta::EXTRA].len() > b.len() / 10 * 9 {
            return f.push(class, b.to_vec());
        }
        let reference = Node::concat(js.iter().map(|&j| Node::slice(root, piece(j).0 as u64, piece(j).1 as u64)));
        let inputs = std::iter::once(reference)
            .chain(st.into_iter().zip(arm64::delta::STREAM_NAMES).map(|(s, n)| f.push(format!("{delta}/{n}"), s)))
            .collect();
        Node::apply(ARM64_DELTA, Vec::new(), inputs, b.len() as u64)
    });
    let parts: Vec<Node> = parts.collect();
    Node::concat(parts)
}

/// The copies of the roots' code streams in `f` ([`REFERENCE`]) made the roots' own where `f`
/// holds them: each slice of a copy (pieces of the root's stream, one after another) the
/// root's pieces of the same bytes (streams apart). A copy may have been compacted already, its
/// slices moved; one with a slice not of such pieces is left as it is. (The copies are then
/// sliced no more, for [`Formula::compact`] to drop.)
pub(crate) fn resolve(f: &mut Formula) {
    let copies: HashSet<usize> = (0..f.streams.len()).filter(|&s| f.streams[s].class == REFERENCE).collect();
    if copies.is_empty() {
        return;
    }
    let hash = |d: &[u8]| xxhash_rust::xxh3::xxh3_64(d);
    let ps: Vec<usize> =
        (0..f.streams.len()).filter(|&s| f.streams[s].apart && [CODE, DATA].contains(&&*f.streams[s].class)).collect();
    let pieces: HashMap<(usize, u64), usize> =
        ps.iter().map(|&s| ((f.streams[s].data.len(), hash(&f.streams[s].data)), s)).collect();
    let mut lens: Vec<usize> = ps.iter().map(|&s| f.streams[s].data.len()).collect();
    lens.sort_unstable_by(|a, b| b.cmp(a));
    lens.dedup();
    // the pieces of `d`, one after another
    let of = |d: &[u8]| -> Option<Vec<Node>> {
        let (mut out, mut at) = (Vec::new(), 0);
        while at < d.len() {
            let (p, n) = lens.iter().find_map(|&n| {
                let d = d.get(at..at + n)?;
                Some((pieces.get(&(n, hash(d))).copied().filter(|&p| f.streams[p].data[..] == *d)?, n))
            })?;
            out.push(Node::slice(p, 0, n as u64));
            at += n;
        }
        Some(out)
    };
    // (each slice of a copy: the pieces of its bytes, if any)
    let mut to: HashMap<(usize, u64, u64), Option<Vec<Node>>> = HashMap::new();
    f.visit(&mut |n| {
        if let &Node::Slice { stream: s, start: a, len: l } = n
            && copies.contains(&s)
        {
            to.entry((s, a, l)).or_insert_with(|| of(f.streams[s].data.get(a as usize..)?.get(..l as usize)?));
        }
    });
    let left: HashSet<usize> = to.iter().filter(|(_, p)| p.is_none()).map(|(k, _)| k.0).collect();
    f.map_slices(&mut |s, a, l| match to.get(&(s, a, l)) {
        Some(Some(ps)) if !left.contains(&s) => Node::concat(ps.clone()),
        _ => Node::slice(s, a, l),
    });
}
