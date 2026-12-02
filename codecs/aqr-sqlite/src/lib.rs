//! Lossless SQLite 3 database recompression: a database file is split into streams, and
//! rebuilt from them bit for bit. `formula` is the entry point (a module of aqr-formula).

#![allow(clippy::needless_range_loop)]

aqr_common::zopt_namespace!("sqlite", "SQLite databases (aqr-sqlite)");

pub mod blobs;
#[cfg(feature = "encode")]
pub mod formula;
pub mod index;
pub mod module;
pub mod page;
pub mod par;
pub mod record;
pub mod transform;
pub mod varint;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}

pub use aqr_common::mem;
