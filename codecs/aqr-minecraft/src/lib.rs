//! Minecraft's region files (`.mca`, of chunks, entities and points of interest): a file is
//! rebuilt bit for bit from the data of its chunks, their zlib streams made again by aqr-flate's
//! emulation of zlib, so that the archive stores the data instead. `formula` is the entry point
//! (see aqr-formula); `FORMAT.md` specifies the module; `region` reads the files.

pub mod dh;
#[cfg(feature = "encode")]
pub mod formula;
pub mod layout;
pub mod lods;
#[cfg(feature = "encode")]
pub mod lods_formula;
pub mod model;
pub mod module;
pub mod nbt;
pub mod region;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
