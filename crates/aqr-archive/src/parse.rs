//! Blocks parsed: their frames and types, the Zstandard data they hold decoded.

use super::*;

pub(crate) fn leb(d: &[u8], at: &mut usize) -> Decoded<u64> {
    varint::get(d, at).map_err(|e| Failure::Invalid(e.0.into()))
}

/// Why a block's head or extent is not by the generic structure (spec, "Block"): each reader
/// tells whether the bytes ended (more may come, or the block is cut) from them being wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameErr {
    /// The type is not a varint.
    Leb(aqr_common::Corrupt),
    /// The type is not in the shortest encoding.
    NotShortest,
    /// The size field, the data or the padding runs past the end.
    Truncated,
}

impl From<FrameErr> for Failure {
    fn from(e: FrameErr) -> Failure {
        Failure::Invalid(match e {
            FrameErr::Leb(e) => e.0.into(),
            FrameErr::NotShortest => "a block type not in the shortest encoding".into(),
            FrameErr::Truncated => "truncated block".into(),
        })
    }
}

/// The type of the block of `d` at `at` and where its size field starts: it is a varint in the
/// shortest encoding.
pub(crate) fn frame_type(d: &[u8], at: usize) -> std::result::Result<(u64, usize), FrameErr> {
    let mut p = at;
    let ty = varint::get(d, &mut p).map_err(FrameErr::Leb)?;
    if p - at != varint::len(ty) {
        return Err(FrameErr::NotShortest);
    }
    Ok((ty, p))
}

/// The head of a block by the generic structure: its type, the width of its size field (a
/// power of two by the type), the size, and where the data starts (in the coordinates of the
/// bytes it was read from).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Head {
    pub ty: u64,
    pub size: u64,
    pub data: usize,
}

impl Head {
    /// The head of the block of type `ty` of `d` whose size field starts at `p` ([`frame_type`]).
    pub(crate) fn read(d: &[u8], ty: u64, p: usize) -> std::result::Result<Head, FrameErr> {
        let width = 1 << (ty % 4);
        let size = d.get(p..p + width).ok_or(FrameErr::Truncated)?;
        let size = u64::from_le_bytes(std::array::from_fn(|i| size.get(i).copied().unwrap_or(0)));
        Ok(Head { ty, size, data: p + width })
    }

    /// Where the data is, the block ending by `end` at most.
    pub(crate) fn data_in(&self, end: usize) -> std::result::Result<std::ops::Range<usize>, FrameErr> {
        let data_end = usize::try_from(self.size)
            .ok()
            .and_then(|n| self.data.checked_add(n))
            .filter(|&e| e <= end)
            .ok_or(FrameErr::Truncated)?;
        Ok(self.data..data_end)
    }

    /// Where the data of the block starting at `at` is and where the next block starts (after
    /// the block's padding, to the odd byte), the block ending by `end` at most, its padding
    /// too.
    pub(crate) fn extent(
        &self,
        at: usize,
        end: usize,
    ) -> std::result::Result<(std::ops::Range<usize>, usize), FrameErr> {
        let data = self.data_in(end)?;
        let next = data.end + (data.end - at) % 2;
        if next > end {
            return Err(FrameErr::Truncated);
        }
        Ok((data, next))
    }
}

/// The head of the block of `d` at `at` by the generic structure.
pub(crate) fn frame_head(d: &[u8], at: usize) -> std::result::Result<Head, FrameErr> {
    let (ty, p) = frame_type(d, at)?;
    Head::read(d, ty, p)
}

/// A module block's module: its Wasm bytes, or a shorthand block's hash, whose module the runner
/// reconstructs from the modules it knows on first use (spec/shorthand.bs, "Shorthand
/// blocks"). A shorthand block carries no module bytes, so none are decompressed or hashed.
pub(crate) enum ModuleSrc {
    Wasm(Vec<u8>),
    Registered([u8; 32], OnceLock<Decoded<Vec<u8>>>),
}

impl ModuleSrc {
    /// The Wasm module's bytes where they are at hand (not a shorthand block, which carries none
    /// before it is resolved): for inspection, which has no runner.
    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        match self {
            ModuleSrc::Wasm(w) => Some(w),
            ModuleSrc::Registered(..) => None,
        }
    }

    /// The Wasm module, resolving a registered hash through `runner` once and keeping it.
    pub(crate) fn wasm(&self, runner: &dyn Runner) -> Decoded<&[u8]> {
        match self {
            ModuleSrc::Wasm(w) => Ok(w),
            ModuleSrc::Registered(h, cell) => {
                cell.get_or_init(|| runner.registered(h)).as_ref().map(Vec::as_slice).map_err(Failure::clone)
            }
        }
    }
}

/// The blocks of an archive, framed: the data of leaf data blocks and non-leaf blocks as it is
/// in the archive (with whether it is Zstandard data, and checked). The blocks of every segment
/// are indexed together, those of a segment after those of the segments before it; what refers
/// to them within a segment (a formula block to module, resource and non-leaf blocks, a block
/// to its dictionary, a metadata block to its blocks) is taken within that segment's
/// ([`Segmented`]).
pub(crate) struct Blocks<'c> {
    pub(crate) leaves: Vec<LeafRecord<'c>>,
    /// The segments, in their order: an archive without a metadata block has one, of none.
    pub(crate) segments: Vec<Segmented>,
    /// The formula blocks (Zstandard data, checked): decoded as the leaves are evaluated, only
    /// those of the leaves taken (an archive has a formula block a leaf, and opening it to take a
    /// few of them should not take all).
    pub(crate) formulas: Vec<FormulaRecord<'c>>,
    /// The non-leaf items, of all segments in their order.
    pub(crate) non_leaf: Vec<NonLeafRecord<'c>>,
    /// The imports of the import blocks ([`NonLeaf::import`]).
    pub(crate) imports: Vec<Import>,
    pub(crate) modules: Vec<ModuleRecord<'c>>,
    pub(crate) resources: Vec<ResourceRecord<'c>>,
    pub(crate) dictionaries: Vec<dict::Dictionary>,
    /// Where each dictionary block starts, in the archive (apart from the dictionaries, which
    /// are lent as a slice of them).
    pub(crate) dictionary_at: Vec<usize>,
    /// The bytes each block takes in the archive, framing and padding too ([`listing`]).
    pub(crate) sizes: BlockSizes,
}

/// A leaf block, where it starts in the archive, and its dictionary (by index) where it takes
/// one.
pub(crate) struct LeafRecord<'c> {
    pub(crate) block: LeafBlock<'c>,
    pub(crate) at: usize,
    pub(crate) dictionary: Option<usize>,
}

/// A module block: its module, where it starts in the archive, and its data as stored (for
/// ModuleBytes instructions).
pub(crate) struct ModuleRecord<'c> {
    pub(crate) src: ModuleSrc,
    pub(crate) at: usize,
    pub(crate) data: &'c [u8],
}

/// A resource block: its resource, where it starts in the archive, and its data as stored (for
/// ResourceBytes instructions).
pub(crate) struct ResourceRecord<'c> {
    pub(crate) resource: Resource,
    pub(crate) at: usize,
    pub(crate) data: &'c [u8],
}

/// A non-leaf item, and where its block starts in the archive.
pub(crate) struct NonLeafRecord<'c> {
    pub(crate) item: NonLeaf<'c>,
    pub(crate) at: usize,
}

/// The formula data of a formula block as it is in the archive (Zstandard data, checked), with
/// its dictionary, and decoded already where it is (none, or shorter than the formula blocks:
/// not yet), as the formula blocks of the leaves taken are where they are read for what they
/// refer to ([`index::Index::blocks_for`]).
pub(crate) struct FormulaRecord<'c> {
    pub(crate) data: &'c [u8],
    pub(crate) dictionary: Option<usize>,
    pub(crate) decoded: Option<Vec<u8>>,
}

impl Blocks<'_> {
    /// What formula block `leaf` (a [`LeafBlock::Formula`]) is evaluated in: the module and
    /// resource blocks of its segment before it (`loaded` the modules', by module block, run by
    /// `runner`), and the non-leaf blocks after it; and the end of its segment's non-leaf blocks.
    pub(crate) fn env<'a, 'n>(
        &'a self,
        leaf: &LeafBlock,
        loaded: &'a [OnceLock<Decoded<Box<dyn Loaded + 'n>>>],
        runner: &'n dyn Runner,
    ) -> (Env<'a, 'n>, usize) {
        let &LeafBlock::Formula { modules, resources, non_leaf, segment, .. } = leaf else {
            unreachable!("a formula block")
        };
        let s = &self.segments[segment];
        let (m, r) = (s.first.modules..modules, s.first.resources..resources);
        let env = Env {
            first: non_leaf,
            modules: &self.modules[m.clone()],
            loaded: &loaded[m],
            resources: &self.resources[r],
            runner,
        };
        (env, s.end.non_leaf)
    }

    /// The decoded data of formula block `data` (by index among them).
    pub(crate) fn formula_data(&self, data: usize) -> Decoded<Vec<u8>> {
        let f = &self.formulas[data];
        decoded_with(f.data, true, true, f.dictionary.map(|d| &self.dictionaries[d]))
    }

    /// The program of formula block `leaf` (a [`LeafBlock::Formula`]) from its decoded data `d`
    /// ([`Blocks::formula_data`]), with `used` the non-leaf blocks referenced so far.
    pub(crate) fn program<'a, 'n>(
        &'a self,
        leaf: &LeafBlock,
        d: &'a [u8],
        loaded: &'a [OnceLock<Decoded<Box<dyn Loaded + 'n>>>],
        runner: &'n dyn Runner,
        used: &mut [bool],
    ) -> Decoded<Program<'a>> {
        let &LeafBlock::Formula { outputs, .. } = leaf else { unreachable!("a formula block") };
        let (env, end) = self.env(leaf, loaded, runner);
        program::read(d, outputs, &env, end, used)
    }
}

/// A non-leaf item (spec, "Content blocks"): the data of the non-leaf data block that holds it
/// as it is in the archive, whether it is Zstandard data, and its dictionary; of a data pointer
/// block, those of the block it points to, once resolved ([`resolve_pointers`]); of an import,
/// none, but the import (by index among the archive's).
#[derive(Debug, Clone, Copy)]
pub(crate) struct NonLeaf<'c> {
    pub(crate) data: &'c [u8],
    pub(crate) zstd: bool,
    pub(crate) dict: Option<usize>,
    pub(crate) pointer: Option<Pointer>,
    pub(crate) import: Option<usize>,
}

impl<'c> NonLeaf<'c> {
    pub(crate) fn data(data: &'c [u8], zstd: bool, dict: Option<usize>) -> Self {
        NonLeaf { data, zstd, dict, pointer: None, import: None }
    }

    /// The item of import `i`.
    pub(crate) fn import(i: usize) -> Self {
        NonLeaf { data: &[], zstd: false, dict: None, pointer: None, import: Some(i) }
    }

    /// The checksum its content is to have where it is of a data pointer block: the checksum
    /// stored at the end of the data block pointed to is then to be the pointer's.
    pub(crate) fn pointed(&self) -> Option<u64> {
        self.pointer.map(|p| p.sum)
    }
}

/// A data pointer block (spec, "Data pointer block"): its segment (by index among those parsed)
/// and its fields.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pointer {
    pub(crate) segment: usize,
    pub(crate) back: u64,
    pub(crate) ordinal: u64,
    pub(crate) size: u64,
    pub(crate) sum: u64,
}

/// The block type of a data pointer block.
pub(crate) const DATA_POINTER: u64 = 0x68;

/// An import (spec, "Import block"): a byte range of the file at a path of the archive as it is
/// after the segments before the import's, where the metadata block of the one just before it
/// is (none for the first segment, whose preceding result is the base); and the SHA-512/256 of
/// those bytes. An internal import reads a file a segment before gave, an external one (of an
/// overlay archive alone) a file of the base no segment before gave ([`crate::Base`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Import {
    pub(crate) external: bool,
    pub(crate) prior: Option<usize>,
    /// The path's names (as entry names are encoded), none for the root.
    pub(crate) path: Vec<Vec<u8>>,
    pub(crate) offset: u64,
    pub(crate) size: u64,
    pub(crate) checksum: [u8; 32],
}

/// The block type of an internal import block (with a size field of a byte, widened as
/// [`super::block`] widens it).
pub(crate) const IMPORT_INTERNAL: u64 = 0x58;
/// The block type of an external import block ([`IMPORT_INTERNAL`]).
pub(crate) const IMPORT_EXTERNAL: u64 = 0x5c;

/// Whether block type `ty` is of an import block, and of an external one.
pub(crate) fn import_type(ty: u64) -> Option<bool> {
    (0x58..=0x5f).contains(&ty).then_some(ty & 0x04 != 0)
}

/// The imports of the decoded data `d` of an import block (spec, "Import block"), external
/// ones where `external`, of a segment whose preceding one's metadata block is at `prior`. An
/// external one is invalid but in an overlay archive (`overlay`).
pub(crate) fn imports_of(d: &[u8], external: bool, overlay: bool, prior: Option<usize>) -> Decoded<Vec<Import>> {
    if external && !overlay {
        return invalid("an external import block in a standalone archive");
    }
    let mut at = 0;
    let n = leb(d, &mut at)?;
    if n == 0 {
        return invalid("an import block of no imports");
    }
    let mut out = Vec::new();
    for _ in 0..n {
        let Some(end) = d.get(at..).and_then(|r| r.iter().position(|&b| b == 0)) else {
            return invalid("truncated import block");
        };
        let raw = &d[at..at + end];
        at += end + 1;
        let mut path = Vec::new();
        if !raw.is_empty() {
            for name in raw.split(|&b| b == b'/') {
                if !tree::valid_name(name) {
                    return invalid("an import path of a name not allowed");
                }
                path.push(name.to_vec());
            }
        }
        let (offset, size) = (leb(d, &mut at)?, leb(d, &mut at)?);
        let checksum: [u8; 32] = d
            .get(at..at + 32)
            .and_then(|c| c.try_into().ok())
            .ok_or_else(|| Failure::Invalid("truncated import block".into()))?;
        at += 32;
        out.push(Import { external, prior, path, offset, size, checksum });
    }
    if at != d.len() {
        return invalid("an import block of bytes after its imports");
    }
    Ok(out)
}

/// Whether `content` is the imported content of import `i`: of its size and checksum.
pub(crate) fn imported_holds(i: &Import, content: &[u8]) -> Decoded<()> {
    use sha2::Digest;
    if content.len() as u64 != i.size {
        return invalid("an import of another size than its file's range");
    }
    let sum: [u8; 32] = sha2::Sha512_256::digest(content).into();
    if !sum_holds(sum, i.checksum) {
        return invalid("an import of another checksum than its content's");
    }
    Ok(())
}

/// The fields of a data pointer block of data `d`: segments back, ordinal, size and checksum.
pub(crate) fn pointer_fields(d: &[u8]) -> Decoded<(u64, u64, u64, u64)> {
    let mut at = 0;
    let (back, ordinal, size) = (leb(d, &mut at)?, leb(d, &mut at)?, leb(d, &mut at)?);
    match d.get(at..) {
        Some(sum) if sum.len() == 8 => Ok((back, ordinal, size, u64::from_le_bytes(sum.try_into().unwrap()))),
        _ => invalid("a data pointer block not of its fields alone"),
    }
}

/// Whether non-leaf item `t`, the one a data pointer block of `size` points to, is of a data
/// block whose content is of that size (D38, as its data declares it).
pub(crate) fn pointed_size_holds(t: &NonLeaf, size: u64) -> Decoded<()> {
    if decoded_len(t.data, t.zstd)? != size {
        return invalid("a data pointer block of another size than the block it points to");
    }
    Ok(())
}

/// Whether `d`, the data of a non-leaf data block as it is in the archive (with its checksum at
/// its end), is of the content data pointer block checksum `sum` tells (where it is one's): the
/// block's own checksum, checked as it is decoded, then that of the content.
pub(crate) fn pointed_holds(d: &[u8], sum: Option<u64>) -> Decoded<()> {
    let Some(sum) = sum else { return Ok(()) };
    let stored = d.len().checked_sub(8).map(|e| u64::from_le_bytes(d[e..].try_into().unwrap()));
    match stored {
        Some(s) if sum_holds(s, sum) => Ok(()),
        _ => invalid("a data pointer block of another checksum than the block it points to"),
    }
}

/// The data pointer blocks of `b` (of every segment from the first) resolved: each to the
/// non-leaf data block it points to, whose data, dictionary and all it then has.
pub(crate) fn resolve_pointers(b: &mut Blocks) -> Decoded<()> {
    for i in 0..b.non_leaf.len() {
        let Some(p) = b.non_leaf[i].item.pointer else { continue };
        let target = usize::try_from(p.back)
            .ok()
            .and_then(|back| p.segment.checked_sub(back.checked_add(1)?))
            .and_then(|t| b.segments.get(t))
            .and_then(|t| {
                let o = t.first.non_leaf.checked_add(usize::try_from(p.ordinal).ok()?)?;
                (o < t.end.non_leaf).then_some(o)
            });
        let Some(o) = target else { return invalid("a data pointer block to an item not there") };
        let t = b.non_leaf[o].item;
        if t.pointer.is_some() {
            return invalid("a data pointer block to another data pointer block");
        }
        if t.import.is_some() {
            return invalid("a data pointer block to an import");
        }
        pointed_size_holds(&t, p.size)?;
        b.non_leaf[i].item = NonLeaf { pointer: Some(p), ..t };
    }
    Ok(())
}

/// The blocks of each kind before a point of an archive (as [`Blocks`] indexes them): those
/// before a segment are not of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) leaves: usize,
    pub(crate) non_leaf: usize,
    pub(crate) modules: usize,
    pub(crate) resources: usize,
    pub(crate) dictionaries: usize,
}

/// A segment of an archive: its blocks (of each kind, those from `first` to `end`), and its
/// metadata block (where it starts in the archive, and its decoded data) where it has one.
pub(crate) struct Segmented {
    pub(crate) first: Counts,
    pub(crate) end: Counts,
    pub(crate) metadata: Option<(usize, Vec<u8>)>,
}

/// The bytes each block takes in the archive, by its index among those of its kind.
#[derive(Default)]
pub(crate) struct BlockSizes {
    pub(crate) leaves: Vec<u64>,
    pub(crate) non_leaf: Vec<u64>,
    pub(crate) modules: Vec<u64>,
    pub(crate) resources: Vec<u64>,
    pub(crate) dictionaries: Vec<u64>,
}

pub(crate) enum LeafBlock<'c> {
    /// Its data, whether it is Zstandard data and whether checked, and its dictionary.
    Stored(&'c [u8], bool, bool, Option<usize>),
    /// The number of outputs and the formula data (by index), with the numbers of module and
    /// resource blocks before it and of non-leaf blocks (of all segments), and its segment.
    Formula { outputs: u64, data: usize, modules: usize, resources: usize, non_leaf: usize, segment: usize },
    /// A leaf block a file is at that is not there (salvaging, [`open_salvaging`]).
    Lost,
    /// A leaf block not read, nor to be evaluated ([`index::Index::blocks_for`]).
    Unread,
    /// A leaf block whose blocks do not read, its failure ([`index::Index::blocks_for`]).
    Bad(Failure),
}

/// The blocks `d` of an archive of `size_hint` with a metadata block or not, the payload of an
/// encrypted archive where `sealed`; `d` starting `base` bytes after the header magic (a
/// segment after the first, [`inspect`]), where the blocks are told to be.
pub(crate) fn parse<'c>(
    d: &'c [u8],
    base: usize,
    size_hint: Option<u64>,
    metadata: bool,
    sealed: bool,
    overlay: bool,
    runner: &dyn Runner,
) -> Decoded<Blocks<'c>> {
    let mut b = Blocks {
        leaves: Vec::new(),
        segments: Vec::new(),
        formulas: Vec::new(),
        non_leaf: Vec::new(),
        imports: Vec::new(),
        modules: Vec::new(),
        resources: Vec::new(),
        dictionaries: Vec::new(),
        dictionary_at: Vec::new(),
        sizes: BlockSizes::default(),
    };
    // the generic structure first: a block of an undefined critical type anywhere in it makes
    // the archive unsupported, whatever else is wrong with the other blocks
    let framed = frame(d)?;
    if sealed && framed.first().is_none_or(|b| b.1 != SIZE_HINT) {
        return invalid("an encrypted archive's payload without a size hint block");
    }
    if let Some(&(_, ty, ..)) = framed.iter().find(|&&(_, ty, ..)| critical(ty) && !defined(ty)) {
        return Err(Failure::Unsupported(format!("a block of an undefined critical type {ty:#x}")));
    }
    // the blocks before the segment read
    let mut first = Counts::default();
    let counts = |b: &Blocks| Counts {
        leaves: b.leaves.len(),
        non_leaf: b.non_leaf.len(),
        modules: b.modules.len(),
        resources: b.resources.len(),
        dictionaries: b.dictionaries.len(),
    };
    // (where the metadata block before the blocks is: the preceding segment's, of imports)
    let mut prior = None;
    // the imports and data pointer blocks of the segment read, none of them repeated (O25, D37)
    let mut imported = std::collections::HashSet::new();
    let mut pointed = std::collections::HashSet::new();
    for (start, ty, data, size) in framed {
        let at = base + start + HEADER_MAGIC.len();
        if critical(ty) {
            capped(ty, data)?;
        }
        // (a dictionary of the segment's, by its index in it)
        let dicts = (first.dictionaries, b.dictionaries.len());
        let dictionary_of = |d, has| dictionary_of(d, has, dicts.0, dicts.1);
        match ty {
            // spacer blocks, of any space: only compressors have to zero it
            0x00..=0x03 => {}
            SIZE_HINT if base + start == 0 => {
                let mut p = 0;
                // (of a prefix of the archive, that of the archive whole: not known)
                if size_hint.is_some_and(|h| leb(data, &mut p).ok() != Some(h) || p != data.len()) {
                    return invalid("bad size hint block");
                }
            }
            // data blocks: `001k kcss` (leaf) and `0100 kkss` (non-leaf, always checked), of a
            // dictionary where kk is 2
            0x20..=0x37 => {
                let (data, dict) = dictionary_of(data, ty & 0x10 != 0)?;
                b.sizes.leaves.push(size);
                let block = LeafBlock::Stored(data, ty & 0x18 != 0, ty & 0x04 != 0, dict);
                b.leaves.push(LeafRecord { block, at, dictionary: dict });
            }
            0x40..=0x4b => {
                let (data, dict) = dictionary_of(data, ty & 0x08 != 0)?;
                b.non_leaf.push(NonLeafRecord { item: NonLeaf::data(data, ty & 0x0c != 0, dict), at });
                b.sizes.non_leaf.push(size);
            }
            // a data pointer block, resolved once the segments before it are all parsed
            DATA_POINTER => {
                let (back, ordinal, size, sum) = pointer_fields(data)?;
                if !pointed.insert((back, ordinal)) {
                    return invalid("two data pointer blocks of a segment to the same item");
                }
                let segment = b.segments.len();
                let p = Pointer { segment, back, ordinal, size, sum };
                let item = NonLeaf { pointer: Some(p), ..NonLeaf::data(&[], false, None) };
                b.non_leaf.push(NonLeafRecord { item, at });
                b.sizes.non_leaf.push(size);
            }
            // import blocks: `0101 1ess`, of an item each import (the block's bytes those of the
            // first)
            0x58..=0x5f => {
                let imports = imports_of(&decoded(data, true, true)?, ty & 0x04 != 0, overlay, prior)?;
                for (k, i) in imports.into_iter().enumerate() {
                    if !imported.insert((i.external, i.path.clone(), i.offset, i.size)) {
                        return invalid("a range imported twice in a segment");
                    }
                    b.non_leaf.push(NonLeafRecord { item: NonLeaf::import(b.imports.len()), at });
                    b.imports.push(i);
                    b.sizes.non_leaf.push(if k == 0 { size } else { 0 });
                }
            }
            // dictionary blocks: `0101 0tss`, and a shorthand block naming a known dictionary
            0x50..=0x57 => {
                b.sizes.dictionaries.push(size);
                b.dictionary_at.push(at);
                b.dictionaries.push(match ty {
                    0x50 => shorthand_dictionary_of(data, runner)?,
                    _ => parsed_dictionary(ty, data)?,
                });
            }
            // a shorthand block: the hash of a registered module (resolved on first use)
            0x60..=0x63 => {
                b.sizes.modules.push(size);
                b.modules.push(ModuleRecord { src: parsed_module(ty, data)?, at, data });
            }
            0x64..=0x67 => {
                b.sizes.resources.push(size);
                b.resources.push(ResourceRecord { resource: parsed_resource(data)?, at, data });
            }
            // formula blocks: `0111 0dss`
            0x70..=0x77 => {
                let (data, dict) = dictionary_of(data, ty & 0x04 != 0)?;
                let (outputs, data) = formula_head(data)?;
                b.formulas.push(FormulaRecord { data, dictionary: dict, decoded: None });
                b.sizes.leaves.push(size);
                let block = LeafBlock::Formula {
                    outputs,
                    data: b.formulas.len() - 1,
                    modules: b.modules.len(),
                    resources: b.resources.len(),
                    non_leaf: b.non_leaf.len(),
                    segment: b.segments.len(),
                };
                b.leaves.push(LeafRecord { block, at, dictionary: dict });
            }
            // mirror blocks and undefined non-critical blocks, not read
            _ if !critical(ty) => {}
            0x10..=0x17 if metadata => {
                prior = Some(at);
                let end = counts(&b);
                let m = Some((at, decoded(data, ty & 0x04 != 0, true)?));
                b.segments.push(Segmented { first, end, metadata: m });
                first = end;
                imported.clear();
                pointed.clear();
            }
            0x10..=0x17 => return invalid("a metadata block, but none in the footer"),
            _ => return invalid(format!("bad block of type {ty:#x}")),
        }
    }
    let end = counts(&b);
    if metadata && end != first {
        return invalid("content blocks after the last metadata block");
    }
    if !metadata {
        b.segments.push(Segmented { first, end, metadata: None });
    }
    // (of the whole archive: a segment parsed alone, [`inspect`], has those it points to apart)
    if base == 0 {
        resolve_pointers(&mut b)?;
    }
    Ok(b)
}

/// A block framed: where it starts, its type, its data and the bytes it takes (with its
/// padding).
type Framed<'d> = (usize, u64, &'d [u8], u64);

/// The blocks `d` framed.
pub(crate) fn frame(d: &[u8]) -> Decoded<Vec<Framed<'_>>> {
    let mut framed = Vec::new();
    let mut at = 0;
    while at < d.len() {
        let start = at;
        let head = frame_head(d, at)?;
        let (data, next) = head.extent(at, d.len())?;
        framed.push((start, head.ty, &d[data], (next - start) as u64));
        at = next;
    }
    Ok(framed)
}

/// The leading digit of block type `ty`: the first digit of its hexadecimal representation,
/// padded with zeros to at least 2 digits.
fn leading_digit(ty: u64) -> u64 {
    let digits = (64 - ty.leading_zeros()).div_ceil(4).max(2);
    ty >> (4 * (digits - 1))
}

/// Whether block type `ty` is critical: its leading digit is from 0 to 9.
pub(crate) fn critical(ty: u64) -> bool {
    leading_digit(ty) <= 9
}

/// Whether critical block type `ty` is defined by the spec, block-like structures included.
pub(crate) fn defined(ty: u64) -> bool {
    match ty {
        0x00..=0x04 | 0x20..=0x37 | 0x50 | 0x60 | DATA_POINTER => true,
        // (the types of a u64 size field of the kinds S80 bounds are reserved)
        0x10..=0x17 | 0x40..=0x4b | 0x51..=0x5f | 0x61..=0x67 | 0x70..=0x77 => ty % 4 != 3,
        _ => {
            matches!(ty, HEADER_TYPE | OVERLAY_HEADER_TYPE | FOOTER_TYPE | OVERLAY_FOOTER_TYPE | ENCRYPTED_HEADER_TYPE)
        }
    }
}

/// The most bytes the data of a block has, but of a spacer block and a leaf data block (spec,
/// S80).
pub(crate) const DATA_MAX: u64 = 1 << 28;

/// Whether the data `d` of a block of defined critical type `ty` is within what the spec allows
/// a block of its kind: [`DATA_MAX`] bytes, and [`NON_LEAF_MAX`] bytes decoded as it declares it
/// (S79, D39), nothing decoded.
pub(crate) fn capped(ty: u64, d: &[u8]) -> Decoded<()> {
    if matches!(ty, 0x00..=0x03 | 0x20..=0x37) {
        return Ok(());
    }
    if d.len() as u64 > DATA_MAX {
        return invalid("a block of more than 256 MiB of data");
    }
    // the decoded data, past a dictionary index (and the outputs of a formula block)
    let past = |d: &[u8], fields: usize| -> Decoded<usize> {
        let mut at = 0;
        for _ in 0..fields {
            leb(d, &mut at)?;
        }
        Ok(at)
    };
    let (kind, zstd, at) = match ty {
        0x10..=0x17 => ("metadata", ty & 0x04 != 0, 0),
        0x40..=0x4b => ("non-leaf data", ty & 0x0c != 0, past(d, (ty & 0x08 != 0) as usize)?),
        0x51..=0x57 => ("dictionary", true, 0),
        0x58..=0x5f => ("import", true, 0),
        0x61..=0x63 => ("module", true, 0),
        0x64..=0x67 => ("resource", true, 0),
        0x70..=0x77 => ("formula", true, past(d, 1 + (ty & 0x04 != 0) as usize)?),
        _ => return Ok(()),
    };
    if decoded_len(&d[at..], zstd)? > NON_LEAF_MAX {
        return invalid(format!("a {kind} block of more than 128 MiB decoded"));
    }
    Ok(())
}

/// The data of a block's data `d` past its dictionary index where it has one (`has`), and the
/// index: one of the dictionary blocks from `first` to `before` (those of its segment before it),
/// as an index among all.
pub(crate) fn dictionary_of(d: &[u8], has: bool, first: usize, before: usize) -> Decoded<(&[u8], Option<usize>)> {
    if !has {
        return Ok((d, None));
    }
    let mut at = 0;
    let i = leb(d, &mut at)?;
    match usize::try_from(i).ok().filter(|&i| i < before - first) {
        Some(i) => Ok((&d[at..], Some(first + i))),
        None => invalid("a dictionary index of no dictionary block before"),
    }
}

/// The failure of a shorthand dictionary block of a dictionary not known (spec/shorthand.bs, S22).
pub(crate) fn shorthand_dictionary() -> Failure {
    Failure::Unsupported("a shorthand dictionary block of a dictionary not known".into())
}

/// The dictionary of the data `data` of a shorthand dictionary block (0x50), the known
/// dictionary `runner` has by its hash (spec/shorthand.bs, S20, S78).
pub(crate) fn shorthand_dictionary_of(data: &[u8], runner: &dyn Runner) -> Decoded<dict::Dictionary> {
    let hash: &[u8; 32] =
        data.try_into().map_err(|_| Failure::Invalid("a dictionary shorthand block not 32 bytes".into()))?;
    let (tables, d) = runner.dictionary(hash)?;
    dict::Dictionary::read(d, tables)
}

/// The dictionary of the data `data` of a dictionary block of type `ty` (`0101 0tss`, not 0x50).
pub(crate) fn parsed_dictionary(ty: u64, data: &[u8]) -> Decoded<dict::Dictionary> {
    dict::Dictionary::read(decoded(data, true, true)?, ty & 0x04 != 0)
}

/// The module of the data `data` of a module block of type `ty` (0x60..=0x63): the hash of a
/// registered one (resolved on first use) or a Wasm module.
pub(crate) fn parsed_module(ty: u64, data: &[u8]) -> Decoded<ModuleSrc> {
    if ty == 0x60 {
        let hash: [u8; 32] =
            data.try_into().map_err(|_| Failure::Invalid("a module shorthand block not 32 bytes".into()))?;
        return Ok(ModuleSrc::Registered(hash, OnceLock::new()));
    }
    Ok(ModuleSrc::Wasm(module_of_decoded(decoded(data, true, true)?)?))
}

/// The resource of the data `data` of a resource block.
pub(crate) fn parsed_resource(data: &[u8]) -> Decoded<Resource> {
    Ok(Resource::new(decoded(data, true, true)?))
}

/// The number of outputs of a formula block's data `d` (past its dictionary index), and the
/// rest.
pub(crate) fn formula_head(d: &[u8]) -> Decoded<(u64, &[u8])> {
    let mut p = 0;
    let outputs = leb(d, &mut p)?;
    if outputs == 0 {
        return invalid("a formula block of no outputs");
    }
    Ok((outputs, &d[p..]))
}

/// The decoded data of a block's data `d`.
pub(crate) fn decoded(d: &[u8], zstd: bool, checked: bool) -> Decoded<Vec<u8>> {
    decoded_with(d, zstd, checked, None)
}

/// The data of block data `d` stored as it is (not Zstandard data), its checksum checked: as
/// [`decoded_with`] gives it, not copied.
pub(crate) fn stored_checked(d: &[u8]) -> Decoded<&[u8]> {
    let end = d.len().checked_sub(8).ok_or_else(|| Failure::Invalid("truncated".into()))?;
    if !sum_holds(&checksum(&d[..end]).to_le_bytes()[..], &d[end..]) {
        return invalid("checksum mismatch");
    }
    Ok(&d[..end])
}

/// [`decoded`], of Zstandard data compressed with dictionary `dict`.
pub(crate) fn decoded_with(d: &[u8], zstd: bool, checked: bool, dict: Option<&dict::Dictionary>) -> Decoded<Vec<u8>> {
    decoded_upto(d, zstd, checked, dict, u64::MAX)
}

/// The most bytes a Zstandard block makes (RFC 8878, `Block_Maximum_Size`).
const ZSTD_BLOCK_MAX: u64 = 128 << 10;

/// The fields of Zstandard data `d` (its checksum, if any, from `end` on): the window
/// descriptor, the blocks and the size they make, as the data declares it.
fn zstd_fields(d: &[u8], end: usize) -> Decoded<(u8, &[u8], u64)> {
    let mut at = 0;
    // the original size by how much longer it is, or `0` then by how much shorter
    let delta = leb(d, &mut at)?;
    let shrink = if delta == 0 { leb(d, &mut at)? } else { 0 };
    let &window = d.get(at).filter(|_| at < end).ok_or_else(|| Failure::Invalid("truncated".into()))?;
    let blocks = &d[at + 1..end];
    let size = (blocks.len() as u64)
        .checked_add(delta)
        .and_then(|n| n.checked_sub(shrink))
        .ok_or_else(|| Failure::Invalid("bad size".into()))?;
    // (each block making any bytes takes 4 at least, its header and one, and makes 128 KiB at
    // most, RFC 8878's Block_Maximum_Size: more declared is invalid, not reserved)
    if size > (blocks.len() as u64 / 4 + 1).saturating_mul(ZSTD_BLOCK_MAX) {
        return invalid("a size declared beyond what its Zstandard blocks make");
    }
    Ok((window, blocks, size))
}

/// The length of the decoded data of checksummed data `d` (Zstandard data where `zstd`), as it
/// declares it: nothing decoded.
pub(crate) fn decoded_len(d: &[u8], zstd: bool) -> Decoded<u64> {
    let end = d.len().checked_sub(8).ok_or_else(|| Failure::Invalid("truncated".into()))?;
    if zstd { Ok(zstd_fields(d, end)?.2) } else { Ok(end as u64) }
}

/// The most bytes the decoded data of a block of the kinds S79 names has, and the stored content
/// of a non-leaf data block (spec, S79, D39).
pub(crate) const NON_LEAF_MAX: u64 = 1 << 27;

/// [`decoded_with`] of the first `want` bytes alone, where the data is longer: decompressed only
/// as far as those, its checksum (of all of it) not checked then (spec, "Partial access").
pub(crate) fn decoded_upto(
    d: &[u8],
    zstd: bool,
    checked: bool,
    dict: Option<&dict::Dictionary>,
    want: u64,
) -> Decoded<Vec<u8>> {
    let end = d.len().checked_sub(if checked { 8 } else { 0 }).ok_or_else(|| Failure::Invalid("truncated".into()))?;
    let (out, whole) = if zstd {
        let (window, blocks, size) = zstd_fields(d, end)?;
        (unzstd(window, blocks, size, want.min(size), dict)?, want >= size)
    } else {
        let n = end.min(usize::try_from(want).unwrap_or(usize::MAX));
        (d[..n].to_vec(), n == end)
    };
    if whole && checked && !sum_holds(&checksum(&out).to_le_bytes()[..], &d[end..]) {
        return invalid("checksum mismatch");
    }
    Ok(out)
}

/// The failure of libzstd's error `e`: a window larger than the context takes (2^27 bytes, its
/// default `WindowLogMax`) a resource failure (spec, C18), the others invalid.
fn zstd_failure(e: zstd_safe::ErrorCode) -> Failure {
    use zstd_safe::zstd_sys::ZSTD_ErrorCode::ZSTD_error_frameParameter_windowTooLarge as TOO_LARGE;
    let what = format!("zstd: {}", zstd_safe::get_error_name(e));
    // (as zstd-safe tells its codes: negated)
    match e == (TOO_LARGE as usize).wrapping_neg() {
        true => Failure::Resource(what),
        false => Failure::Invalid(what),
    }
}

/// Zstandard `blocks` of `window` making exactly `size` bytes, with dictionary `dict`: their
/// first `want` (of at most `size`) alone, decompressed as far as those where they are fewer.
fn unzstd(window: u8, blocks: &[u8], size: u64, want: u64, dict: Option<&dict::Dictionary>) -> Decoded<Vec<u8>> {
    let _s = aqr_common::trace::span("unzstd");
    // A context of the thread's, kept for the next frame (with its input buffer) where there is
    // no dictionary to refer to: archives have a formula block a leaf, each a frame, and making
    // a context for each was much of opening a big archive.
    thread_local! {
        static DCTX: RefCell<Option<zstd_safe::DCtx<'static>>> = const { RefCell::new(None) };
    }
    match dict {
        None => DCTX.with(|c| match c.try_borrow_mut() {
            Ok(mut c) => {
                let dctx = c.get_or_insert_with(zstd_safe::DCtx::create);
                dctx.reset(ResetDirective::SessionAndParameters).map_err(zstd_failure)?;
                unzstd_with(dctx, window, blocks, size, want)
            }
            Err(_) => unzstd_with(&mut zstd_safe::DCtx::create(), window, blocks, size, want),
        }),
        Some(d) => {
            let mut dctx = zstd_safe::DCtx::create();
            match d {
                dict::Dictionary::Raw(d) => dctx.ref_prefix(d).map(drop).map_err(zstd_failure)?,
                dict::Dictionary::Tables(d) => dctx.ref_ddict(d).map(drop).map_err(zstd_failure)?,
            }
            unzstd_with(&mut dctx, window, blocks, size, want)
        }
    }
}

/// [`unzstd`] with `dctx` (of its dictionary, if any).
fn unzstd_with(dctx: &mut zstd_safe::DCtx, window: u8, blocks: &[u8], size: u64, want: u64) -> Decoded<Vec<u8>> {
    // the frame: a header, then the blocks (not copied after it)
    let head = [ZSTD_MAGIC[0], ZSTD_MAGIC[1], ZSTD_MAGIC[2], ZSTD_MAGIC[3], 0, window];
    let mut frame = [&head[..], blocks].into_iter();
    let mut input = InBuffer::around(frame.next().unwrap());
    // up to one byte more than `size`, to tell a longer output: as much room as that from the
    // start where it can be had (written into as it is, without a window buffer of the
    // context's), else made as the output comes
    // (of a part, as much as that, decompressed into with the context's window buffer: the
    // output written into as it is would have to hold all of it)
    let part = want < size;
    let limit = if part { want } else { size.saturating_add(1) };
    let mut out: Vec<u8> = Vec::new();
    if let Ok(n) = usize::try_from(limit)
        && out.try_reserve_exact(n).is_ok()
        && !part
    {
        dctx.set_parameter(zstd_safe::DParameter::StableOutBuffer(true)).map_err(zstd_failure)?;
    }
    loop {
        if part && out.len() as u64 >= want {
            out.truncate(want as usize);
            return Ok(out);
        }
        let Some(room) = limit.checked_sub(out.len() as u64).filter(|&r| r > 0) else {
            return invalid("decompressed data longer than declared");
        };
        out.reserve(room.min(1 << 20) as usize);
        let (pos, before) = (out.len(), input.pos());
        let mut o = OutBuffer::around_pos(&mut out, pos);
        let hint = dctx.decompress_stream(&mut o, &mut input).map_err(zstd_failure)?;
        let written = o.pos() > pos;
        if hint == 0 {
            break;
        }
        if input.pos() == input.src.len()
            && let Some(next) = frame.next()
        {
            input = InBuffer::around(next);
        } else if !written && input.pos() == before {
            return invalid("truncated zstd data");
        }
    }
    if input.pos() != input.src.len() || frame.next().is_some() || out.len() as u64 != size {
        return invalid("zstd data of another size than declared");
    }
    Ok(out)
}

/// A leaf data block of no dictionary decoded as its data comes, in pieces (an archive coming in:
/// [`crate::incoming`]), its output given as it is decoded: of Zstandard data, its frame made of
/// its fields as `unzstd` makes it, decompressed as its blocks come; its size and checksum
/// checked once it came whole ([`LeafStream::finish`]).
pub struct LeafStream {
    dctx: Option<zstd_safe::DCtx<'static>>,
    /// The bytes of its content (its data less its checksum), and those taken so far.
    content: usize,
    took: usize,
    /// Of Zstandard data, its fields as far as they came, until they are whole; the size they
    /// declare; and whether its frame ended.
    head: Vec<u8>,
    size: Option<u64>,
    ended: bool,
    /// The bytes given so far, and their checksum.
    out: u64,
    hash: Xxh64,
    checked: bool,
    sum: Vec<u8>,
    buf: Vec<u8>,
}

/// The most bytes the fields of Zstandard data take before its blocks: two LEB128 numbers of 64
/// bits and the window descriptor.
const ZSTD_FIELDS_MAX: usize = 21;

impl LeafStream {
    /// Of a block of type `ty` whose data is `len` bytes (after its head): none where it is not
    /// a leaf data block, or one of a dictionary.
    pub fn new(ty: u64, len: usize) -> Option<LeafStream> {
        if !(0x20..=0x37).contains(&ty) || ty & 0x10 != 0 {
            return None;
        }
        let checked = ty & 0x04 != 0;
        let content = len.checked_sub(if checked { 8 } else { 0 })?;
        Some(LeafStream {
            dctx: (ty & 0x08 != 0).then(zstd_safe::DCtx::create),
            content,
            took: 0,
            head: Vec::new(),
            size: None,
            ended: false,
            out: 0,
            hash: Xxh64::new(0),
            checked,
            sum: Vec::new(),
            buf: Vec::new(),
        })
    }

    /// Takes the next bytes of its data, `d`, giving `sink` what they decode to.
    pub fn take(&mut self, d: &[u8], sink: &mut Sink) -> Decoded<()> {
        let n = d.len().min(self.content - self.took);
        let (c, rest) = d.split_at(n);
        self.took += n;
        self.sum.extend_from_slice(rest);
        if self.sum.len() > if self.checked { 8 } else { 0 } {
            return invalid("more data than its block's");
        }
        if self.dctx.is_none() {
            return self.give(c, sink);
        }
        if self.size.is_some() {
            return self.feed(c, sink);
        }
        // its fields, as far as they came
        self.head.extend_from_slice(c);
        let mut at = 0;
        let fields = leb(&self.head, &mut at).and_then(|delta| {
            let shrink = if delta == 0 { leb(&self.head, &mut at)? } else { 0 };
            let &window = self.head.get(at).ok_or_else(|| Failure::Invalid("truncated".into()))?;
            Ok((delta, shrink, window))
        });
        let (delta, shrink, window) = match fields {
            Ok(f) => f,
            Err(_) if self.head.len() < ZSTD_FIELDS_MAX && self.took < self.content => return Ok(()),
            Err(e) => return Err(e),
        };
        let blocks = (self.content - at - 1) as u64;
        let size = blocks
            .checked_add(delta)
            .and_then(|n| n.checked_sub(shrink))
            .ok_or_else(|| Failure::Invalid("bad size".into()))?;
        if size > (blocks / 4 + 1).saturating_mul(ZSTD_BLOCK_MAX) {
            return invalid("a size declared beyond what its Zstandard blocks make");
        }
        self.size = Some(size);
        let frame = [ZSTD_MAGIC[0], ZSTD_MAGIC[1], ZSTD_MAGIC[2], ZSTD_MAGIC[3], 0, window];
        self.feed(&frame, sink)?;
        let blocks = self.head.split_off(at + 1);
        self.head = Vec::new();
        self.feed(&blocks, sink)
    }

    /// Decompresses `input`, more of its frame.
    fn feed(&mut self, input: &[u8], sink: &mut Sink) -> Decoded<()> {
        if input.is_empty() {
            return Ok(());
        }
        if self.ended {
            return invalid("zstd data after its frame");
        }
        let mut dctx = self.dctx.take().expect("of Zstandard data");
        let mut buf = std::mem::take(&mut self.buf);
        buf.resize(ZSTD_BLOCK_MAX as usize, 0);
        let mut i = InBuffer::around(input);
        let r = loop {
            let mut o = OutBuffer::around(&mut buf[..]);
            let hint = match dctx.decompress_stream(&mut o, &mut i) {
                Ok(h) => h,
                Err(e) => break Err(zstd_failure(e)),
            };
            let (w, full) = (o.pos(), o.pos() == o.capacity());
            if let Err(e) = self.give(&buf[..w], sink) {
                break Err(e);
            }
            if hint == 0 {
                self.ended = true;
                break match i.pos() == input.len() {
                    true => Ok(()),
                    false => invalid("zstd data after its frame"),
                };
            }
            if i.pos() == input.len() && !full {
                break Ok(());
            }
        };
        (self.dctx, self.buf) = (Some(dctx), buf);
        r
    }

    fn give(&mut self, d: &[u8], sink: &mut Sink) -> Decoded<()> {
        if d.is_empty() {
            return Ok(());
        }
        self.out += d.len() as u64;
        if self.out > self.size.unwrap_or(self.content as u64) {
            return invalid("decompressed data longer than declared");
        }
        self.hash.update(d);
        sink(d)
    }

    /// Its data came whole: the bytes given, where they are as many as declared, of its checksum.
    pub fn finish(self) -> Decoded<u64> {
        if self.took < self.content || self.sum.len() < if self.checked { 8 } else { 0 } {
            return invalid("cut short");
        }
        let size = match self.dctx {
            Some(_) if !self.ended => return invalid("truncated zstd data"),
            Some(_) => self.size.unwrap_or(0),
            None => self.content as u64,
        };
        if self.out != size {
            return invalid("zstd data of another size than declared");
        }
        if self.checked && !sum_holds(&self.hash.digest().to_le_bytes()[..], &self.sum[..]) {
            return invalid("checksum mismatch");
        }
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of 2^27 bytes decoded; a larger one a resource failure, not an invalid archive
    /// (spec, C18): of a raw block of one byte, its window descriptor's exponent 17, then 18, and
    /// 17 with a mantissa.
    #[test]
    fn windows_past_2_27_resource() {
        let block = [9, 0, 0, b'x'];
        assert_eq!(unzstd(17 << 3, &block, 1, 1, None).unwrap(), b"x");
        for window in [18 << 3, 17 << 3 | 1] {
            let r = unzstd(window, &block, 1, 1, None);
            assert!(matches!(r, Err(Failure::Resource(_))), "{window:#x}: {r:?}");
        }
    }
}
