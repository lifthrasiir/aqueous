//! The bytes of a mapped image, from some RVA on, and its import tables.

use crate::{le32, le64};

/// The size of an import descriptor of a PE image's import directory (the directory ends with
/// an all-zero one).
pub const IMPORT_DESCRIPTOR_LEN: usize = 20;

/// The flag of a thunk of the import tables (64-bit images): the import is by ordinal, not by
/// the RVA of a hint and name.
pub const IMPORT_BY_ORDINAL: u64 = 0x8000_0000_0000_0000;

/// The bytes of an image laid out in memory (RVA `first` at `bytes[0]`), read by RVA. Every
/// read is checked: an RVA before or past the bytes is an error.
#[derive(Clone, Copy, Debug)]
pub struct MappedImage<'a> {
    pub bytes: &'a [u8],
    pub first: u32,
}

impl<'a> MappedImage<'a> {
    pub fn new(bytes: &'a [u8], first: u32) -> Self {
        MappedImage { bytes, first }
    }

    /// Where RVA `rva` is in the bytes.
    pub fn offset(&self, rva: u32) -> Result<usize, &'static str> {
        let o = rva.checked_sub(self.first).ok_or("an RVA before the image")? as usize;
        match o < self.bytes.len() {
            true => Ok(o),
            false => Err("an RVA past the image"),
        }
    }

    pub fn u32(&self, rva: u32) -> Result<u32, &'static str> {
        le32(self.bytes, self.offset(rva)?).ok_or("an RVA past the image")
    }

    pub fn u64(&self, rva: u32) -> Result<u64, &'static str> {
        le64(self.bytes, self.offset(rva)?).ok_or("an RVA past the image")
    }

    /// The string at `rva`, without its terminating zero.
    pub fn cstr(&self, rva: u32) -> Result<&'a [u8], &'static str> {
        let s = &self.bytes[self.offset(rva)?..];
        Ok(&s[..s.iter().position(|&b| b == 0).ok_or("an unterminated name")?])
    }

    /// The import descriptors of the directory at `dir_rva`, up to the all-zero one that ends it.
    pub fn imports(&self, dir_rva: u32) -> Imports<'a> {
        Imports { image: *self, rva: Some(dir_rva) }
    }

    /// The thunks of the table at `rva` (of PE32+), up to the zero that ends it.
    pub fn thunks(&self, rva: u32) -> Thunks<'a> {
        Thunks { image: *self, rva: Some(rva) }
    }
}

/// An import descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportDescriptor {
    /// Where it is in the image's bytes.
    pub offset: usize,
    /// The thunks that name the imports (`OriginalFirstThunk`), 0 where the loader reads the
    /// address table's own.
    pub original_first_thunk: u32,
    /// The RVA of the name of the library.
    pub name: u32,
    /// The import address table (`FirstThunk`), which the loader fills.
    pub first_thunk: u32,
}

impl ImportDescriptor {
    /// The RVA of the thunks that name the imports: the lookup table, else the address table.
    pub fn lookup(&self) -> u32 {
        if self.original_first_thunk != 0 { self.original_first_thunk } else { self.first_thunk }
    }
}

/// The import descriptors of an image ([`MappedImage::imports`]); ends with the first error.
#[derive(Clone, Debug)]
pub struct Imports<'a> {
    image: MappedImage<'a>,
    rva: Option<u32>,
}

impl Iterator for Imports<'_> {
    type Item = Result<ImportDescriptor, &'static str>;

    fn next(&mut self) -> Option<Self::Item> {
        let rva = self.rva.take()?;
        let r = (|| {
            let offset = self.image.offset(rva)?;
            let d = self
                .image
                .bytes
                .get(offset..offset + IMPORT_DESCRIPTOR_LEN)
                .ok_or("an import directory past the image")?;
            if d.iter().all(|&b| b == 0) {
                return Ok(None);
            }
            let field = |at| le32(d, at).ok_or("an import descriptor cut");
            Ok(Some(ImportDescriptor {
                offset,
                original_first_thunk: field(0)?,
                name: field(12)?,
                first_thunk: field(16)?,
            }))
        })();
        match r {
            Ok(Some(d)) => {
                self.rva = rva.checked_add(IMPORT_DESCRIPTOR_LEN as u32);
                Some(Ok(d))
            }
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

/// The thunks of an import table ([`MappedImage::thunks`]): each is [`IMPORT_BY_ORDINAL`] and an
/// ordinal, or the RVA of a hint and a name (the name from 2 bytes on); ends with the first error.
#[derive(Clone, Debug)]
pub struct Thunks<'a> {
    image: MappedImage<'a>,
    rva: Option<u32>,
}

impl Iterator for Thunks<'_> {
    type Item = Result<u64, &'static str>;

    fn next(&mut self) -> Option<Self::Item> {
        let rva = self.rva.take()?;
        match self.image.u64(rva) {
            Ok(0) => None,
            Ok(v) => {
                self.rva = rva.checked_add(8);
                Some(Ok(v))
            }
            Err(e) => Some(Err(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;

    /// An image from RVA 0x1000: descriptors at 0x1000 (two and the end), lookup tables, names.
    fn sample() -> Vec<u8> {
        let mut b = std::vec![0u8; 0x200];
        let put32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let put64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        // descriptor 0: lookup 0x1100, name 0x1140, address 0x1120; descriptor 1: no lookup
        put32(&mut b, 0, 0x1100);
        put32(&mut b, 12, 0x1140);
        put32(&mut b, 16, 0x1120);
        put32(&mut b, 20 + 12, 0x1150);
        put32(&mut b, 20 + 16, 0x1130);
        put64(&mut b, 0x100, 0x1160);
        put64(&mut b, 0x108, IMPORT_BY_ORDINAL | 7);
        put64(&mut b, 0x130, 0x1160);
        b[0x140..0x145].copy_from_slice(b"a.dll");
        b[0x150..0x155].copy_from_slice(b"b.dll");
        b[0x162..0x166].copy_from_slice(b"Name");
        b
    }

    #[test]
    fn walks_descriptors_and_thunks() {
        let b = sample();
        let im = MappedImage::new(&b, 0x1000);
        let ds: Vec<_> = im.imports(0x1000).collect::<Result<_, _>>().unwrap();
        assert_eq!(ds.len(), 2);
        assert_eq!((ds[0].lookup(), ds[1].lookup(), ds[1].offset), (0x1100, 0x1130, 20));
        assert_eq!(im.cstr(ds[1].name).unwrap(), b"b.dll");
        let t: Vec<_> = im.thunks(ds[0].lookup()).collect::<Result<_, _>>().unwrap();
        assert_eq!(t, [0x1160, IMPORT_BY_ORDINAL | 7]);
        assert_eq!(im.cstr(t[0] as u32 + 2).unwrap(), b"Name");
    }

    #[test]
    fn errors_end_the_walk() {
        let b = sample();
        let im = MappedImage::new(&b[..0x20], 0x1000);
        let r: Vec<_> = im.imports(0x1000).collect();
        assert!(r[0].is_ok() && r[1].is_err() && r.len() == 2);
        assert!(MappedImage::new(&b, 0x1000).imports(0x900).next().unwrap().is_err());
        assert!(MappedImage::new(&b, 0x1000).thunks(0x1ffc).next().unwrap().is_err());
        assert_eq!(MappedImage::new(&b[..0x144], 0x1000).cstr(0x1140), Err("an unterminated name"));
    }
}
