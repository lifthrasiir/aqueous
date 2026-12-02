//! A reader of PE images from untrusted bytes (see the README): [`PeImage`] over the bytes of a
//! file, [`Image`] (in `image`) over the bytes of a mapped image.

#![no_std]
#![forbid(unsafe_code)]

mod image;

pub use image::{IMPORT_BY_ORDINAL, IMPORT_DESCRIPTOR_LEN, ImportDescriptor, Imports, MappedImage, Thunks};

/// The size of a section header.
pub const SECTION_HEADER_LEN: usize = 40;

/// The index of the data directory of the import table.
pub const DIR_IMPORT: usize = 1;
/// The index of the data directory of the certificate table (Authenticode's signatures; its
/// address is a file offset, not an RVA).
pub const DIR_CERTIFICATE: usize = 4;

fn le16(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn le32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn le64(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// A PE image in the bytes of a file (all of it or its start, as far as the headers go): what
/// `parse` has checked is the "MZ" signature, the "PE\0\0" at the offset the DOS header tells,
/// and the magic of the optional header (PE32 or PE32+); the rest is read as it is asked for.
#[derive(Clone, Copy, Debug)]
pub struct PeImage<'a> {
    data: &'a [u8],
    /// The offset of the PE signature.
    pe: usize,
    plus: bool,
}

/// A section header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    /// The size of its data in the file, and where it is.
    pub raw_size: u32,
    pub raw_ptr: u32,
    pub characteristics: u32,
}

impl Section {
    /// The bigger of its sizes in memory and in the file: what it covers from its address.
    pub fn span(&self) -> u32 {
        self.virtual_size.max(self.raw_size)
    }
}

impl<'a> PeImage<'a> {
    /// The image in `data`, where its headers up to the optional header's magic are there.
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        if !data.starts_with(b"MZ") {
            return None;
        }
        let pe = le32(data, 0x3c)? as usize;
        if data.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let plus = match le16(data, pe.checked_add(24)?)? {
            0x10b => false,
            0x20b => true,
            _ => return None,
        };
        Some(PeImage { data, pe, plus })
    }

    /// The bytes it was made of.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Where the PE signature is (the file header follows it).
    pub fn pe_offset(&self) -> usize {
        self.pe
    }

    /// Where the optional header is (after the 20 bytes of the file header).
    pub fn optional_offset(&self) -> usize {
        self.pe + 24
    }

    /// Whether it is PE32+ (64-bit), not PE32.
    pub fn is_plus(&self) -> bool {
        self.plus
    }

    /// The machine of its file header.
    pub fn machine(&self) -> u16 {
        // (within the bytes: the optional header's magic after it was)
        le16(self.data, self.pe + 4).unwrap_or(0)
    }

    /// The number of its sections.
    pub fn section_count(&self) -> usize {
        le16(self.data, self.pe + 6).unwrap_or(0) as usize
    }

    /// The size of its optional header (its data directories included).
    pub fn optional_size(&self) -> usize {
        le16(self.data, self.pe + 20).unwrap_or(0) as usize
    }

    /// A little-endian field of the optional header at `at` from its start.
    pub fn optional_u32(&self, at: usize) -> Option<u32> {
        le32(self.data, self.optional_offset().checked_add(at)?)
    }

    /// Its preferred base address.
    pub fn image_base(&self) -> Option<u64> {
        match self.plus {
            true => le64(self.data, self.optional_offset() + 24),
            false => self.optional_u32(28).map(u64::from),
        }
    }

    pub fn section_alignment(&self) -> Option<u32> {
        self.optional_u32(32)
    }

    pub fn file_alignment(&self) -> Option<u32> {
        self.optional_u32(36)
    }

    pub fn size_of_image(&self) -> Option<u32> {
        self.optional_u32(56)
    }

    /// The size of its headers rounded up to the file alignment, which the first section's data
    /// follows.
    pub fn size_of_headers(&self) -> Option<u32> {
        self.optional_u32(60)
    }

    /// Where the subsystem field is in the file.
    pub fn subsystem_offset(&self) -> usize {
        self.optional_offset() + 68
    }

    /// The number of its data directories (as the optional header says; the room that they
    /// have is not checked).
    pub fn directory_count(&self) -> Option<u32> {
        self.optional_u32(if self.plus { 108 } else { 92 })
    }

    /// Where its data directory `i` is in the file (an entry of 8 bytes: the address and the
    /// size), whether or not the image has it.
    pub fn directory_offset(&self, i: usize) -> usize {
        self.optional_offset() + if self.plus { 112 } else { 96 } + 8 * i
    }

    /// The address and the size of its data directory `i`, where the image has it (`i` is below
    /// the count) and the bytes hold it.
    pub fn directory(&self, i: usize) -> Option<(u32, u32)> {
        if (self.directory_count()? as usize) <= i {
            return None;
        }
        let at = self.directory_offset(i);
        Some((le32(self.data, at)?, le32(self.data, at + 4)?))
    }

    /// Where its section table is.
    pub fn section_table_offset(&self) -> Option<usize> {
        self.optional_offset().checked_add(self.optional_size())
    }

    /// Its section headers, where the bytes hold all of the table.
    pub fn sections(&self) -> Option<Sections<'a>> {
        let at = self.section_table_offset()?;
        let n = self.section_count();
        let table = self.data.get(at..at.checked_add(n * SECTION_HEADER_LEN)?)?;
        Some(Sections { table })
    }

    /// Its section headers as far as the bytes hold them (a file may be cut short, or its count lie).
    pub fn sections_present(&self) -> Sections<'a> {
        let table = self.section_table_offset().and_then(|at| self.data.get(at..)).unwrap_or_default();
        let n = (table.len() / SECTION_HEADER_LEN).min(self.section_count());
        Sections { table: &table[..n * SECTION_HEADER_LEN] }
    }

    /// Where the data of its headers and sections end in the file, which is where the overlay
    /// starts: the end of the headers (`SizeOfHeaders`, at least the section table) or of the raw
    /// data of the last section, whichever is further. Not clamped to the bytes (a file may be
    /// cut short, or lie), so that the caller says what it holds. None where the bytes lack the
    /// section table.
    pub fn sections_end(&self) -> Option<u64> {
        let table = self.section_table_offset()? as u64 + (self.section_count() * SECTION_HEADER_LEN) as u64;
        let mut end = u64::from(self.size_of_headers()?).max(table);
        for s in self.sections()? {
            if s.raw_size > 0 {
                end = end.max(u64::from(s.raw_ptr) + u64::from(s.raw_size));
            }
        }
        Some(end)
    }
}

/// The section headers of a [`PeImage`].
#[derive(Clone, Debug)]
pub struct Sections<'a> {
    table: &'a [u8],
}

impl Iterator for Sections<'_> {
    type Item = Section;

    fn next(&mut self) -> Option<Section> {
        let (h, rest) = self.table.split_at_checked(SECTION_HEADER_LEN)?;
        self.table = rest;
        Some(Section {
            name: h[..8].try_into().ok()?,
            virtual_size: le32(h, 8)?,
            virtual_address: le32(h, 12)?,
            raw_size: le32(h, 16)?,
            raw_ptr: le32(h, 20)?,
            characteristics: le32(h, 36)?,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.table.len() / SECTION_HEADER_LEN;
        (n, Some(n))
    }
}

impl ExactSizeIterator for Sections<'_> {}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use super::*;

    /// A PE32+ (or PE32) image of two sections, data directories 16, and `extra` bytes after.
    pub(crate) fn sample(plus: bool, extra: usize) -> Vec<u8> {
        let opt_size = if plus { 112 + 128 } else { 96 + 128 };
        let table = 0x80 + 24 + opt_size;
        let mut d = vec![0u8; 0x400 + 0x200 + extra];
        d[..2].copy_from_slice(b"MZ");
        d[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        d[0x80..0x84].copy_from_slice(b"PE\0\0");
        d[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        d[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        d[0x94..0x96].copy_from_slice(&(opt_size as u16).to_le_bytes());
        let o = 0x98;
        d[o..o + 2].copy_from_slice(&(if plus { 0x20b } else { 0x10bu16 }).to_le_bytes());
        let (base, count) = if plus { (24, 108) } else { (28, 92) };
        d[o + base..o + base + 4].copy_from_slice(&0x40_0000u32.to_le_bytes());
        d[o + 32..o + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        d[o + 36..o + 40].copy_from_slice(&0x200u32.to_le_bytes());
        d[o + 60..o + 64].copy_from_slice(&0x400u32.to_le_bytes());
        d[o + count..o + count + 4].copy_from_slice(&16u32.to_le_bytes());
        for (i, (rva, raw)) in [(0x1000u32, 0x400u32), (0x2000, 0x600)].into_iter().enumerate() {
            let s = table + 40 * i;
            d[s..s + 5].copy_from_slice(b".text");
            d[s + 8..s + 12].copy_from_slice(&0x100u32.to_le_bytes());
            d[s + 12..s + 16].copy_from_slice(&rva.to_le_bytes());
            d[s + 16..s + 20].copy_from_slice(&0x200u32.to_le_bytes());
            d[s + 20..s + 24].copy_from_slice(&raw.to_le_bytes());
        }
        d.truncate(0x800 + extra);
        d.resize(0x800 + extra, 0);
        d
    }

    #[test]
    fn reads_both_widths() {
        for plus in [true, false] {
            let d = sample(plus, 100);
            let p = PeImage::parse(&d).unwrap();
            assert_eq!((p.is_plus(), p.machine(), p.section_count()), (plus, 0x8664, 2));
            assert_eq!(
                (p.image_base(), p.section_alignment(), p.file_alignment()),
                (Some(0x40_0000), Some(0x1000), Some(0x200))
            );
            assert_eq!(p.directory_count(), Some(16));
            let s: Vec<_> = p.sections().unwrap().collect();
            assert_eq!(s.len(), 2);
            assert_eq!((&s[1].name[..5], s[1].virtual_address, s[1].raw_ptr), (&b".text"[..], 0x2000, 0x600));
            assert_eq!(p.sections_end(), Some(0x800));
            assert_eq!(p.directory(4), Some((0, 0)));
            assert_eq!(p.directory(16), None);
        }
    }

    #[test]
    fn headers_alone_hold_the_end() {
        let d = sample(true, 0);
        let p = PeImage::parse(&d[..0x200]).unwrap();
        assert_eq!(p.sections_end(), Some(0x800));
        assert!(PeImage::parse(&d[..0x200]).unwrap().directory(4).is_some());
    }

    #[test]
    fn no_read_panics_on_cut_or_garbled_bytes() {
        let d = sample(true, 8);
        for n in 0..0x300 {
            if let Some(p) = PeImage::parse(&d[..n]) {
                let _ = (p.machine(), p.image_base(), p.directory(4), p.sections_end());
                let _ = p.sections().map(|s| s.count());
            }
        }
        // a count of sections that the bytes lack, and a table offset past everything
        let mut e = d.clone();
        e[0x86..0x88].copy_from_slice(&0xffffu16.to_le_bytes());
        let p = PeImage::parse(&e).unwrap();
        assert!(p.sections().is_none() && p.sections_end().is_none());
        let mut e = d.clone();
        e[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(PeImage::parse(&e).is_none());
        for b in 0..0x100 {
            let mut e = d.clone();
            e[0x80 + b] = 0xff;
            if let Some(p) = PeImage::parse(&e) {
                let _ = (p.directory(4), p.sections_end(), p.section_table_offset());
            }
        }
    }

    #[test]
    fn rejects_what_is_no_pe() {
        let mut d = sample(true, 0);
        d[0x98] = 0;
        assert!(PeImage::parse(&d).is_none());
        assert!(PeImage::parse(b"MZ").is_none());
        assert!(PeImage::parse(b"").is_none());
    }
}
