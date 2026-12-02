//! Ogg files (RFC 3533) rebuilt bit for bit from their logical streams' packets and the layout
//! of their pages ([`layout`]): the lacing values follow from the packets, the CRCs from the
//! pages, and the header types, sequence numbers and granule positions are coded against what
//! they are predicted to be. `formula` is the entry point (a module of aqr-formula), which gives
//! Vorbis streams' audio packets to aqr-vorbis; `FORMAT.md` specifies it.

pub mod crc;
#[cfg(feature = "encode")]
pub mod formula;
pub mod layout;
pub mod module;
pub mod page;
#[cfg(feature = "encode")]
pub mod plan;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
