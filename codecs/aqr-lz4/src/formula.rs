//! aqr-lz4 as a module of entry formulas (see aqr-formula): the LZ4 block or frame that
//! liblz4 compresses its input into, with the compressor's parameters. `FORMAT.md` specifies
//! it. The input is the data itself, which the formula may recompress in turn.

use aqr_common::varint;
use aqr_formula::{Formula, Module, Node};

use crate::block::{self, MAX_ACCELERATION};
use crate::frame;
use crate::module::{BLOCK, FRAME};

pub use crate::hc::decode as decode_hc;
pub use crate::module::decode;

pub const MODULE: Module = Module::new("lz4-recons", 2).with_plan(memory).with_contents(&[0]);

/// The memory of the module, a part module: its plan ([`crate::part::plan`]).
fn memory(u: &aqr_formula::Usage<'_>) -> Option<u64> {
    let &[data] = u.inputs else { return None };
    crate::part::plan(u.initial(), u.params, data)
}

/// The module `lz4hc-recons` (FORMAT.md §8): data cut into pieces, each a block of liblz4's HC
/// compressor at an optimal level (10 to 12), the blocks one after another. Unity's bundles are
/// made of such blocks (level 12, pieces of 128 KiB).
pub const HC_MODULE: Module = Module::new("lz4hc-recons", 1).with_plan(hc_memory).with_contents(&[0]);

fn hc_memory(u: &aqr_formula::Usage<'_>) -> Option<u64> {
    let &[data] = u.inputs else { return None };
    crate::hc::plan(u.initial(), u.params, data)
}

/// The params of `lz4hc-recons` whose output for `data` is the blocks `blocks` (in order, of the
/// pieces of `data` cut into `size` bytes), of the first level of `levels` that gives them; None
/// where none does. Each block is compared as soon as it is made.
pub fn hc_params(data: &[u8], size: usize, blocks: &[&[u8]], levels: &[u8]) -> Option<Vec<u8>> {
    if size == 0 || data.len().div_ceil(size) != blocks.len() {
        return None;
    }
    let mut hc = crate::hc::Hc::new();
    let mut out = Vec::new();
    let level = *levels.iter().find(|&&l| {
        data.chunks(size).zip(blocks).all(|(piece, &b)| {
            out.clear();
            hc.compress_into(piece, l, &mut out).is_ok() && out == b
        })
    })?;
    Some(crate::hc::put_params(level, size))
}

/// Firefox's container: this, the data's length (u32, little endian), then a block.
pub const MOZLZ4: [u8; 8] = *b"mozLz40\0";

/// Accelerations tried, in order: `LZ4_compress_default` (and the default level of frames)
/// first, then those of `lz4 --fast` and other common choices.
pub const ACCELERATIONS: [u32; 15] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 17, 32, MAX_ACCELERATION];

aqr_common::zopt! {
    /// The accelerations tried, in order ([`ACCELERATIONS`] by default).
    pub static ACCEL: Opt<&'static [u32]> =
        Opt::value("lz4:accel", &ACCELERATIONS, "accelerations tried to reproduce a stream, in order");
}

/// Whether `d` starts like a container this module rebuilds the stream of.
pub fn starts(d: &[u8]) -> bool {
    d.starts_with(&MOZLZ4) || d.starts_with(&frame::MAGIC)
}

/// Bytes of the container at the start of `d`: a `mozlz4` file up to the end of its block, or
/// a frame; None where its structure does not hold.
pub fn extent(d: &[u8]) -> Option<usize> {
    if d.starts_with(&MOZLZ4) { Some(mozlz4_block(d)?.1) } else { frame::end(d) }
}

/// The formula rebuilding `input`, or None where it is not a container this module takes or
/// its stream is not one the compressor gives. What follows the container is sliced as it is.
pub fn encode(input: &[u8], _threads: usize) -> Option<Formula> {
    if input.starts_with(&MOZLZ4) {
        mozlz4(input)
    } else if input.starts_with(&frame::MAGIC) {
        lz4_frame(input)
    } else {
        None
    }
}

/// The inflated length and the end of the block of the `mozlz4` file `d`.
fn mozlz4_block(d: &[u8]) -> Option<(usize, usize)> {
    let n = u32::from_le_bytes(*d.get(8..)?.first_chunk()?) as usize;
    Some((n, 12 + block::end(&d[12..], n)?))
}

fn mozlz4(d: &[u8]) -> Option<Formula> {
    let (n, end) = mozlz4_block(d)?;
    let blk = &d[12..end];
    let mut data = Vec::with_capacity(n);
    block::decode(blk, &mut data, 0, n).ok()?;
    let mut params = vec![BLOCK];
    ACCEL.get().iter().find(|&&a| {
        params.truncate(1);
        varint::put(&mut params, a as u64);
        crate::part::reproduces(&params, &data, blk)
    })?;
    let mut f = Formula::default();
    f.push("lz4", [&d[..12], &d[end..]].concat());
    let data = f.push("raw", data);
    f.root = Node::concat([
        Node::slice(0, 0, 12),
        Node::apply(MODULE, params, vec![data], blk.len() as u64),
        Node::slice(0, 12, (d.len() - end) as u64),
    ]);
    Some(f)
}

fn lz4_frame(d: &[u8]) -> Option<Formula> {
    let fr = frame::decode(d).ok()?;
    if !frame::encodable(fr.flg, fr.bd) {
        return None;
    }
    let orig = &d[..fr.len];
    let a =
        *ACCEL.get().iter().find(|&&a| matches!(frame::encode(&fr.data, fr.flg, fr.bd, a, Some(orig)), Ok(Some(_))))?;
    let mut params = vec![FRAME];
    varint::put(&mut params, a as u64);
    params.extend_from_slice(&[fr.flg, fr.bd]);
    let mut f = Formula::default();
    f.push("lz4", d[fr.len..].to_vec());
    let data = f.push("raw", fr.data);
    f.root = Node::concat([
        Node::apply(MODULE, params, vec![data], fr.len as u64),
        Node::slice(0, 0, (d.len() - fr.len) as u64),
    ]);
    Some(f)
}
