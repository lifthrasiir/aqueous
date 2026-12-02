//! Entry formulas (docs/xform-design.md §4.2): what a recompressor makes of a file, as an
//! expression over the data it extracted rather than one opaque byte string.
//!
//! A [`Formula`] is a tree of [`Node`]s over [`Stream`]s:
//! - `slice`: a byte range of a stream;
//! - `concat`: nodes one after another;
//! - `pack`: nodes as a [`packed`] byte sequence, for a module taking a list of them as one
//!   input;
//! - `apply`: a [`Module`] (a pure function of its inputs, resources and parameters) applied
//!   to nodes, declaring the size of its output;
//! - `output`: an output of an application of several outputs, [`Shared`], which the formula
//!   lists apart and whose every output is taken by exactly one `output` node: an output of
//!   the module, or one split from its only output by the sizes declared;
//! - `patch`: a [`patch`] of a node against another one, its source.
//!
//! Streams are not placed yet: the archive encoder lays them out into non-leaf blocks, and
//! [`Stream::class`] tells it which streams are alike (to share frames and a dictionary, §3),
//! and [`Stream::kind`] what the recompressor knows of the bytes: whether they may hold files
//! for another recompressor to look for, are one such file, or are not worth looking into.
//! What belongs to the archive is left out: `ref` to other entries, and the resource
//! declarations of `apply` (memory limit, capacities), which the archive encoder
//! measures while verifying (§6). [`Resource`]s (§5.6), the models that modules take, are
//! held by the applications, and the archive encoder stores each once.
//!
//! A formula is evaluated, and stored as an Aqueous archive, by aqr-archive (its `Evaluate` and
//! `encode`): this crate is what recompressors declare, with what they need to make it (the
//! [`store`] of large buffers, [`patch`]es, the [`probe`] of whether they pay).

mod bytes;
mod formula;
mod module;
mod node;
/// Packed byte sequences, as aqr-common has them ([`Node::pack`] makes one in a formula).
pub use aqr_common::packed;
pub mod patch;
mod pieces;
pub mod probe;
pub mod store;
mod stream;

pub use bytes::*;
pub use formula::*;
pub use module::*;
pub use node::*;
pub use stream::*;

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

/// The ranges `(start, end)` of `sorted` (by start) merged: those overlapping or touching are one.
pub fn merge_ranges(sorted: impl IntoIterator<Item = (u64, u64)>) -> Vec<(u64, u64)> {
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (a, b) in sorted {
        match merged.last_mut() {
            Some(m) if a <= m.1 => m.1 = m.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// The bytes of the ranges `(key, start, end)` of `sorted` (by key, then start) in all, the
/// overlapping ones of a key counted once; saturating.
pub fn distinct_len<K: Eq + Copy>(sorted: impl IntoIterator<Item = (K, u64, u64)>) -> u64 {
    let (mut total, mut last): (u64, Option<(K, u64, u64)>) = (0, None);
    for (k, a, b) in sorted {
        match &mut last {
            Some(l) if l.0 == k && a <= l.2 => l.2 = l.2.max(b),
            _ => {
                total = total.saturating_add(last.map_or(0, |l| l.2 - l.1));
                last = Some((k, a, b));
            }
        }
    }
    total.saturating_add(last.map_or(0, |l| l.2 - l.1))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl Error {
    pub fn new(msg: impl Into<String>) -> Error {
        Error(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// `n` bytes of pseudo-random noise from `seed`, the same everywhere (for tests).
#[cfg(test)]
pub(crate) fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 56) as u8
        })
        .collect()
}

#[cfg(test)]
mod range_tests {
    use super::*;

    #[test]
    fn merging_ranges() {
        assert_eq!(merge_ranges([(0, 3), (2, 5), (5, 6), (8, 9)]), [(0, 6), (8, 9)]);
        assert_eq!(merge_ranges([]), []);
        assert_eq!(distinct_len([(0, 0, 4), (0, 2, 6), (1, 0, 3), (1, 3, 4)]), 10);
        assert_eq!(distinct_len::<u8>([]), 0);
    }
}
