//! FITS files, rebuilt bit for bit from their parts ([`fits`]): headers as text, integer images
//! coded by a pixel model ([`image`]), tile-compressed images (fpack's `RICE_1`) rebuilt from
//! their pixels and the codes of their Rice blocks ([`rice`], [`tiled`]). `formula` is the entry
//! point (modules of aqr-formula); `FORMAT.md` specifies them.

aqr_common::zopt_namespace!("fits", "FITS astronomy files (aqr-fits)");

pub mod bits;
pub mod fits;
#[cfg(feature = "encode")]
pub mod formula;
pub mod image;
pub mod module;
pub mod pyramid;
pub mod rice;
pub mod table;
pub mod tiled;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
