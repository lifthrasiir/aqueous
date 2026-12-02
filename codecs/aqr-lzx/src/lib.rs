//! LZX chunks, as WIM files hold them, split into their data and a record of their parse, and
//! rebuilt bit for bit, so that the data is stored instead. Microsoft's encoder is not
//! reproduced: the record codes its parse given the data (`recons`). `lzx` reads and writes
//! chunks; `formula` is the entry point (see aqr-formula), with the feature `encode`; `module`
//! is the code of the module, which `FORMAT.md` specifies.

aqr_common::zopt_namespace!("lzx", "LZX chunks (aqr-lzx)");

#[cfg(feature = "encode")]
pub mod formula;
pub mod lzx;
pub mod module;
#[cfg(feature = "encode")]
pub mod plan;
pub mod recons;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
