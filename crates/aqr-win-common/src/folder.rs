//! A folder picked by the user in the shell's `IFileOpenDialog` of folders (Vista on).

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use crate::com::{Guid, P, apartment, ok, slot, taken};
use crate::{sys, wide};

const CLSID_FILE_OPEN_DIALOG: Guid = Guid::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_FILE_OPEN_DIALOG: Guid = Guid::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const IID_SHELL_ITEM: Guid = Guid::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);

/// `FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM`.
const OPTIONS: u32 = 0x20 | 0x40;

/// `SIGDN_FILESYSPATH`.
const FILE_SYSTEM_PATH: u32 = 0x8005_8000;

/// A folder picked by the user in a dialog owned by window `owner` (or none), opened at `start`
/// (or the nearest folder there above it), titled `title` and of an OK button `button` where
/// they are given (else the system's); `None` where none was (cancelled, or the dialog not made).
pub fn pick(owner: *mut c_void, start: Option<&Path>, title: Option<&str>, button: Option<&str>) -> Option<PathBuf> {
    let mut at = start.map(Path::to_path_buf).unwrap_or_default();
    while !at.as_os_str().is_empty() && !at.is_dir() {
        if !at.pop() {
            break;
        }
    }
    apartment(|held| {
        // SAFETY: the interfaces' methods at the slots of their documented vtables
        // (ShObjIdl_core.h: IModalWindow's Show 3; IFileDialog's SetOptions 9, GetOptions 10,
        // SetFolder 12, SetTitle 17, SetOkButtonLabel 18, GetResult 20; IShellItem's
        // GetDisplayName 5), the objects held
        unsafe {
            let d = held.create(&CLSID_FILE_OPEN_DIALOG, &IID_FILE_OPEN_DIALOG)?;
            let mut o = 0u32;
            ok(slot::<unsafe extern "system" fn(P, *mut u32) -> i32>(d, 10)(d, &mut o))?;
            ok(slot::<unsafe extern "system" fn(P, u32) -> i32>(d, 9)(d, o | OPTIONS))?;
            if at.is_dir() {
                let mut item = std::ptr::null_mut();
                let hr = sys::SHCreateItemFromParsingName(
                    wide(&at).as_ptr(),
                    std::ptr::null_mut(),
                    &IID_SHELL_ITEM,
                    &mut item,
                );
                if hr >= 0 {
                    slot::<unsafe extern "system" fn(P, P) -> i32>(d, 12)(d, held.hold(item));
                }
            }
            for (i, text) in [(17, title), (18, button)] {
                if let Some(t) = text {
                    slot::<unsafe extern "system" fn(P, *const u16) -> i32>(d, i)(d, wide(t).as_ptr());
                }
            }
            // (failing where it is cancelled)
            ok(slot::<unsafe extern "system" fn(P, P) -> i32>(d, 3)(d, owner))?;
            let mut item = std::ptr::null_mut();
            ok(slot::<unsafe extern "system" fn(P, *mut P) -> i32>(d, 20)(d, &mut item))?;
            let item = held.hold(item);
            let mut name: *mut u16 = std::ptr::null_mut();
            type Name = unsafe extern "system" fn(P, u32, *mut *mut u16) -> i32;
            ok(slot::<Name>(item, 5)(item, FILE_SYSTEM_PATH, &mut name))?;
            Some(taken(name).into())
        }
    })
}
