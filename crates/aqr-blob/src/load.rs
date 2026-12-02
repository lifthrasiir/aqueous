//! Blobs placed in memory at run time (Windows x86-64): as `aqr-ld merge` places them in a stub,
//! but into memory allocated for them, by the program that carries them as data. Each blob's
//! relocations are applied for where it lands, its imports from the other blobs of the set
//! written as their addresses, its imports from the C runtime bound to this program's own
//! ([`crate::is_crt`]), those from system libraries bound (`LoadLibraryExA` of
//! System32 alone, so that a library of the same name beside the program, as a self-extracting
//! archive's in a folder of downloads, is not the one taken; `GetProcAddress`), its exception table registered for the unwinder, and its image for its
//! panics ([`crate::register_image`]), and its pages protected as its sections are (code not
//! writable, data not executable). No DllMain or TLS callback runs, as none does in a merge.
//! What is placed stays for the life of the process.

use core::ffi::c_void;

use aqr_pe::{IMPORT_BY_ORDINAL, MappedImage};

use crate::{Blob, Result, SCN_EXECUTE, SCN_WRITE, u64_at};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, addr: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn LoadLibraryExA(name: *const u8, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetSystemDirectoryA(buffer: *mut u8, size: u32) -> u32;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn RtlAddFunctionTable(table: *const c_void, count: u32, base: u64) -> i32;
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

/// The system library `name` (NUL-terminated), from System32 alone. Windows 7 without KB2533623
/// knows no `LOAD_LIBRARY_SEARCH_SYSTEM32` (ERROR_INVALID_PARAMETER): there the library is loaded
/// by its full path in the system directory.
fn load_system_library(name: &[u8]) -> *mut c_void {
    // SAFETY: a NUL-terminated name
    let h = unsafe { LoadLibraryExA(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if !h.is_null() || std::io::Error::last_os_error().raw_os_error() != Some(87) {
        return h;
    }
    let mut dir = [0u8; 260];
    // SAFETY: the buffer and its size
    let n = unsafe { GetSystemDirectoryA(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    if n == 0 || n >= dir.len() {
        return h;
    }
    let mut path = dir[..n].to_vec();
    path.push(b'\\');
    path.extend_from_slice(name);
    // SAFETY: a NUL-terminated path
    unsafe { LoadLibraryExA(path.as_ptr(), std::ptr::null_mut(), 0) }
}

/// A blob placed: its name as a library, and the address of its RVA 0 (an RVA `x` of it is at
/// `base + x`), with its entries' RVAs.
#[derive(Debug, Clone)]
pub struct Placed {
    pub name: String,
    pub base: usize,
    pub apply_rva: u32,
    pub info_rva: u32,
}

impl Placed {
    /// The address of RVA `rva` of the blob (0 for RVA 0: an entry it has not).
    pub fn at(&self, rva: u32) -> usize {
        if rva == 0 { 0 } else { self.base + rva as usize }
    }
}

/// The blobs of a set placed in memory, in the order given.
#[derive(Debug)]
pub struct Image {
    pub blobs: Vec<Placed>,
}

/// Places the blobs of `set` (each its bytes, [`Blob::to_bytes`]) in memory, the imports between
/// them bound by their names as libraries.
pub fn load(set: &[&[u8]]) -> Result<Image> {
    let blobs = set.iter().map(|b| Blob::from_bytes(b)).collect::<Result<Vec<_>>>()?;
    // each at a page of its own, in one allocation
    let page = 0x1000usize;
    let mut offsets = Vec::with_capacity(blobs.len());
    let mut total = 0usize;
    for b in &blobs {
        offsets.push(total);
        total += b.image.len().div_ceil(page) * page;
    }
    // SAFETY: a fresh allocation, written only here before it runs
    let mem = unsafe { VirtualAlloc(std::ptr::null_mut(), total.max(page), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    if mem.is_null() {
        return Err(format!("{} bytes for blobs not allocated: {}", total, std::io::Error::last_os_error()));
    }
    let region = unsafe { std::slice::from_raw_parts_mut(mem as *mut u8, total) };
    // (where RVA 0 of each lands)
    let bases: Vec<usize> = blobs.iter().zip(&offsets).map(|(b, &o)| mem as usize + o - b.first as usize).collect();
    for ((b, &o), &base) in blobs.iter().zip(&offsets).zip(&bases) {
        let img = &mut region[o..o + b.image.len()];
        img.copy_from_slice(&b.image);
        let at = |rva: u32| (rva - b.first) as usize;
        // rebased: an absolute address in it (image_base + x) becomes base + x
        let delta = (base as u64).wrapping_sub(b.image_base);
        for &loc in &b.relocs {
            let v = u64_at(img, at(loc)).wrapping_add(delta);
            img[at(loc)..at(loc) + 8].copy_from_slice(&v.to_le_bytes());
        }
        // the imports from the others of the set
        for bind in &b.binds {
            let j = blobs.iter().position(|o| !o.name.is_empty() && o.name == bind.lib);
            let j = j.ok_or_else(|| format!("{}: {} is not loaded, which it imports from", b.name, bind.lib))?;
            let v = (bases[j] + bind.rva as usize) as u64;
            img[at(bind.slot)..at(bind.slot) + 8].copy_from_slice(&v.to_le_bytes());
        }
        // the imports from the C runtime: this program's own functions (crate::CRT_TABLE)
        #[cfg(target_env = "msvc")]
        for (slot, i) in crate::take_crt(img, b.first, b.import_dir_rva).map_err(|e| format!("{}: {e}", b.name))? {
            let v = crate::CRT_TABLE.functions[i] as usize as u64;
            img[at(slot)..at(slot) + 8].copy_from_slice(&v.to_le_bytes());
        }
        // the imports from system libraries, as the loader binds them
        if b.import_dir_rva != 0 {
            let imports =
                MappedImage::new(img, b.first).imports(b.import_dir_rva).collect::<std::result::Result<Vec<_>, _>>();
            for d in imports.map_err(|e| format!("{}: {e}", b.name))? {
                let image = MappedImage::new(img, b.first);
                let zstr = |rva: u32| -> std::result::Result<Vec<u8>, &'static str> {
                    let mut v = image.cstr(rva)?.to_vec();
                    v.push(0);
                    Ok(v)
                };
                let lib = zstr(d.name).map_err(|e| format!("{}: {e}", b.name))?;
                let h = load_system_library(&lib);
                let shown = || String::from_utf8_lossy(&lib[..lib.len() - 1]).into_owned();
                if h.is_null() {
                    return Err(format!("{}: {} not loaded: {}", b.name, shown(), std::io::Error::last_os_error()));
                }
                let mut names = Vec::new();
                for v in image.thunks(d.lookup()) {
                    let v = v.map_err(|e| format!("{}: {e}", b.name))?;
                    names.push((v, if v & IMPORT_BY_ORDINAL != 0 { Vec::new() } else { zstr(v as u32 + 2)? }));
                }
                for (k, (v, n)) in names.into_iter().enumerate() {
                    let (f, what) = match v & IMPORT_BY_ORDINAL != 0 {
                        // (by ordinal: the ordinal as the name's pointer, as GetProcAddress takes it)
                        true => (
                            unsafe { GetProcAddress(h, (v & 0xffff) as usize as *const u8) },
                            format!("#{}", v & 0xffff),
                        ),
                        false => {
                            let f = unsafe { GetProcAddress(h, n.as_ptr()) };
                            (f, String::from_utf8_lossy(&n[..n.len() - 1]).into_owned())
                        }
                    };
                    if f.is_null() {
                        return Err(format!("{}: {} has no {what}", b.name, shown()));
                    }
                    let slot = at(d.first_thunk) + k * 8;
                    img[slot..slot + 8].copy_from_slice(&(f as u64).to_le_bytes());
                }
            }
        }
    }
    // each page protected as the sections over it are (what is in none read-only); a blob of no
    // sections (of the earlier version) all writable and executable
    let mut runs: Vec<(usize, usize, u32)> = Vec::new();
    for (b, &o) in blobs.iter().zip(&offsets) {
        for p in 0..b.image.len().div_ceil(page) {
            let (lo, hi) = (b.first as usize + p * page, b.first as usize + (p + 1) * page);
            let flags = match b.sections.is_empty() {
                true => SCN_EXECUTE | SCN_WRITE,
                false => (b.sections.iter())
                    .filter(|s| (s.rva as usize) < hi && lo < s.rva as usize + s.len as usize)
                    .fold(0, |f, s| f | s.flags),
            };
            let protect = match (flags & SCN_EXECUTE != 0, flags & SCN_WRITE != 0) {
                (true, true) => PAGE_EXECUTE_READWRITE,
                (true, false) => PAGE_EXECUTE_READ,
                (false, true) => PAGE_READWRITE,
                (false, false) => PAGE_READONLY,
            };
            let at = o + p * page;
            match runs.last_mut() {
                Some((start, len, pr)) if *pr == protect && *start + *len == at => *len += page,
                _ => runs.push((at, page, protect)),
            }
        }
    }
    let mut old = 0;
    // SAFETY: the region allocated above; nothing runs in it until this returns
    unsafe {
        for &(at, len, protect) in &runs {
            if VirtualProtect(mem.add(at), len, protect, &mut old) == 0 {
                return Err(format!("blobs not protected as their sections: {}", std::io::Error::last_os_error()));
            }
        }
        FlushInstructionCache(GetCurrentProcess(), mem, total);
    }
    for ((b, &base), &o) in blobs.iter().zip(&bases).zip(&offsets) {
        crate::register_image(mem as usize + o, b.image.len(), base);
        if b.pdata_count > 0 {
            // SAFETY: the blob's exception table, in the region, of entries over its base
            unsafe { RtlAddFunctionTable((base + b.pdata_rva as usize) as *const c_void, b.pdata_count, base as u64) };
        }
    }
    let blobs = blobs
        .into_iter()
        .zip(bases)
        .map(|(b, base)| Placed { name: b.name, base, apply_rva: b.apply_rva, info_rva: b.info_rva })
        .collect();
    Ok(Image { blobs })
}
