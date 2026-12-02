//! Android DEX files rebuilt bit for bit (`FORMAT.md`): the strings front-coded, the tables of
//! ids and class definitions by column, the classes' data with the offsets of their code as
//! ranks, and the other sections each in a stream of its own, for the archive to compress.
//! `formula` is the entry point (see aqr-formula).

pub mod code;
pub mod dex;
#[cfg(feature = "encode")]
pub mod encode;
#[cfg(feature = "encode")]
pub mod formula;
pub mod module;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
