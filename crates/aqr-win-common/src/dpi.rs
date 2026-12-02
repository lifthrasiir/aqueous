//! The DPI of a window and the metrics at it, by the functions of Windows 10 1607 on where the
//! system has them (looked up as it runs, so that the programs start on Windows 7 too), else the
//! system's DPI (Windows 7 and 8 scale every window by it, the manifest's per-monitor awareness
//! notwithstanding before 8.1).

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::sys::{self, P, Rect};

type GetDpiForWindow = unsafe extern "system" fn(P) -> u32;
type SystemParametersInfoForDpi = unsafe extern "system" fn(u32, u32, *mut c_void, u32, u32) -> i32;
type AdjustWindowRectExForDpi = unsafe extern "system" fn(*mut Rect, u32, i32, u32, u32) -> i32;

struct Functions {
    dpi_for_window: Option<GetDpiForWindow>,
    parameters_for_dpi: Option<SystemParametersInfoForDpi>,
    adjust_for_dpi: Option<AdjustWindowRectExForDpi>,
}

fn functions() -> &'static Functions {
    static F: OnceLock<Functions> = OnceLock::new();
    F.get_or_init(|| {
        // SAFETY: user32.dll, loaded with the program (it imports from it); each function taken as
        // the type of its documented signature
        unsafe {
            let user32 = sys::GetModuleHandleW(crate::wide("user32.dll").as_ptr());
            let f = |name: &[u8]| {
                let p =
                    if user32.is_null() { std::ptr::null_mut() } else { sys::GetProcAddress(user32, name.as_ptr()) };
                (!p.is_null()).then_some(p)
            };
            Functions {
                dpi_for_window: f(b"GetDpiForWindow\0").map(|p| std::mem::transmute::<P, GetDpiForWindow>(p)),
                parameters_for_dpi: f(b"SystemParametersInfoForDpi\0")
                    .map(|p| std::mem::transmute::<P, SystemParametersInfoForDpi>(p)),
                adjust_for_dpi: f(b"AdjustWindowRectExForDpi\0")
                    .map(|p| std::mem::transmute::<P, AdjustWindowRectExForDpi>(p)),
            }
        }
    })
}

/// The DPI of window `h` (at least 96).
pub fn for_window(h: *mut c_void) -> u32 {
    let dpi = match functions().dpi_for_window {
        // SAFETY: a window handle
        Some(f) => unsafe { f(h) },
        // SAFETY: the screen's DC, released
        None => unsafe {
            let dc = sys::GetDC(std::ptr::null_mut());
            let d = sys::GetDeviceCaps(dc, sys::LOGPIXELSY);
            sys::ReleaseDC(std::ptr::null_mut(), dc);
            d.max(0) as u32
        },
    };
    dpi.max(96)
}

/// `SystemParametersInfoW` at `dpi` (where the system scales only by its own DPI, at that):
/// whether it succeeded.
///
/// # Safety
///
/// As `SystemParametersInfoW`: `param` is what `action` wants, of `size` bytes.
pub unsafe fn parameters(action: u32, size: u32, param: *mut c_void, dpi: u32) -> bool {
    // SAFETY: as the caller says
    unsafe {
        match functions().parameters_for_dpi {
            Some(f) => f(action, size, param, 0, dpi) != 0,
            None => sys::SystemParametersInfoW(action, size, param, 0) != 0,
        }
    }
}

/// The outer size of a window of no menu, of `style` and `ex_style`, whose client area is
/// `width` by `height` at `dpi` (where the system scales only by its own DPI, at that).
pub fn outer(width: i32, height: i32, style: u32, ex_style: u32, dpi: u32) -> (i32, i32) {
    let mut r = Rect { left: 0, top: 0, right: width, bottom: height };
    // SAFETY: a rectangle of ours
    unsafe {
        match functions().adjust_for_dpi {
            Some(f) => f(&mut r, style, 0, ex_style, dpi),
            None => sys::AdjustWindowRectEx(&mut r, style, 0, ex_style),
        };
    }
    (r.right - r.left, r.bottom - r.top)
}

#[cfg(test)]
mod tests {
    #[test]
    fn metrics() {
        // (no window: the system's, or the primary monitor's)
        assert!(super::for_window(std::ptr::null_mut()) >= 96);
        // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU: a frame and a caption around
        let (w, h) = super::outer(100, 50, 0x00C8_0000, 0, 96);
        assert!(w > 100 && h > 50 + 10, "{w}x{h}");
    }
}
