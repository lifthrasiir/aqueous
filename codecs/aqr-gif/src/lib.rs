//! GIF files whose images' LZW streams are rebuilt bit for bit from their pixels, coded by a
//! context model of palette indices, and a record of the encoder's choices given the pixels.
//! The rest of the file (headers, palettes, extensions) is a skeleton kept as it is.

#[cfg(feature = "encode")]
pub mod formula;

aqr_common::zopt_namespace!("gif", "GIF images (aqr-gif)");

pub mod gif;
pub mod lzw;
pub mod model;
pub mod module;
pub mod recons;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
