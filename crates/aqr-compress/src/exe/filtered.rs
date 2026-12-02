//! An image filtered ([`filtered`]): its sections through the filters of aqr-exe, and the tables of
//! a PE image's layout.

use super::*;

/// Whether a stream of an Inno Setup installer `d`, `depth` formats deep, may pay split
/// ([`aqr_formula::probe`]): its data judged as it is, or, the files in it recompressed in turn
/// counted as nothing (as [`crate::probe`] does), where the data compresses by a quarter at
/// least itself. An installer's files are executables and the like, which a scan finds all of
/// the data, though they may be packed already (by UPX or PECompact): the stream is then about as
/// small as they come, and the data hardly compresses (WinUHA 2.0's installers: a zstd sample
/// takes 10% off, ALZip 12.37's 44%).
pub(super) fn inno_pays(p: &aqr_inno::Piece, d: &[u8], opt: &crate::Options, depth: u32, cx: &crate::Cx) -> bool {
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
pub(super) fn filtered(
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

/// The sections of PE image `d` with data stored in it: the RVA, the offset and the length of
/// each (cut to `d`).
pub(super) fn pe_sections(d: &[u8]) -> Vec<(u32, usize, usize)> {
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
pub(super) fn pe_image(d: &[u8], is64: bool) -> Option<(u64, u32)> {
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
pub(super) fn x86_shared(f: &mut Formula, st: &x86::EncodedStreams, params: Vec<u8>, size: u64) -> [Node; 2] {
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
pub(super) fn code_apply(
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
pub(super) fn symbols(f: &mut Formula, d: &[u8], sections: &mut Vec<(u64, usize, usize, Arch)>) -> Vec<Option<Node>> {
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
pub(super) fn cil_apply(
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
pub(super) fn x86_resource() -> Resource {
    static R: OnceLock<Resource> = OnceLock::new();
    R.get_or_init(|| Resource::new(x86::Opcodes::BUILTIN.to_resource())).clone()
}

/// The parameters of [`X86`].
pub(super) fn x86_params(origin: u64, sentinel_size: u8, is64: bool) -> Vec<u8> {
    let mut p = origin.to_le_bytes().to_vec();
    p.extend_from_slice(&[sentinel_size, is64 as u8]);
    p
}
