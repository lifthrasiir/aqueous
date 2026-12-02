//! Apple's LZFSE and LZVN streams split into their data and a record, and rebuilt bit for bit.
//! A stream is a chain of blocks of magic `bvx?`: LZFSE (`bvx2`), LZVN (`bvxn`), stored (`bvx-`),
//! ending with `bvx$` (`bvx`). LZVN is also found alone, without blocks (`lzvn`).

aqr_common::zopt_namespace!("bvx", "LZFSE and LZVN streams (aqr-bvx)");

pub mod bvx;
#[cfg(feature = "encode")]
pub mod formula;
pub mod fse;
pub mod lzvn;
pub mod module;
pub mod plan;
pub mod recons;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
