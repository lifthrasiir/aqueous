//! COM's objects as the programs call them here: by the slots of their documented vtables, in an
//! apartment of the thread made for the work ([`apartment`]), each object made held and released
//! once after it ([`Held`]).

use core::ffi::c_void;

use crate::sys;

/// A COM object (an interface's pointer).
pub type P = *mut c_void;

/// A GUID, as COM takes it.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

impl Guid {
    /// The GUID written as one number (`0x01234567_89ab_cdef_0123_456789abcdef`).
    pub const fn from_u128(n: u128) -> Guid {
        Guid((n >> 96) as u32, (n >> 80) as u16, (n >> 64) as u16, (n as u64).to_be_bytes())
    }
}

/// Method `i` of the vtable of COM object `o`, as `F`.
///
/// # Safety
///
/// `o` is a live COM object whose vtable has, at `i`, a function of type `F`.
pub unsafe fn slot<F: Copy>(o: P, i: usize) -> F {
    // SAFETY: as the caller says
    unsafe { std::mem::transmute_copy(&*(*(o as *const *const P)).add(i)) }
}

/// `Some` where `hr` tells a success.
pub fn ok(hr: i32) -> Option<()> {
    (hr >= 0).then_some(())
}

/// The objects made for a work, released once it is done (the last made first).
#[derive(Default)]
pub struct Held(Vec<P>);

impl Held {
    /// Holds `o` (a reference of the work's own), not null.
    pub fn hold(&mut self, o: P) -> P {
        if !o.is_null() {
            self.0.push(o);
        }
        o
    }

    /// Makes an object of class `clsid` (of this process: `CLSCTX_INPROC_SERVER`), its
    /// interface `iid`, held.
    pub fn create(&mut self, clsid: &Guid, iid: &Guid) -> Option<P> {
        let mut o = std::ptr::null_mut();
        // SAFETY: the GUIDs and a place for the object
        ok(unsafe { sys::CoCreateInstance(clsid, std::ptr::null_mut(), 0x1, iid, &mut o) })?;
        Some(self.hold(o))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for &o in self.0.iter().rev() {
            // SAFETY: the objects held, each of a reference of its own (IUnknown's Release, 2)
            unsafe { slot::<unsafe extern "system" fn(P) -> u32>(o, 2)(o) };
        }
    }
}

/// Runs `work` in COM of this thread (apartment-threaded, as the shell's objects want;
/// initialised here, and uninitialised after where it was), what it holds released before.
pub fn apartment<T>(work: impl FnOnce(&mut Held) -> T) -> T {
    // SAFETY: COM of this thread, uninitialised as many times as it was initialised here
    let init = unsafe { sys::CoInitializeEx(std::ptr::null_mut(), 0x2) };
    let r = {
        let mut held = Held::default();
        work(&mut held)
    };
    if init >= 0 {
        // SAFETY: initialised above
        unsafe { sys::CoUninitialize() };
    }
    r
}

/// The text of `p`, a string of COM's memory (ending in NUL), which is freed.
///
/// # Safety
///
/// `p` is a string of `CoTaskMemAlloc` ending in NUL, used no more.
pub unsafe fn taken(p: *mut u16) -> std::ffi::OsString {
    // SAFETY: as the caller says
    unsafe {
        let s = crate::of_wide(p);
        sys::CoTaskMemFree(p.cast());
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids() {
        let g = Guid::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
        assert_eq!(g, Guid(0xdc1c_5a9c, 0xe88a, 0x4dde, [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7]));
    }
}
