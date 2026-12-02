//! What the COM classes of this program ([`crate::serve`], [`crate::drop`]) share, of
//! `windows-sys` (vtables made by hand): the interfaces' IIDs, their comparison and the class
//! object.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_POINTER, S_OK};
use windows_sys::core::{GUID, HRESULT};

pub const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
pub const IID_ICLASSFACTORY: GUID = GUID::from_u128(0x00000001_0000_0000_c000_000000000046);

/// Whether `a` and `b` are the same GUID.
pub fn same(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// An object made by a class: its interface `iid` (of COM's pointer, valid for the call) into
/// `*out` (not null), with a reference of its own; `E_NOINTERFACE` where it has none.
pub type Make = unsafe fn(iid: *const GUID, out: *mut *mut c_void) -> HRESULT;

/// A class object (`IClassFactory`), of the process (never freed: its last reference COM's own,
/// let go of as the class is revoked): its objects made by `make`, of no aggregation, and
/// `LockServer` told to `lock` (`true`: locked).
#[repr(C)]
pub struct Factory {
    vtbl: &'static FactoryVtbl,
    refs: AtomicU32,
    make: Make,
    lock: fn(bool),
}

impl Factory {
    /// A class object of `make` and `lock`, as COM takes it (for `CoRegisterClassObject`).
    pub fn leaked(make: Make, lock: fn(bool)) -> *mut c_void {
        Box::into_raw(Box::new(Factory { vtbl: &FACTORY_VTBL, refs: AtomicU32::new(1), make, lock })).cast()
    }
}

#[repr(C)]
struct FactoryVtbl {
    query_interface: unsafe extern "system" fn(*mut Factory, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Factory) -> u32,
    release: unsafe extern "system" fn(*mut Factory) -> u32,
    create_instance: unsafe extern "system" fn(*mut Factory, *mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    lock_server: unsafe extern "system" fn(*mut Factory, i32) -> HRESULT,
}

static FACTORY_VTBL: FactoryVtbl = FactoryVtbl {
    query_interface: factory_qi,
    add_ref: factory_add_ref,
    release: factory_release,
    create_instance,
    lock_server,
};

unsafe extern "system" fn factory_qi(this: *mut Factory, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM's pointers, valid for the call
    unsafe {
        if same(&*iid, &IID_IUNKNOWN) || same(&*iid, &IID_ICLASSFACTORY) {
            factory_add_ref(this);
            *out = this.cast();
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn factory_add_ref(this: *mut Factory) -> u32 {
    // SAFETY: the class object, alive as long as the process
    unsafe { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "system" fn factory_release(this: *mut Factory) -> u32 {
    // (never freed: the one of the process)
    // SAFETY: the class object, alive as long as the process
    unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1) }
}

unsafe extern "system" fn create_instance(
    this: *mut Factory,
    outer: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM's pointers, valid for the call; the class object alive as long as the process
    unsafe {
        *out = std::ptr::null_mut();
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        ((*this).make)(iid, out)
    }
}

unsafe extern "system" fn lock_server(this: *mut Factory, lock: i32) -> HRESULT {
    // SAFETY: the class object, alive as long as the process
    unsafe { ((*this).lock)(lock != 0) };
    S_OK
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    static OBJECT: u8 = 0;
    static LOCKED: AtomicBool = AtomicBool::new(false);

    /// An object of IUnknown alone (a static of no references).
    unsafe fn make(iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        // SAFETY: the factory's pointers
        unsafe {
            if !same(&*iid, &IID_IUNKNOWN) {
                return E_NOINTERFACE;
            }
            *out = &OBJECT as *const u8 as *mut c_void;
        }
        S_OK
    }

    /// The class object as COM calls it, through its vtable.
    #[test]
    fn factory() {
        let f = Factory::leaked(make, |l| LOCKED.store(l, Ordering::Release)) as *mut Factory;
        // SAFETY: the class object made above, never freed; places of ours
        unsafe {
            let v = (*f).vtbl;
            let mut o: *mut c_void = std::ptr::null_mut();
            assert_eq!((v.query_interface)(f, &IID_ICLASSFACTORY, &mut o), S_OK);
            assert_eq!(o, f.cast());
            assert_eq!((v.query_interface)(f, &GUID::from_u128(1), &mut o), E_NOINTERFACE);
            assert!(o.is_null());
            assert_eq!((v.release)(f), 1);
            assert_eq!((v.create_instance)(f, std::ptr::null_mut(), &IID_IUNKNOWN, &mut o), S_OK);
            assert_eq!(o, &OBJECT as *const u8 as *mut c_void);
            assert_eq!((v.create_instance)(f, std::ptr::null_mut(), &IID_ICLASSFACTORY, &mut o), E_NOINTERFACE);
            assert_eq!((v.create_instance)(f, f.cast(), &IID_IUNKNOWN, &mut o), CLASS_E_NOAGGREGATION);
            assert!(o.is_null());
            assert_eq!((v.create_instance)(f, std::ptr::null_mut(), &IID_IUNKNOWN, std::ptr::null_mut()), E_POINTER);
            assert_eq!((v.lock_server)(f, 1), S_OK);
            assert!(LOCKED.load(Ordering::Acquire));
            assert_eq!((v.lock_server)(f, 0), S_OK);
            assert!(!LOCKED.load(Ordering::Acquire));
        }
    }
}
