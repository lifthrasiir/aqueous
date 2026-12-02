//! FASTA files of nucleotide sequences, rebuilt bit for bit from their parts: the bases A, C,
//! G and T as symbols coded by an adaptive order-9 model and rANS ([`bases`]), and apart from
//! them the headers, the line layout, the case and the other letters (N runs, IUPAC codes)
//! ([`fasta`]). `formula` is the entry point (a module of aqr-formula); `FORMAT.md`
//! specifies it.

pub mod bases;
pub mod fasta;
#[cfg(feature = "encode")]
pub mod formula;
pub mod module;
pub mod stream;

pub use aqr_common::Corrupt as Error;

pub type Result<T> = std::result::Result<T, Error>;

#[cold]
pub fn corrupt() -> Error {
    Error("corrupt input")
}
