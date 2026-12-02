//! HDF5 recompression: the deflated chunks of an HDF5 file's datasets are rebuilt bit for bit
//! by aqr-flate from their data, so that the data is stored instead. `formula` is the entry
//! point (see aqr-formula); `hdf5` reads what of a file it needs. Datasets of floats are coded
//! by a model of their own ([`float`]), the module `hdf5-recons-float` ([`module`]) giving their
//! chunks to aqr-flate. `FORMAT.md` tells what is stored.

pub mod float;
#[cfg(feature = "encode")]
pub mod formula;
pub mod hdf5;
pub mod module;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
