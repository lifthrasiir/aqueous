//! What the Windows programs share of the system: COM's objects called by their vtables
//! ([`com`]), a folder picked in the shell's dialog ([`folder`]), the DPI of a window and the
//! metrics at it ([`dpi`]), WinFsp found ([`winfsp_dir`]), the file system of a volume
//! ([`file_system`]) and the event that ends the servers of aqr-win ([`SERVE_QUIT`]).
//!
//! Of no dependency: the self-extracting stub (aqr-sfx-shim) takes it, and does not take
//! `windows-sys`. What it calls of Windows it declares itself ([`sys`]); handles are pointers
//! (`*mut c_void`, as `windows-sys` has them), strings Rust's. Empty elsewhere than Windows.
#![cfg(windows)]
// (the windows given are handles, passed to the system, not pointers read here)
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};

pub mod com;
pub mod dpi;
pub mod folder;
mod sys;

/// The name of the event that has every server of aqr-win (`aqr-win --serve`) of the session end
/// at once: set by aqr-win's `install` (its `serve::quit_all`) and by the installer
/// (aqr-win-install) before files are replaced.
pub const SERVE_QUIT: &str = r"Local\Aqueous.Serve.Quit";

/// `s` as a string ending in NUL.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// The text of `p`, a string ending in NUL.
///
/// # Safety
///
/// `p` is a string ending in NUL, readable to its end.
pub unsafe fn of_wide(p: *const u16) -> OsString {
    // SAFETY: as the caller says
    unsafe {
        let n = (0..).take_while(|&i| *p.add(i) != 0).count();
        OsString::from_wide(std::slice::from_raw_parts(p, n))
    }
}

/// WinFsp's installation directory, where it is installed: its installer's `InstallDir` (the
/// 32-bit installer's key, WOW6432Node, on x64; the key itself on ARM64, its installer native).
pub fn winfsp_dir() -> Option<OsString> {
    [r"SOFTWARE\WOW6432Node\WinFsp", r"SOFTWARE\WinFsp"].iter().find_map(|key| {
        let mut buf = [0u16; 1024];
        let mut size = size_of_val(&buf) as u32;
        // SAFETY: names ending in NUL, a buffer of the size told
        let status = unsafe {
            sys::RegGetValueW(
                sys::HKEY_LOCAL_MACHINE,
                wide(key).as_ptr(),
                wide("InstallDir").as_ptr(),
                sys::RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(OsString::from_wide(&buf[..n]))
    })
}

/// The file system of the volume at `root` (`Q:\`), where it tells one.
pub fn file_system(root: &str) -> Option<String> {
    let mut name = [0u16; 64];
    // SAFETY: a root ending in NUL, and a buffer of its length for the name
    let ok = unsafe {
        sys::GetVolumeInformationW(
            wide(root).as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let n = name.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&name[..n]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings() {
        let w = wide("a한");
        assert_eq!(w, [0x61, 0xd55c, 0]);
        // SAFETY: a string ending in NUL
        assert_eq!(unsafe { of_wide(w.as_ptr()) }, "a한");
    }

    #[test]
    fn volumes() {
        let windows = std::env::var("SystemDrive").unwrap_or("C:".into());
        assert!(file_system(&format!(r"{windows}\")).is_some_and(|f| !f.is_empty()));
        assert_eq!(file_system(r"\\?\no such volume\"), None);
        // (installed or not: nothing else to tell here)
        _ = winfsp_dir();
    }
}
