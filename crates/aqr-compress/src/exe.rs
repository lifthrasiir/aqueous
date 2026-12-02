//! Executables: aqr-exe's filters on each executable section, the x86 disfilter or the ARM64
//! filter, the rest of the file sliced in between (§4.2, example 1). PE images, and Mach-O
//! images, thin or in a universal file (whose images of other architectures are kept with
//! the rest). Of a .NET image, the section holding the metadata goes through the CIL filter,
//! the native code of a ReadyToRun image within what that keeps as it is. The rest of the file,
//! and what the CIL filter keeps as it is, are contents (`Stream::content`): scanned in turn,
//! e.g. for the images among the resources. Of a PE image, its tables of known layouts outside
//! the code are taken too: the base relocations by `exe-recons/pe-reloc`, the tables of exports,
//! imports and runtime functions by `recs-fields`, their numbers as deltas; the data of each of
//! its resources, a content of its own (so that the same resource of another image is stored
//! once, a language's DLL of resources and its program's, say); of an NSIS
//! installer, the files its data stores, each a content of its format ([`crate::nsis`]); of an Inno
//! Setup installer, the LZMA streams of its file data rebuilt from their data, and 4.0's zlib
//! streams recompressed in turn ([`aqr_inno`]). Of a 64-bit Mach-O
//! image, the symbol table and its string table by `exe-recons/macho-symtab`; of its `__DWARF`
//! segment, its DWARF by aqr-dwarf's modules ([`crate::dwarf`]). ELF images, of their code and
//! their DWARF.
//!
//! The ARM64 and x86 images of the Mach-O and ELF files of an archive alike (other versions of
//! one program) are planned beforehand ([`plan`]) as a forest, each image's targets (of BL and
//! ADRP; of calls, jumps and RIP-relative addresses) remapped to its parent's address space, as
//! its parent's are to its own, by `exe-recons/arm64-remap` and `exe-recons/x86-remap`; so that
//! their code streams match where the code moved, for the pieces of streams of a class put
//! together (aqr-formula's `merge_plan`). The code stream of an ARM64 image's largest section is
//! coded against that of its tree's root besides (`exe-recons/arm64-delta`), in pieces (of a
//! fourth of a solid block, [`PIECE_SHARE`]) each against [`MOST`] of the root's, which keeps its
//! stream in pieces of a block's bound apart (a block each), so that a piece decodes with no more
//! than a block's bound of them: the
//! image's formula holds a copy of the root's stream ([`REFERENCE`]), which [`resolve`] makes
//! the root's own once the formulas are put together.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use aqr_decompress::{ARM64, ARM64_DELTA, ARM64_REMAP, CIL, MACHO_CODESIGN, MACHO_SYMTAB, PE_RELOC, X86, X86_REMAP};
use aqr_exe::arch::{arm64, cil, x86};
use aqr_exe::format::pe::{TableKind, locate_code, resources, tables};
use aqr_exe::format::{elf, macho};
use aqr_exe::{reloc, symtab};
use aqr_formula::{Apply, Bytes, Formula, Kind, Node, Resource};
use aqr_infer_recs::formula::{Field, How};

/// What a range of a file holds: code, or a table of a PE image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arch {
    /// x86-64 if true, else x86-32, of image `k` of the file (as `Arm64`).
    X86(bool, usize),
    /// Of image `k` of the file (whose remap, if any, is the `k`-th).
    Arm64(usize),
    /// .NET metadata and IL, the metadata root at this offset (the virtual address is the
    /// section's RVA).
    Cil(usize),
    Table(TableKind),
    /// The symbol table of a Mach-O image, of its string table at `stroff` of `strsize` bytes,
    /// its external symbols from `ext` on.
    Symbols {
        ext: u32,
        stroff: usize,
        strsize: usize,
    },
    /// Output `k` of the outputs [`symbols`] made.
    Output(usize),
    /// A file of this format, stored in an NSIS installer's data ([`crate::nsis`]): a content
    /// of its own.
    Stored(&'static str),
    /// The `k`-th LZMA stream of an Inno Setup installer's file data ([`aqr_inno`]): rebuilt from
    /// its data, a content of its own.
    Inno(usize),
    /// A zlib stream of an Inno Setup installer (4.0's chunks of file data and setup program,
    /// [`aqr_inno::zlib_streams`]): a content of its format, recompressed in turn.
    InnoZlib,
    /// Data compressed already (of an Inno Setup installer's data, what is not taken), kept as it
    /// is in a stream of its own: in the rest, it would have the rest's compressible bytes stored
    /// as they are along with it.
    Kept,
    /// The data of a resource of a PE image: a content of its own, so that the same resource in
    /// another image is the same content, stored once ([`Formula::share_slices`]), rather than
    /// bytes amid the rest cut elsewhere in each.
    Resource,
    /// A Mach-O image's code signature, left out (for `exe-recons/macho-codesign` to put back).
    Signature,
    /// A section of data of a Mach-O image coded against its tree's root's, or the root's
    /// ([`Remaps::data`]).
    Data,
}

aqr_common::zopt_namespace!("exe", "executable files (aqr-compress)");

aqr_common::zopt! {
    /// The level from which an Inno Setup installer's LZMA streams are opened (slow for their
    /// bytes).
    static INNO_LEVEL: Opt<u8> = Opt::value("inno-level", 4, "the lowest level at which Inno Setup's LZMA streams are opened");
    /// Bytes of an installer's data kept apart ([`Arch::Kept`]) at least: those between its streams
    /// (their heads) are left with the rest.
    static MIN_KEPT: Opt<usize> = Opt::size("exe:min-kept", 64, "installer data kept apart of at least this many bytes");
    /// Whether an Inno Setup 4.0 installer's zlib streams are recompressed in turn
    /// ([`aqr_inno::zlib_streams`]).
    static INNO_ZLIB: Opt<bool> = Opt::flag("exe:inno-zlib", true, "recompress Inno Setup 4.0's zlib chunks and setup program");
    /// Whether an Inno Setup installer's LZMA stream split is put back as it was where nothing is
    /// made of its data ([`crate::Undo`]).
    static INNO_UNDO: Opt<bool> = Opt::flag("exe:inno-undo", true, "put an Inno Setup LZMA stream back where nothing is made of its data");
    /// Whether an Inno Setup installer's LZMA stream that the probe turns down is split still,
    /// kept beside its coded bytes for the batch to choose ([`crate::Undo::defer`]). Off: the
    /// batch's trial (`choose`) turns them down again (WinUHA 2.0's Beta and RC1), the time spent
    /// (0.31 -> 0.49 s), though all taken they come to less (-Z no-smaller: 4.02 MB, not 4.18).
    static INNO_DEFER: Opt<bool> = Opt::flag("exe:inno-defer", false, "keep a split the probe turns down beside its stream, for the batch to choose");
    /// The data of PE resources shorter than this is left with the rest ([`Arch::Resource`]);
    static MIN_RESOURCE: Opt<usize> =
        Opt::size("exe:min-resource", 1 << 10, "PE resources' data shorter than this is left with the rest");
    /// Whether the data of a PE image's resources is taken apart ([`Arch::Resource`]).
    static RESOURCES: Opt<bool> = Opt::flag("exe:resources", true, "take a PE image's resources apart, each a content");
    /// Tables shorter than this are left with the rest.
    static MIN_TABLE: Opt<usize> = Opt::size("exe:min-table", 64, "tables shorter than this are left with the rest");
    /// Symbol tables shorter than this, with their string tables, are left with the rest: the
    /// module would cost more.
    static MIN_SYMBOLS: Opt<usize> = Opt::size("exe:min-symbols", 16 << 10, "symbol tables with their strings shorter than this are left alone");
    /// Whether a PE image's base relocations are predicted of its x86 code ([`predict_relocs`]).
    static RELOC_PREDICT: Opt<bool> = Opt::flag("exe:reloc-predict", true, "predict a PE image's base relocations of its x86 code");
    /// Whether the code of Mach-O and ELF images is remapped against those of their tree's root.
    static REMAP: Opt<bool> = Opt::flag("exe:remap", true, "remap the code of images against those of the same tree");
    /// Whether a Mach-O image's code signature is left out, for the module to put it back.
    static CODESIGN: Opt<bool> = Opt::flag("exe:codesign", true, "take a Mach-O image's code signature out of the rest");
    /// Images less alike than this (`Signature::alike`) have no parent: builds of aqr a day
    /// apart are 0.14 to 0.16 alike (their code remapped 33 to 36% smaller against each other),
    /// Chrome's 156.0.8078.49 and .76 0.36, Electron 42 and 43 0.21 (20%), Chromium and Electron
    /// 0.05 (0.7%), programs not related 0.003.
    static MIN_ALIKE: Opt<f64> = Opt::value("exe:min-alike", 0.1, "images less alike than this have no parent in a tree");
    /// The pieces of an ARM64 code stream coded against its root's are of 1/this of a solid
    /// block's bound (and of [`PIECE_MIN`] at least), and those of the root's stream (a stream each,
    /// apart) of the bound: with [`MOST`] of the root's, a piece decodes from a block's bound.
    ///
    /// With a bound of 16 MiB, of Electron 43 to 44 (arm64), its code stream against the root's
    /// archives to 14.3 MB whole (`aqr-exe-bench-delta`, zstd -19), of pieces of 4 MiB each against
    /// three of 4 MiB 15.0 MB, against two of 8 MiB 15.0 MB, against one of 16 MiB 16.1 MB, of 8 MiB
    /// against one of 8 MiB 23.5 MB; but the root's stream is larger in pieces, at zstd -9 by 6.1%,
    /// 2.9% and 1.9% in pieces of 4, 8 and 16 MiB (Chrome 156.0.8078.47's). As `aqr -c` archives
    /// them, of the arm64 images of Chrome Framework .47 and .49, .49 and .76, and Electron Framework
    /// 43 and 44: 90.06, 97.29, 97.35 MB against two of 8 MiB; 88.71, 96.04, 97.75 MB against one of
    /// 16 MiB (the first, against three of 4 MiB, 91.56 MB).
    static PIECE_SHARE: Opt<usize> = Opt::value("exe:piece-share", 4, "an ARM64 code piece is 1/N of a block's bound (against the root's)");
    /// The least pieces ([`PIECE_SHARE`]).
    static PIECE_MIN: Opt<usize> = Opt::size("exe:piece-min", 64 << 10, "the least bytes of a piece coded against the root's");
    /// The pieces of the root's stream that a piece is coded against at most.
    static MOST: Opt<usize> = Opt::value("exe:piece-most", 1, "the pieces of the root's stream that a piece is coded against at most");
    /// One word in 2^this, by its content, looked up for matches to pick the root's pieces.
    static SAMPLE: Opt<u32> = Opt::value("exe:piece-sample", 3, "words sampled for matches to pick the root's pieces: one in 2^N");
}

pub(crate) fn pe(d: &[u8], opt: &crate::Options, depth: u32, cx: &crate::Cx) -> Option<Formula> {
    let code = locate_code(&mut Cursor::new(d)).ok()?;
    let arch = match code.machine {
        0x14c | 0x8664 => Some(Arch::X86(code.is64, 0)),
        0xaa64 => Some(Arch::Arm64(0)),
        _ => None,
    };
    let within = |off: u64, size: usize| {
        let off = usize::try_from(off).ok().filter(|&o| o < d.len())?;
        Some((off, size.min(d.len() - off)))
    };
    let mut sections: Vec<_> = code
        .sections
        .iter()
        .filter_map(|&(va, off, size)| Some((va, within(off, size)?, arch?)))
        .map(|(va, (off, size), arch)| (va, off, size, arch))
        .collect();
    if let Some(cli) = code.cli {
        let (rva, off, size) = cli.section;
        if let Some((off, size)) = within(off, size).filter(|&(_, size)| cli.metadata < size) {
            sections.push((rva as u64, off, size, Arch::Cil(cli.metadata)));
        }
    }
    // the tables outside the code
    let code: Vec<_> = sections.iter().map(|s| s.1..s.1 + s.2).collect();
    let min_table = MIN_TABLE.get();
    sections.extend(
        tables(d)
            .into_iter()
            .filter(|t| t.len >= min_table && !code.iter().any(|c| t.off < c.end && c.start < t.off + t.len))
            .map(|t| (0, t.off, t.len, Arch::Table(t.kind))),
    );
    // the data of its resources, each a content of its own
    if RESOURCES.get() {
        let min = MIN_RESOURCE.get();
        let taken: Vec<_> = sections.iter().map(|s| s.1..s.1 + s.2).collect();
        sections.extend(
            resources(d)
                .into_iter()
                .filter(|r| r.len() >= min && !taken.iter().any(|t| r.start < t.end && t.start < r.end))
                .map(|r| (0, r.start, r.len(), Arch::Resource)),
        );
    }
    // the files stored in an installer's data
    for b in crate::nsis::in_pe(d).unwrap_or_default().into_iter().filter(|b| b.len() >= crate::nsis::MIN_BLOCK.get()) {
        if let Some(format) = crate::nsis::format(&d[b.clone()]) {
            sections.push((0, b.start, b.len(), Arch::Stored(format.name())));
        }
    }
    // the LZMA streams of an Inno Setup installer's data (slow for their bytes: from level 4),
    // each where its data may archive smaller than it (not of executables packed already)
    let inno = match opt.level.scale() >= INNO_LEVEL.get() && opt.recompresses() {
        true => aqr_inno::split(d, opt.threads),
        false => Vec::new(),
    };
    // (those turned down kept beside their coded bytes still where that may be, for the batch to
    // choose: [`crate::Undo::defer`]; the split is made already)
    let defers = INNO_DEFER.get() && cx.defers.get();
    let (mut inno, close): (Vec<_>, Vec<_>) = inno.into_iter().partition(|p| inno_pays(p, d, opt, depth, cx));
    let close_at: HashSet<usize> = close.iter().filter(|_| defers).map(|p| p.range.start).collect();
    if defers {
        inno.extend(close);
        inno.sort_by_key(|p| p.range.start);
    }
    // its zlib streams (4.0's), each recompressed in turn as a zlib stream
    let zlib = match opt.recompresses() && INNO_ZLIB.get() {
        true => aqr_inno::zlib_streams(d, |s| crate::flate::zlib_deflate(s).map(|r| r.end + 4)),
        false => Vec::new(),
    };
    // (and the rest of its data, the setup header and the setup program, compressed: apart from
    // the rest of the image)
    if let Some(t) = aqr_inno::table(d).filter(|_| aqr_inno::end(d).is_some()) {
        let mut taken: Vec<_> = inno.iter().map(|p| p.range.clone()).chain(zlib.iter().cloned()).collect();
        taken.sort_by_key(|r| r.start);
        let mut at = t.data;
        let min_kept = MIN_KEPT.get();
        for r in taken.into_iter().chain(std::iter::once(t.total.min(d.len())..usize::MAX)) {
            if r.start >= at + min_kept {
                sections.push((0, at, r.start - at, Arch::Kept));
            }
            at = at.max(r.end);
        }
    }
    sections.extend(zlib.iter().map(|r| (0, r.start, r.len(), Arch::InnoZlib)));
    sections.extend(inno.iter().enumerate().map(|(k, p)| (0, p.range.start, p.range.len(), Arch::Inno(k))));
    let f = filtered(d, "pe", sections, &[], &[], None, &[], inno)?;
    let mut undos = inno_undos(&f);
    undos.iter_mut().for_each(|u| u.defer = close_at.contains(&u.coded.start));
    undos.retain(|u| u.defer || INNO_UNDO.get());
    cx.undo.borrow_mut().extend(undos);
    Some(f)
}

/// The LZMA streams of an Inno Setup installer's data split in formula `f` (of [`pe`]), to be
/// undone where nothing is made of their data ([`crate::Undo`]): each application of `lzma-recons`
/// among the parts of its root, by where its output is in the installer.
fn inno_undos(f: &Formula) -> Vec<crate::Undo> {
    let Node::Concat(parts) = &f.root else { return Vec::new() };
    let mut at = 0usize;
    let mut undos = Vec::new();
    for n in parts {
        let len = n.len() as usize;
        if let Node::Apply(a) = n
            && a.module == aqr_lzma::formula::MODULE
            && let [Node::Slice { stream, .. }, record, ..] = &a.inputs[..]
        {
            undos.push(crate::Undo {
                stream: *stream,
                coded: at..at + len,
                record: record.len() as usize,
                kept: "pe/kept",
                defer: false,
            });
        }
        at += len;
    }
    undos
}

/// An image's code: `(virtual address, offset, size)` of each section, within its file.
type Code = Vec<(u64, usize, usize)>;

/// The images of code of the Mach-O or ELF file `d`, x86 or ARM64: of each, its architecture
/// (its index in the file within) and its code.
fn code_images(d: &[u8]) -> Vec<(Arch, Code)> {
    let arch = |x86: bool, arm64: bool, is64: bool, k: usize| match () {
        _ if x86 => Some(Arch::X86(is64, k)),
        _ if arm64 => Some(Arch::Arm64(k)),
        _ => None,
    };
    if let Some(images) = macho::images(d) {
        let arch = |(k, i): (usize, macho::Image)| {
            Some((arch(i.is_x86(), i.cputype == macho::CPU_TYPE_ARM64, i.is64(), k)?, i.sections))
        };
        images.into_iter().enumerate().filter_map(arch).collect()
    } else if let Some(i) = elf::image(d) {
        arch(i.is_x86(), i.machine == elf::EM_AARCH64, i.is64(), 0).map(|a| (a, i.code)).into_iter().collect()
    } else {
        Vec::new()
    }
}

/// Whether `d` is a Mach-O or ELF file, whose images [`plan`] may remap.
pub(crate) fn remappable(d: &[u8]) -> bool {
    macho::starts(d) || elf::starts(d)
}

fn with_arch((a, code): (Arch, Code)) -> impl Iterator<Item = (u64, usize, usize, Arch)> {
    code.into_iter().map(move |(va, off, size)| (va, off, size, a))
}

/// The formula of ELF file `d`, its code remapped as `remaps` tells. (Its tables are left
/// in the rest: `.eh_frame_hdr`'s and the relocations as `recs-fields` takes them do not
/// archive smaller.)
pub(crate) fn elf(d: &[u8], remaps: &[Option<Arc<Remap>>], deltas: &[Option<Delta>]) -> Option<Formula> {
    let sections = code_images(d).into_iter().flat_map(with_arch);
    // (compressed sections are left to the scan of the rest)
    let debug: Vec<_> = elf::image(d)
        .map(|i| i.sections)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.flags & elf::SHF_COMPRESSED == 0)
        .filter_map(|s| {
            let section = aqr_dwarf::Section::by_name(&s.name)?;
            Some(crate::dwarf::Debug { section, image: 0, off: s.off, size: s.size })
        })
        .collect();
    filtered(d, "elf", sections.collect(), remaps, deltas, None, &debug, Vec::new())
}

/// The formula of Mach-O file `d`, its images remapped as `remaps` tells (by image).
pub(crate) fn macho(
    d: &[u8],
    remaps: &[Option<Arc<Remap>>],
    deltas: &[Option<Delta>],
    data: Option<&HashMap<usize, Delta>>,
) -> Option<Formula> {
    let images = macho::images(d)?;
    let sections = code_images(d).into_iter().flat_map(with_arch);
    let symbols = images.iter().filter_map(|i| i.symtab).map(|s| {
        let arch = Arch::Symbols { ext: s.ext, stroff: s.stroff, strsize: s.strsize };
        (0, s.symoff, s.nsyms as usize * 16, arch)
    });
    let min_symbols = MIN_SYMBOLS.get();
    let symbols = symbols.filter(|s| matches!(s.3, Arch::Symbols { strsize, .. } if s.2 + strsize >= min_symbols));
    let debug: Vec<_> = images
        .iter()
        .enumerate()
        .flat_map(|(image, i)| {
            i.debug.iter().filter_map(move |(name, off, size)| {
                let section = aqr_dwarf::Section::by_name(name)?;
                Some(crate::dwarf::Debug { section, image, off: *off, size: *size })
            })
        })
        .collect();
    // the code signatures whose code slots are the pages' hashes, left out of the rest and put
    // back by `exe-recons/macho-codesign` (around all of the file)
    let signatures: Vec<_> = images
        .iter()
        .filter_map(|i| i.signature.map(|(at, n)| (i.range.start, at, n)))
        .filter(|_| CODESIGN.get())
        .collect();
    let signed = aqr_exe::codesign::encode(d, &signatures);
    let left: Vec<_> = signed.iter().flat_map(|s| &s.ranges).map(|r| (0, r.start, r.len(), Arch::Signature)).collect();
    // the sections of data coded against those of the root of the image's tree, or the root's
    let pointers: Vec<_> = images
        .iter()
        .flat_map(|i| &i.data)
        .filter(|s| {
            data.is_some_and(|m| m.contains_key(&s.1)) || POINTERS.contains(&&s.0[..]) && s.2 >= MIN_TABLE.get()
        })
        .map(|s| (0, s.1, s.2, Arch::Data))
        .collect();
    let all = sections.chain(symbols).chain(left).chain(pointers).collect();
    let mut f = filtered(d, "macho", all, remaps, deltas, data, &debug, Vec::new())?;
    if let Some(s) = signed {
        // (unless a signature overlapped what went before, and was kept in the rest)
        let without: usize = s.ranges.iter().map(|r| r.len()).sum();
        if f.root.len() == (d.len() - without) as u64 {
            let body = std::mem::replace(&mut f.root, Node::Concat(Vec::new()));
            let sigs = f.push("macho-sign/SIGS", s.sigs);
            f.root = Node::apply(MACHO_CODESIGN, s.params, vec![body, sigs], d.len() as u64);
        }
    }
    Some(f)
}

/// The remap of an image of code of either architecture.
pub(crate) enum Remap {
    Arm64(arm64::remap::Remap),
    X86(x86::remap::Remap),
}

impl Remap {
    fn compose(self, parent: &Remap) -> Remap {
        match (self, parent) {
            (Remap::Arm64(r), Remap::Arm64(p)) => Remap::Arm64(r.compose(p)),
            (Remap::X86(r), Remap::X86(p)) => Remap::X86(r.compose(p)),
            (r, _) => r,
        }
    }

    fn is_identity(&self) -> bool {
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
const POINTERS: [&[u8]; 3] = [b"__DATA_CONST,__const", b"__DATA,__const", b"__AUTH_CONST,__const"];

/// The class of the pieces of a root's sections of data ([`POINTERS`]), apart.
const DATA: &str = "macho/data";

/// The class of the data of a PE image's resources ([`Arch::Resource`]).
const RESOURCE: &str = "pe/rsrc";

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
const CODE: &str = "arm64/CODE";

/// What the code stream of an ARM64 image's largest section, at `va`, or a section of data is to
/// the others of its tree: the root's, stored in pieces of `root_piece` bytes (`root` the
/// stream), or coded against the root's in pieces of `piece`.
#[derive(Clone)]
pub(crate) struct Delta {
    va: u64,
    root: Arc<Vec<u8>>,
    is_root: bool,
    root_piece: usize,
    piece: usize,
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
fn arm64_apply(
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
fn sort_sections(sections: &mut [(u64, usize, usize, Arch)]) {
    sections.sort_by_key(|s| (s.1, !matches!(s.3, Arch::Cil(_))));
}

fn code_stream(f: &mut Formula, code: &[u8], va: u64, delta: Option<&Delta>) -> Node {
    match delta.filter(|d| d.va == va) {
        Some(d) => against(f, code, d, CODE, "arm64-delta"),
        None => f.push(CODE, code.to_vec()),
    }
}

/// `code` (a stream of code or a section of data, of `class`) of `d`, in `f`: in pieces apart
/// of the root's, or coded against it in pieces (their streams of `delta`'s classes); as it is
/// otherwise.
fn against(f: &mut Formula, code: &[u8], d: &Delta, class: &'static str, delta: &str) -> Node {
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

/// Whether a stream of an Inno Setup installer `d`, `depth` formats deep, may pay split
/// ([`aqr_formula::probe`]): its data judged as it is, or, the files in it recompressed in turn
/// counted as nothing (as [`crate::probe`] does), where the data compresses by a quarter at
/// least itself. An installer's files are executables and the like, which a scan finds all of
/// the data, though they may be packed already (by UPX or PECompact): the stream is then about as
/// small as they come, and the data hardly compresses (WinUHA 2.0's installers: a zstd sample
/// takes 10% off, ALZip 12.37's 44%).
fn inno_pays(p: &aqr_inno::Piece, d: &[u8], opt: &crate::Options, depth: u32, cx: &crate::Cx) -> bool {
    let Some(probe) = crate::probe(opt, depth) else { return true };
    let pays = |probe: aqr_formula::probe::Probe| {
        let held = || cx.held_by_others(&p.data, d) as u8 as f64;
        probe.pays(&cx.enc, p.range.len(), || Some(p.record.len()), &p.data, held, Kind::Unknown)
    };
    let compresses = || cx.enc.least(&p.data, p.data.len() / 4 * 3).is_ok_and(|n| n <= p.data.len() / 4 * 3);
    pays(aqr_formula::probe::Probe::flat(aqr_archive::archivers(opt.level))) || compresses() && pays(probe)
}

/// `d` with each of `sections`, `(virtual address, offset, size, code)` within `d`, through
/// its filter (or a table as its layout tells), and the rest of `d` in a stream of `class`; `None` where none is filtered.
/// The images' code is remapped as `remaps` tells.
/// The sections within a CIL section are filtered within what the CIL filter keeps as it is
/// (where whole within a range of it).
#[allow(clippy::too_many_arguments)]
fn filtered(
    d: &[u8],
    class: &'static str,
    mut sections: Vec<(u64, usize, usize, Arch)>,
    remaps: &[Option<Arc<Remap>>],
    deltas: &[Option<Delta>],
    data: Option<&HashMap<usize, Delta>>,
    debug: &[crate::dwarf::Debug],
    mut inno: Vec<aqr_inno::Piece>,
) -> Option<Formula> {
    // In file order, a CIL section before those within it; sections overlapping an earlier
    // one are left in the rest.
    sections.retain(|s| s.2 > 0);
    sort_sections(&mut sections);

    let mut f = Formula::default();
    f.push_content(class, Kind::Unknown, Vec::new());
    let mut outputs = symbols(&mut f, d, &mut sections);
    let mut relocs = match class == "pe" && RELOC_PREDICT.get() {
        true => predict_relocs(&mut f, d, &mut sections, &mut outputs),
        false => None,
    };
    let placed = crate::dwarf::place(&mut f, d, debug);
    if !placed.is_empty() {
        for (off, size, node) in placed {
            sections.push((0, off, size, Arch::Output(outputs.len())));
            outputs.push(Some(node));
        }
        sort_sections(&mut sections);
    }
    let (mut rest, mut parts, mut at) = (Vec::new(), Vec::new(), 0);
    // (where each part is in `d`; and where the relocations go in `parts`)
    let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
    let mut relocs_at = None;
    for (i, &(va, off, size, arch)) in sections.iter().enumerate() {
        if off < at {
            continue;
        }
        let section = &d[off..off + size];
        if arch == Arch::Signature {
            spans.push(at..off);
            parts.push(Node::slice(0, rest.len() as u64, (off - at) as u64));
            rest.extend_from_slice(&d[at..off]);
            at = off + size;
            continue;
        }
        if relocs.as_ref().is_some_and(|p| arch == Arch::Output(p.k)) {
            relocs_at = Some(parts.len() + 1);
        }
        let apply = match arch {
            Arch::Output(k) => outputs[k].take().expect("an output placed twice"),
            Arch::Stored(format) => f.push_content("nsis", Kind::Format(format), section.to_vec()),
            Arch::Inno(k) => {
                let p = std::mem::take(&mut inno[k]);
                let data = f.push_content("inno", Kind::Unknown, p.data);
                let inputs = vec![data, f.push("lzma/record", p.record), f.push("lzma/index", Vec::new())];
                Node::apply(aqr_lzma::formula::MODULE, Vec::new(), inputs, size as u64)
            }
            Arch::InnoZlib => f.push_content("inno", Kind::Format(crate::Format::Zlib.name()), section.to_vec()),
            Arch::Kept => f.push("pe/kept", section.to_vec()),
            Arch::Resource => f.push_content(RESOURCE, Kind::Unknown, section.to_vec()),
            Arch::Data => match data.and_then(|data| data.get(&off)) {
                Some(d) => against(&mut f, section, d, DATA, "macho-delta"),
                None => f.push(DATA, section.to_vec()),
            },
            // (where the CIL filter turns the section down, those within it are filtered on
            // their own)
            Arch::Cil(meta) => {
                let inner: Vec<_> = sections[i + 1..]
                    .iter()
                    .take_while(|s| s.1 < off + size)
                    .map(|s| (s.0, s.1 - off, s.2, s.3))
                    .collect();
                match cil_apply(&mut f, section, va as u32, meta, &inner) {
                    Some(apply) => apply,
                    None => continue,
                }
            }
            arch => match code_apply(&mut f, section, va, arch, remaps, deltas) {
                Some(apply) => apply,
                None => continue,
            },
        };
        spans.extend([at..off, off..off + size]);
        parts.push(Node::slice(0, rest.len() as u64, (off - at) as u64));
        rest.extend_from_slice(&d[at..off]);
        parts.push(apply);
        at = off + size;
    }
    if parts.is_empty() {
        return None;
    }
    spans.push(at..d.len());
    parts.push(Node::slice(0, rest.len() as u64, (d.len() - at) as u64));
    rest.extend_from_slice(&d[at..]);
    if let (Some(p), Some(i)) = (relocs.take(), relocs_at) {
        parts = p.finish(&mut f, d, parts, spans, i);
    }
    f.streams[0].data = rest.into();
    f.root = Node::concat(parts);
    Some(f)
}

/// The base relocations of PE image `d` (its section `Arch::Table(TableKind::Reloc)` among
/// `sections`, in file order) predicted (`exe-recons/pe-reloc` 3, FORMAT.md §R): of its x86 code,
/// each code section through `exe-recons/x86` of a side output, the fields of absolute addresses
/// within the image (from 0x1000 to its end), those outputs the predictions; and of its data
/// ([`Relocs::finish`]). The sections so applied, and the relocations, become `Arch::Output`s of
/// `outputs` (the relocations' a placeholder for [`Relocs::finish`] to make). Nothing where the
/// image has no relocations or code to predict them of, its sections overlap or a CIL section
/// holds code (whose sections its filter places), or the relocations are not in order (then
/// made as before, of no predictions).
fn predict_relocs(
    f: &mut Formula,
    d: &[u8],
    sections: &mut [(u64, usize, usize, Arch)],
    outputs: &mut Vec<Option<Node>>,
) -> Option<Relocs> {
    if sections.iter().any(|s| matches!(s.3, Arch::Cil(_))) || sections.windows(2).any(|w| w[0].1 + w[0].2 > w[1].1) {
        return None;
    }
    let r = sections.iter().position(|s| s.3 == Arch::Table(TableKind::Reloc))?;
    let is64 = sections.iter().find_map(|s| if let Arch::X86(is64, _) = s.3 { Some(is64) } else { None })?;
    let (base, size) = pe_image(d, is64)?;
    let hi = (size as u64).checked_sub(if is64 { 8 } else { 4 }).filter(|&hi| hi >= 0x1000)?;
    let fields = x86::Fields { base, lo: 0x1000, hi };
    // (each section's streams, as the code's are in any case; their side outputs by address)
    let mut code: Vec<(usize, x86::EncodedStreams)> = sections
        .iter()
        .enumerate()
        .filter(|s| matches!(s.1.3, Arch::X86(..)))
        .filter_map(|(i, s)| Some((i, x86::encode_fields(&d[s.1..s.1 + s.2], s.0, is64, fields)?)))
        .collect();
    code.sort_by_key(|c| sections[c.0].0);
    let pred: Vec<u32> =
        code.iter().flat_map(|c| c.1.side().as_chunks::<4>().0.iter().map(|r| u32::from_le_bytes(*r))).collect();
    let (off, len, t) = (sections[r].1, sections[r].2, if is64 { 10 } else { 3 });
    let reloc = &d[off..off + len];
    let (align, streams) = [3, 2]
        .into_iter()
        .find_map(|a| Some((a, reloc::encode_predicted(reloc, a, &pred, t)?)))
        .filter(|_| !pred.is_empty())?;
    let mut sides = Vec::new();
    let mut code_at = Vec::new();
    for (i, st) in code {
        let size = sections[i].2 as u64;
        let mut params = x86_params(st.origin(), st.sentinel_size(), is64);
        params.extend(base.to_le_bytes());
        params.extend((fields.lo as u32).to_le_bytes());
        params.extend((fields.hi as u32).to_le_bytes());
        let [code, side] = x86_shared(f, &st, params, size);
        outputs.push(Some(code));
        sections[i].3 = Arch::Output(outputs.len() - 1);
        sides.push(side);
        code_at.push(sections[i].1..sections[i].1 + sections[i].2);
    }
    outputs.push(Some(Node::concat(Vec::new())));
    let k = outputs.len() - 1;
    sections[r].3 = Arch::Output(k);
    Some(Relocs { k, off, len, align, t, fields, pred, sides, streams, code: code_at })
}

/// Of [`predict_relocs`], what makes the relocations once the rest of the image is known.
struct Relocs {
    /// The output of their placeholder; where they are in the image.
    k: usize,
    off: usize,
    len: usize,
    align: u8,
    t: u8,
    fields: x86::Fields,
    /// The code's predictions and their side outputs, the streams of those alone, and where the
    /// code is in the image.
    pred: Vec<u32>,
    sides: Vec<Node>,
    streams: [Vec<u8>; 3],
    code: Vec<std::ops::Range<usize>>,
}

impl Relocs {
    /// Sections of data predicting at most this many bytes, in all: `exe-recons/pe-reloc`, a whole
    /// module, holds them four times (its input and its output imported, and its copies of them),
    /// under the application bound of 256 MiB (a section of 76 MB was over it).
    const MOST_DATA: usize = 48 << 20;

    /// The parts of image `d` (each node of `parts` making the bytes of its span in `d`, in
    /// order), the relocations among them at `at`: their placeholder made (into an application of
    /// `exe-recons/pe-reloc`), predicted of the code, and of the sections of data that have
    /// relocations, where that makes them; else of the code alone. The sections predicting go
    /// through the application, as they are (its output the relocations, then them): their
    /// parts its input, its outputs in their place, so that the parts are taken once, as before.
    fn finish(
        self,
        f: &mut Formula,
        d: &[u8],
        parts: Vec<Node>,
        spans: Vec<std::ops::Range<usize>>,
        at: usize,
    ) -> Vec<Node> {
        let reloc = &d[self.off..self.off + self.len];
        let size = if self.t == 10 { 8 } else { 4 };
        let data = reloc::Data { base: self.fields.base, lo: self.fields.lo, hi: self.fields.hi, size };
        let rvas = reloc::rvas(reloc, self.align).unwrap_or_default();
        // the sections of data that have relocations, of parts that may be cut at their ends
        // (slices of the rest), by RVA
        let cut = |x: usize| {
            spans.iter().zip(&parts).all(|(s, n)| !(s.start < x && x < s.end) || matches!(n, Node::Slice { .. }))
        };
        let mut chosen: Vec<(u32, std::ops::Range<usize>)> = pe_sections(d)
            .into_iter()
            .map(|(rva, off, n)| (rva, off..off + n))
            .filter(|(rva, s)| {
                let has = |r: &u32| r.wrapping_sub(*rva) < s.len() as u32;
                !s.contains(&self.off)
                    && !self.code.iter().any(|c| c.start < s.end && s.start < c.end)
                    && rvas.iter().any(has)
                    && cut(s.start)
                    && cut(s.end)
            })
            .collect();
        // (those of the most relocations first, while they fit)
        let count =
            |c: &(u32, std::ops::Range<usize>)| rvas.iter().filter(|r| r.wrapping_sub(c.0) < c.1.len() as u32).count();
        chosen.sort_by_cached_key(|c| std::cmp::Reverse(count(c)));
        let mut room = Self::MOST_DATA;
        chosen.retain(|c| room.checked_sub(c.1.len()).map(|r| room = r).is_some());
        chosen.sort_unstable_by_key(|c| c.0);
        let ascending = chosen.windows(2).all(|w| w[0].0 as u64 + w[0].1.len() as u64 <= w[1].0 as u64);
        let mut by_file: Vec<std::ops::Range<usize>> = chosen.iter().map(|c| c.1.clone()).collect();
        by_file.sort_unstable_by_key(|r| r.start);
        let apart = by_file.windows(2).all(|w| w[0].end <= w[1].start);
        let records: Vec<[u8; 8]> = chosen
            .iter()
            .map(|(rva, s)| {
                let mut r = [0u8; 8];
                r[..4].copy_from_slice(&rva.to_le_bytes());
                r[4..].copy_from_slice(&(s.len() as u32).to_le_bytes());
                r
            })
            .collect();
        let made = (!chosen.is_empty() && ascending && apart).then(|| {
            let bytes: Vec<u8> = chosen.iter().flat_map(|c| &d[c.1.clone()]).copied().collect();
            let mut next = reloc::merged(self.pred.iter().copied(), reloc::data_predictions(data, &records, &bytes));
            let mut all = Vec::new();
            while let Some(p) = next()? {
                all.push(p);
            }
            reloc::encode_predicted(reloc, self.align, &all, self.t)
        });
        let names = reloc::STREAM_NAMES.into_iter().chain([reloc::WRONG]);
        let mut parts = parts;
        let Some(streams) = made.flatten() else {
            let mut inputs: Vec<Node> =
                self.streams.into_iter().zip(names).map(|(s, name)| f.push(format!("pe-reloc/{name}"), s)).collect();
            inputs.extend([Node::concat(self.sides), Node::concat(Vec::new())]);
            parts[at] = Node::apply(PE_RELOC, vec![self.align, self.t], inputs, self.len as u64);
            return parts;
        };
        // the parts cut: those within the sections chosen to their inputs, in their places their
        // outputs (none yet: by index), the relocations' too
        let mut placed: Vec<Result<Node, usize>> = Vec::new();
        let mut inputs_of: Vec<Vec<Node>> = vec![Vec::new(); chosen.len()];
        let within = |x: usize| chosen.iter().position(|c| c.1.contains(&x));
        let starts = |x: usize| chosen.iter().position(|c| c.1.start == x);
        let mut marked = vec![false; chosen.len()];
        for (k, (n, s)) in parts.into_iter().zip(spans).enumerate() {
            if k == at {
                placed.push(Err(usize::MAX));
                continue;
            }
            // (the part in pieces at the sections' ends: of a slice, its slices)
            let mut ends: Vec<usize> =
                chosen.iter().flat_map(|c| [c.1.start, c.1.end]).filter(|&x| s.start < x && x < s.end).collect();
            ends.sort_unstable();
            ends.push(s.end);
            let mut from = s.start;
            for to in ends {
                let piece = match &n {
                    &Node::Slice { stream, start, .. } => {
                        Node::slice(stream, start + (from - s.start) as u64, (to - from) as u64)
                    }
                    n => n.clone(),
                };
                if let Some(j) = starts(from).filter(|&j| !marked[j]) {
                    marked[j] = true;
                    placed.push(Err(j));
                }
                match within(from) {
                    Some(j) => inputs_of[j].push(piece),
                    None => placed.push(Ok(piece)),
                }
                from = to;
            }
        }
        let mut params = vec![self.align, self.t];
        params.extend(self.fields.base.to_le_bytes());
        params.extend((self.fields.lo as u32).to_le_bytes());
        params.extend((self.fields.hi as u32).to_le_bytes());
        params.extend(records.concat());
        let mut inputs: Vec<Node> =
            streams.into_iter().zip(names).map(|(s, name)| f.push(format!("pe-reloc/{name}"), s)).collect();
        inputs.extend([Node::concat(self.sides), Node::concat(inputs_of.into_iter().map(Node::concat))]);
        let a = Apply {
            module: PE_RELOC,
            resources: Vec::new(),
            params,
            inputs,
            len: 0,
            memory_limit: aqr_formula::NO_LIMIT,
            task_limits: Vec::new(),
        };
        let sizes = std::iter::once(self.len as u64).chain(chosen.iter().map(|c| c.1.len() as u64)).collect();
        let mut outs: Vec<Option<Node>> = f.split(a, sizes).into_iter().map(Some).collect();
        placed
            .into_iter()
            .map(|p| match p {
                Ok(n) => n,
                Err(usize::MAX) => outs[0].take().expect("the relocations placed once"),
                Err(j) => outs[j + 1].take().expect("a section placed once"),
            })
            .collect()
    }
}

/// The sections of PE image `d` with data stored in it: the RVA, the offset and the length of
/// each (cut to `d`).
fn pe_sections(d: &[u8]) -> Vec<(u32, usize, usize)> {
    let le16 = |at: usize| Some(u16::from_le_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?));
    let le32 = |at: usize| Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?));
    let headers = || -> Option<Vec<(u32, usize, usize)>> {
        let pe = le32(0x3c)? as usize;
        let (n, opt_size) = (le16(pe + 6)? as usize, le16(pe + 20)? as usize);
        let first = pe.checked_add(24 + opt_size)?;
        let mut out = Vec::new();
        for h in (0..n).map(|i| first + 40 * i) {
            let (rva, size, off) = (le32(h + 12)?, le32(h + 16)? as usize, le32(h + 20)? as usize);
            if off < d.len() && size > 0 {
                out.push((rva, off, size.min(d.len() - off)));
            }
        }
        Some(out)
    };
    headers().unwrap_or_default()
}

/// The image base and `SizeOfImage` of PE image `d`, PE32+ where `is64`.
fn pe_image(d: &[u8], is64: bool) -> Option<(u64, u32)> {
    let le32 = |at: usize| Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?));
    let opt = (le32(0x3c)? as usize).checked_add(24)?;
    let base = match is64 {
        true => u64::from_le_bytes(d.get(opt + 24..opt + 32)?.try_into().ok()?),
        false => le32(opt + 28)? as u64,
    };
    Some((base, le32(opt + 56)?))
}

/// The application of `exe-recons/x86` to the streams `st` of a section of `size` bytes, of
/// `params` (of a side output or not), in `f`: its outputs, the section and the side output.
fn x86_shared(f: &mut Formula, st: &x86::EncodedStreams, params: Vec<u8>, size: u64) -> [Node; 2] {
    let inputs = std::iter::zip(st.streams(), x86::STREAM_NAMES)
        .map(|(s, name)| f.push(format!("x86/{}", name.trim_start_matches("ST_")), s.clone()))
        .collect();
    let side = if params.len() > 10 { st.side().len() as u64 } else { 0 };
    let a = Apply {
        module: X86,
        resources: vec![x86_resource()],
        params,
        inputs,
        len: 0,
        memory_limit: aqr_formula::NO_LIMIT,
        task_limits: Vec::new(),
    };
    let Ok([code, side]) = <[Node; 2]>::try_from(f.share(a, vec![size, side])) else { unreachable!("two outputs") };
    [code, side]
}

/// `section` at `va` through the filter of `arch`, x86 or ARM64 (remapped as `remaps` tells),
/// its streams added to `f`.
fn code_apply(
    f: &mut Formula,
    section: &[u8],
    va: u64,
    arch: Arch,
    remaps: &[Option<Arc<Remap>>],
    deltas: &[Option<Delta>],
) -> Option<Node> {
    let size = section.len() as u64;
    Some(match arch {
        Arch::X86(is64, k) if let Some(Remap::X86(r)) = remaps.get(k).and_then(Option::as_deref) => {
            let st = x86::remap::encode(section, va, is64, r)?;
            let params = x86_params(st.base.origin(), st.base.sentinel_size(), is64);
            let inputs = std::iter::zip(st.inputs(), x86::remap::STREAM_NAMES)
                .map(|(s, name)| f.push(format!("x86/{}", name.trim_start_matches("ST_")), s.to_vec()))
                .collect();
            Node::apply_with(X86_REMAP, vec![x86_resource()], params, inputs, size)
        }
        Arch::X86(is64, _) => {
            let st = x86::encode(section, va, is64)?;
            let params = x86_params(st.origin(), st.sentinel_size(), is64);
            // (no side output: its nothing, after the section)
            Node::concat(x86_shared(f, &st, params, size))
        }
        Arch::Arm64(k) if let Some(Remap::Arm64(r)) = remaps.get(k).and_then(Option::as_deref) => {
            let st = arm64::remap::encode(section, va, r);
            arm64_apply(f, ARM64_REMAP, st.streams(), &arm64::remap::STREAM_NAMES, va, deltas.get(k), size)
        }
        Arch::Arm64(k) => {
            let st = arm64::encode(section, va);
            arm64_apply(f, ARM64, st.streams(), &arm64::STREAM_NAMES, va, deltas.get(k), size)
        }
        Arch::Table(TableKind::Reloc) => {
            // (8 first: blocks padded to 8 bytes are valid padded to 4, with more entries)
            let (align, [rvas, types]) = [3, 2].into_iter().find_map(|a| Some((a, reloc::encode(section, a)?)))?;
            let inputs = [rvas, types].into_iter().zip(reloc::STREAM_NAMES);
            let mut inputs: Vec<Node> = inputs.map(|(s, name)| f.push(format!("pe-reloc/{name}"), s)).collect();
            // (no predictions, no wrong ones, no data)
            inputs.extend([
                f.push(format!("pe-reloc/{}", reloc::WRONG), Vec::new()),
                Node::concat(Vec::new()),
                Node::concat(Vec::new()),
            ]);
            Node::apply(PE_RELOC, vec![align, 0], inputs, size)
        }
        Arch::Table(TableKind::Rising { width, fields }) => {
            let k = width * fields;
            if !section.len().is_multiple_of(k) {
                return None;
            }
            let fl: Vec<_> =
                (0..fields).map(|i| Field { off: i * width, width, big: false, how: How::Delta }).collect();
            aqr_infer_recs::formula::apply_fields(f, "pe/table", section, k, &fl)
        }
        Arch::Cil(_)
        | Arch::Symbols { .. }
        | Arch::Output(_)
        | Arch::Stored(_)
        | Arch::Inno(_)
        | Arch::InnoZlib
        | Arch::Kept
        | Arch::Resource
        | Arch::Signature
        | Arch::Data => {
            return None;
        }
    })
}

/// The symbol tables among `sections` (`Arch::Symbols`) through `exe-recons/macho-symtab`, each
/// an application of two outputs, the symbol table and the string table, in `f`: their
/// sections become `Arch::Output`s of the outputs returned, each to be placed once. Those that
/// overlap another section (or their own string tables), or that do not fit, are dropped.
fn symbols(f: &mut Formula, d: &[u8], sections: &mut Vec<(u64, usize, usize, Arch)>) -> Vec<Option<Node>> {
    let ranges: Vec<_> = sections
        .iter()
        .flat_map(|&(_, off, size, arch)| {
            let strtab = match arch {
                Arch::Symbols { stroff, strsize, .. } => Some(stroff..stroff + strsize),
                _ => None,
            };
            [Some(off..off + size), strtab].into_iter().flatten()
        })
        .collect();
    let (mut outputs, mut strtabs) = (Vec::new(), Vec::new());
    sections.retain_mut(|(_, off, size, arch)| {
        let Arch::Symbols { ext, stroff, strsize } = *arch else { return true };
        let (sym, str) = (*off..*off + *size, stroff..stroff + strsize);
        let overlaps = |r: &std::ops::Range<usize>| {
            r.start < sym.end && sym.start < r.end || r.start < str.end && str.start < r.end
        };
        if ranges.iter().filter(|r| overlaps(r)).count() != 2 || sym.start < str.end && str.start < sym.end {
            return false;
        }
        let Some((params, st)) = symtab::encode(&d[sym.clone()], &d[str.clone()], ext) else { return false };
        let inputs =
            st.into_iter().zip(symtab::STREAM_NAMES).map(|(s, name)| f.push(format!("macho-sym/{name}"), s)).collect();
        let a = Apply {
            module: MACHO_SYMTAB,
            resources: vec![],
            params,
            inputs,
            len: 0,
            memory_limit: aqr_formula::NO_LIMIT,
            task_limits: Vec::new(),
        };
        let k = outputs.len();
        outputs.extend(f.split(a, vec![sym.len() as u64, strsize as u64]).into_iter().map(Some));
        *arch = Arch::Output(k);
        strtabs.push((0, stroff, strsize, Arch::Output(k + 1)));
        true
    });
    sections.extend(strtabs);
    sort_sections(sections);
    outputs
}

/// `section` at RVA `rva`, its metadata root at `meta`, through the CIL filter, its streams
/// added to `f`; the code `inner` (`(virtual address, offset, size, code)`, the offset within
/// `section`) filtered within its stream `REST` where whole within a range of it.
fn cil_apply(
    f: &mut Formula,
    section: &[u8],
    rva: u32,
    meta: usize,
    inner: &[(u64, usize, usize, Arch)],
) -> Option<Node> {
    let st = cil::encode(section, rva, meta)?;
    let mut inputs: Vec<Node> = std::iter::zip(st.streams(), cil::STREAM_NAMES)
        .map(|(s, name)| f.push(format!("cil/{name}"), s.clone()))
        .collect();
    // REST, with the code within it filtered
    let rest_stream = f.streams.len() - cil::NUM_STREAMS;
    let (mut kept, mut parts, mut inner) = (Vec::new(), Vec::new(), inner.iter().peekable());
    for r in st.rest() {
        let mut at = r.start;
        while let Some(&&(va, off, size, arch)) = inner.peek().filter(|s| s.1 < r.end) {
            inner.next();
            if off < at || off + size > r.end {
                continue;
            }
            let Some(apply) = code_apply(f, &section[off..off + size], va, arch, &[], &[]) else { continue };
            parts.push(Node::slice(rest_stream, kept.len() as u64, (off - at) as u64));
            kept.extend_from_slice(&section[at..off]);
            parts.push(apply);
            at = off + size;
        }
        parts.push(Node::slice(rest_stream, kept.len() as u64, (r.end - at) as u64));
        kept.extend_from_slice(&section[at..r.end]);
    }
    f.streams[rest_stream].data = kept.into();
    f.streams[rest_stream].content = true;
    inputs[0] = Node::concat(parts);
    let params = [rva.to_le_bytes(), (meta as u32).to_le_bytes()].concat();
    Some(Node::apply(CIL, params, inputs, section.len() as u64))
}

/// The resource of [`X86`]: the opcode classes the encoder parses by.
fn x86_resource() -> Resource {
    static R: OnceLock<Resource> = OnceLock::new();
    R.get_or_init(|| Resource::new(x86::Opcodes::BUILTIN.to_resource())).clone()
}

/// The parameters of [`X86`].
fn x86_params(origin: u64, sentinel_size: u8, is64: bool) -> Vec<u8> {
    let mut p = origin.to_le_bytes().to_vec();
    p.extend_from_slice(&[sentinel_size, is64 as u8]);
    p
}
