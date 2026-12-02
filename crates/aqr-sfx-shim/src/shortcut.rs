//! The shortcuts the settings make once the files are written ([`aqr_sfx::config::Shortcut`]):
//! `NAME.lnk` on the desktop or among the programs of the start menu, the user's or all users'
//! (the program run as an administrator), made by the shell's `IShellLinkW` and saved by its
//! `IPersistFile`.

use std::path::{Path, PathBuf};

use aqr_sfx::config::{DEST, Shortcut, ShortcutAt};

/// Makes shortcut `s` to its target under `dest` (the files written there), its name in
/// language `lang`; where it was made.
pub fn make(dest: &Path, s: &Shortcut, lang: &str) -> Result<PathBuf, String> {
    let mut target = dest.to_path_buf();
    s.target.split('/').for_each(|p| target.push(aqr_sfx::sanitized(p.as_bytes())));
    let mut at = folder(s.at, s.all_users)?;
    if let Some(f) = &s.folder {
        f.split('/').for_each(|p| at.push(aqr_sfx::sanitized(p.as_bytes())));
    }
    std::fs::create_dir_all(&at).map_err(|e| format!("{}: {e}", at.display()))?;
    at.push(aqr_sfx::sanitized(format!("{}.lnk", s.name.pick(lang)).as_bytes()));
    let d = dest.display().to_string();
    let args: Vec<String> = s.args.iter().map(|a| a.replace(DEST, &d)).collect();
    let description = s.description.as_ref().map(|t| t.pick(lang).to_string());
    let dir = target.parent().unwrap_or(dest).to_path_buf();
    save(&at, &target, &dir, &args, description.as_deref()).map_err(|e| format!("{}: {e}", at.display()))?;
    Ok(at)
}

/// The folder of shortcuts `at`, all users' where `all`: under `AQR_SFX_SHORTCUTS` where it is
/// set (`desktop`, `start-menu`, `all-users-` before them: for tests), else the system's.
fn folder(at: ShortcutAt, all: bool) -> Result<PathBuf, String> {
    match std::env::var_os("AQR_SFX_SHORTCUTS") {
        Some(d) => {
            let place = if at == ShortcutAt::Desktop { "desktop" } else { "start-menu" };
            Ok(PathBuf::from(d).join(if all { format!("all-users-{place}") } else { place.into() }))
        }
        None => system_folder(at, all),
    }
}

#[cfg(windows)]
fn system_folder(at: ShortcutAt, all: bool) -> Result<PathBuf, String> {
    use std::os::windows::ffi::OsStringExt;
    // CSIDL_DESKTOPDIRECTORY, CSIDL_PROGRAMS; CSIDL_COMMON_DESKTOPDIRECTORY, CSIDL_COMMON_PROGRAMS
    let csidl = match (at, all) {
        (ShortcutAt::Desktop, false) => 0x10,
        (ShortcutAt::StartMenu, false) => 0x02,
        (ShortcutAt::Desktop, true) => 0x19,
        (ShortcutAt::StartMenu, true) => 0x17,
    };
    let mut buf = [0u16; 260];
    // SAFETY: a buffer of MAX_PATH
    let hr = unsafe { sys::SHGetFolderPathW(std::ptr::null_mut(), csidl, std::ptr::null_mut(), 0, buf.as_mut_ptr()) };
    if hr < 0 {
        return Err(format!("the folder of shortcuts not found ({hr:#x})"));
    }
    let n = buf.iter().position(|&w| w == 0).unwrap_or(buf.len());
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

#[cfg(not(windows))]
fn system_folder(_: ShortcutAt, _: bool) -> Result<PathBuf, String> {
    Err("shortcuts are made on Windows alone".into())
}

/// Saves a shortcut at `at` to `target`, of working directory `dir`, `args` and `description`.
#[cfg(windows)]
fn save(at: &Path, target: &Path, dir: &Path, args: &[String], description: Option<&str>) -> Result<(), String> {
    use aqr_win_common::com::{Guid, P, apartment, slot};
    use aqr_win_common::wide;

    const CLSID_SHELL_LINK: Guid = Guid::from_u128(0x00021401_0000_0000_c000_000000000046);
    const IID_SHELL_LINK_W: Guid = Guid::from_u128(0x000214f9_0000_0000_c000_000000000046);
    const IID_PERSIST_FILE: Guid = Guid::from_u128(0x0000010b_0000_0000_c000_000000000046);
    type Set = unsafe extern "system" fn(P, *const u16) -> i32;

    let line: Vec<String> = args.iter().map(|a| crate::run::quote(a)).collect();
    let check = |hr: i32, what: &str| if hr < 0 { Err(format!("{what} ({hr:#x})")) } else { Ok(()) };
    // (each interface made held, released once)
    apartment(|held| {
        let link = held.create(&CLSID_SHELL_LINK, &IID_SHELL_LINK_W).ok_or("no shell link")?;
        // SAFETY: the interfaces' methods at the slots of their documented vtables (ShObjIdl_core.h:
        // IShellLinkW's SetDescription 7, SetWorkingDirectory 9, SetArguments 11, SetPath 20;
        // IUnknown's QueryInterface 0; IPersistFile's Save 6), of strings ending in NUL
        unsafe {
            check(slot::<Set>(link, 20)(link, wide(target).as_ptr()), "its target not set")?;
            check(slot::<Set>(link, 9)(link, wide(dir).as_ptr()), "its directory not set")?;
            check(slot::<Set>(link, 11)(link, wide(line.join(" ")).as_ptr()), "its arguments not set")?;
            if let Some(d) = description {
                check(slot::<Set>(link, 7)(link, wide(d).as_ptr()), "its description not set")?;
            }
            let mut file: P = std::ptr::null_mut();
            type Query = unsafe extern "system" fn(P, *const Guid, *mut P) -> i32;
            check(slot::<Query>(link, 0)(link, &IID_PERSIST_FILE, &mut file), "not saved")?;
            let file = held.hold(file);
            check(
                slot::<unsafe extern "system" fn(P, *const u16, i32) -> i32>(file, 6)(file, wide(at).as_ptr(), 1),
                "not saved",
            )
        }
    })
}

#[cfg(not(windows))]
fn save(_: &Path, _: &Path, _: &Path, _: &[String], _: Option<&str>) -> Result<(), String> {
    Err("shortcuts are made on Windows alone".into())
}

#[cfg(windows)]
mod sys {
    use core::ffi::c_void;

    #[link(name = "shell32")]
    unsafe extern "system" {
        pub fn SHGetFolderPathW(owner: *mut c_void, csidl: i32, token: *mut c_void, flags: u32, path: *mut u16) -> i32;
    }
}
