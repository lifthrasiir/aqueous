//! LZ4 recompression: an LZ4 stream is rebuilt bit for bit from its data, by liblz4's fast
//! compressor reimplemented (`block`, `frame`), so that the data is stored instead. `formula`
//! is the entry point (see aqr-formula), with the feature `encode`; `module` is the code of the
//! module, which `FORMAT.md` specifies.
//!
//! Two containers are taken: Firefox's `mozlz4` (one block) and LZ4 frames with independent
//! blocks.

aqr_common::zopt_namespace!("lz4", "LZ4 blocks and frames (aqr-lz4)");

pub mod block;
#[cfg(feature = "encode")]
pub mod formula;
pub mod frame;
pub mod module;
pub mod part;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
