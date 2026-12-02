//! Android resource tables (`resources.arsc`) rebuilt bit for bit (`FORMAT.md`): the string
//! pools' strings without their offsets and lengths, the type chunks' entries by field with
//! their offsets derived and their keys and values predicted by the configurations before, the
//! other chunks as they are. `formula` is the entry point (see aqr-formula).

pub mod arsc;
#[cfg(feature = "encode")]
pub mod encode;
#[cfg(feature = "encode")]
pub mod formula;
pub mod module;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
