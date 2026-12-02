//! Strings as COM hands them over, and the paths of the items chosen, as the commands and the
//! folders take them.

use windows::Win32::UI::Shell::{IShellItemArray, SHStrDupW, SIGDN_FILESYSPATH};
use windows::core::{HSTRING, PWSTR};

/// `s` copied into COM's memory (a command's title and the like, which the caller frees).
pub fn dup(s: &str) -> windows::core::Result<PWSTR> {
    // SAFETY: a string of its own, copied into COM's memory
    unsafe { SHStrDupW(&HSTRING::from(s)) }
}

/// The text of `p`, a string of COM's memory, which is freed; `None` where it is not text.
///
/// # Safety
///
/// `p` is a string of `CoTaskMemAlloc` ending in NUL (or null), used no more.
pub unsafe fn taken(p: PWSTR) -> Option<String> {
    // SAFETY: as the caller says
    unsafe {
        let t = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        t
    }
}

/// The paths of the items chosen: an error where one is not of the file system.
pub fn paths(items: &IShellItemArray) -> windows::core::Result<Vec<String>> {
    // SAFETY: the shell's array, read, its names of COM's memory taken
    unsafe {
        let mut out = Vec::new();
        for i in 0..items.GetCount()? {
            let p = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            out.push(taken(p).unwrap_or_default());
        }
        Ok(out)
    }
}
