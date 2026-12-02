//! Lossless Wavefront OBJ recompression: an OBJ file is split into streams that are stored
//! smaller, and restored bit for bit. `formula` is the entry point (see aqr-formula).

// The code of the modules alone uses only part of the rest.
#![cfg_attr(not(feature = "encode"), allow(unused))]

aqr_common::zopt_namespace!("obj", "Wavefront OBJ files (aqr-obj)");

pub mod ans;
pub mod block;
pub mod codec;
mod corner;
#[cfg(feature = "encode")]
pub mod formula;
pub mod module;
mod recent;
#[cfg(feature = "encode")]
pub mod style;
pub mod varint;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}

pub use aqr_common::mem;
