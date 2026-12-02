//! The module's streams taken in pieces: the inputs read in order ([`Pull`], [`Reader`], and
//! the data of [`crate::window::Window`]) and the output put in order ([`Put`]), so that a part
//! module holds a piece of each and nothing of their lengths (FORMAT.md, "The module"). They
//! are [`aqr_api::stream`]'s.

pub use aqr_api::stream::{Pull, Put, Reader, Slice};
pub use aqr_common::arith::{Body, PIECE};
