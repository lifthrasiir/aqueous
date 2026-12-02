//! Snappy recompression: a Snappy stream is rebuilt bit for bit from its data, by Snappy's
//! compressor reimplemented (`snappy`), so that the data is stored instead. `formula` is the
//! entry point (see aqr-formula), with the feature `encode`; `module` is the code of the
//! modules, which `FORMAT.md` specifies.
//!
//! LevelDB tables (`leveldb`), whose blocks Snappy compresses, are rebuilt whole: the contents
//! of their blocks are stored, and the trailers and the footer derived.

aqr_common::zopt_namespace!("snappy", "Snappy streams and LevelDB tables (aqr-snappy)");

pub mod crc32c;
#[cfg(feature = "encode")]
pub mod formula;
pub mod leveldb;
pub mod module;
pub mod snappy;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
