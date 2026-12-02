//! WebAssembly modules, rebuilt bit for bit from streams: the code's instructions split by
//! field, the data segments' bytes apart ([`wasm`]). `formula` is the entry point (a module of
//! aqr-formula); `FORMAT.md` specifies it.

#[cfg(feature = "encode")]
pub mod formula;
pub mod module;
pub mod wasm;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
