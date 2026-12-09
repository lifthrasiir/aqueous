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
//! streams recompressed in turn, its file data stored as it is a content ([`aqr_inno`]). Of a
//! 64-bit Mach-O image, the symbol table and its string table by `exe-recons/macho-symtab`; of its `__DWARF`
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

mod filtered;
mod relocs;
mod remap;

use filtered::*;
use relocs::*;
use remap::*;
pub(crate) use remap::{Delta, REFERENCE, Remap, Remaps, plan, resolve, resources_apart};

use std::collections::{HashMap, HashSet};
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
    /// An Inno Setup installer's file data stored as it is ([`aqr_inno::stored`]): a content,
    /// scanned in turn.
    InnoStored,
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
    /// Whether an Inno Setup installer's file data stored as it is (`Compression=none`) is a
    /// content of its own, scanned in turn ([`aqr_inno::stored`]), rather than kept.
    static INNO_STORED: Opt<bool> = Opt::flag("exe:inno-stored", true, "scan an Inno Setup installer's stored file data as a content");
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
    let code = locate_code(d)?;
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
    // its file data where stored as it is (`Compression=none`), a content
    let stored = aqr_inno::stored(d).filter(|_| opt.recompresses() && INNO_STORED.get());
    // (and the rest of its data, the setup header and the setup program, compressed: apart from
    // the rest of the image)
    if let Some(t) = aqr_inno::table(d).filter(|_| aqr_inno::end(d).is_some()) {
        let mut taken: Vec<_> =
            inno.iter().map(|p| p.range.clone()).chain(zlib.iter().cloned()).chain(stored.clone()).collect();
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
    sections.extend(stored.map(|r| (0, r.start, r.len(), Arch::InnoStored)));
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
