//! Block-compressed textures (BC1 to BC7, ETC1/2 and EAC, PVRTC, ASTC), rebuilt bit for bit from
//! their blocks' endpoints and indices coded by context models (BC1 to BC5's are [`model`]'s, the
//! other families' their own): the endpoints predicted from the blocks around, the indices from
//! the pixels around as the blocks decode. The DDS container ([`dds`]) is its header around the
//! blocks, kept as it is. `formula` is the entry point (a
//! module of aqr-formula); `FORMAT.md` specifies it.

#![allow(clippy::needless_range_loop)]

pub mod astc;
pub mod astcm;
pub mod bc;
pub mod bc6h;
pub mod bc7;
pub mod bcn;
pub mod bptc;
pub mod coder;
pub mod container;
pub mod copies;
pub mod dds;
pub mod etc;
pub mod etcm;
#[cfg(feature = "encode")]
pub mod formula;
pub mod layout;
pub mod model;
pub mod module;
pub mod plane;
pub mod pvrtc;
pub mod texture;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
