//! AZO streams (ESTsoft's compressor in ALZip's EGG archives) split into their data and a record
//! of their parse, and rebuilt bit for bit (`recons`), so that the data is stored instead. The
//! compressor is not reproduced: the record codes its parse given the data. `azo` decodes and
//! encodes streams of a parse; `formula` is the entry point (see aqr-formula), with the feature
//! `encode`; `module` is the code of the module, which `FORMAT.md` specifies.

pub mod azo;
#[cfg(feature = "encode")]
pub mod formula;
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
