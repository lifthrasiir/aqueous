//! What this crate calls of Windows, declared as the SDK's headers have it.

use core::ffi::c_void;

use crate::com::Guid;

pub type P = *mut c_void;

pub const HKEY_LOCAL_MACHINE: P = 0x8000_0002_usize as P;
pub const RRF_RT_REG_SZ: u32 = 0x2;
/// `GetDeviceCaps`'s `LOGPIXELSY`.
pub const LOGPIXELSY: i32 = 90;

#[repr(C)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[link(name = "ole32")]
unsafe extern "system" {
    pub fn CoInitializeEx(reserved: P, model: u32) -> i32;
    pub fn CoUninitialize();
    pub fn CoCreateInstance(clsid: *const Guid, outer: P, context: u32, iid: *const Guid, out: *mut P) -> i32;
    pub fn CoTaskMemFree(p: P);
}

#[link(name = "shell32")]
unsafe extern "system" {
    pub fn SHCreateItemFromParsingName(path: *const u16, bind: P, iid: *const Guid, out: *mut P) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    pub fn GetDC(window: P) -> P;
    pub fn ReleaseDC(window: P, dc: P) -> i32;
    pub fn SystemParametersInfoW(action: u32, param: u32, value: P, flags: u32) -> i32;
    pub fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: i32, ex_style: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    pub fn GetDeviceCaps(dc: P, index: i32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GetModuleHandleW(name: *const u16) -> P;
    pub fn GetProcAddress(module: P, name: *const u8) -> P;
    pub fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        name_size: u32,
        serial: *mut u32,
        component: *mut u32,
        flags: *mut u32,
        file_system: *mut u16,
        file_system_size: u32,
    ) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    pub fn RegGetValueW(
        key: P,
        sub_key: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: P,
        size: *mut u32,
    ) -> i32;
}
