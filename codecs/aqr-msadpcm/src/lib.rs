//! Microsoft ADPCM blocks (of WAV files, `WAVE_FORMAT_ADPCM`, and of XACT's wave banks) as a
//! record of their headers and nibbles under an adaptive model of the decoder's state
//! ([`codec`]), and back bit for bit. `formula` is the entry point (a module of aqr-formula);
//! `FORMAT.md` specifies it.

pub mod codec;
#[cfg(feature = "encode")]
pub mod formula;
pub mod module;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;
