//! GNU gettext message catalogs (`.mo` files), rebuilt bit for bit from the file without its
//! tables: the lengths and offsets of the strings follow from the strings, laid out one after
//! another, and the hash table from the original strings ([`mo`]). `formula` is the entry point
//! (a module of aqr-formula); `FORMAT.md` specifies it.

#[cfg(feature = "encode")]
pub mod formula;
pub mod mo;
pub mod module;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
