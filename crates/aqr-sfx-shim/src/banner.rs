//! The banner above the dialogs' prompt and license (the settings' `ui.banner`): its image
//! decoded by WIC (PNG, BMP, JPEG, GIF: Windows 7 on), scaled from 96 DPI to the window's,
//! and made a bitmap over the dialog's colour.

use core::ffi::c_void;

use aqr_win_common::com::{Held, P, apartment, ok, slot};

/// The DPI of window `h` ([`aqr_win_common::dpi::for_window`]).
pub fn dpi(h: P) -> u32 {
    aqr_win_common::dpi::for_window(h)
}

/// Image `data` as a bitmap of 24 bits at `dpi` (its size taken as of 96 DPI), what it leaves
/// transparent of colour `background` (a `COLORREF`); with its width and height. `None` where
/// WIC does not decode it.
pub fn bitmap(data: &[u8], dpi: u32, background: u32) -> Option<(P, i32, i32)> {
    if u32::try_from(data.len()).is_err() {
        return None;
    }
    // (each interface made held, released once, after those made of it)
    apartment(|held| {
        // SAFETY: of the interfaces held
        unsafe { decode(data, dpi, background, held) }
    })
}

type Make = unsafe extern "system" fn(P, *mut P) -> i32;

/// [`bitmap`]'s work, the interfaces it makes held in `held`.
unsafe fn decode(data: &[u8], dpi: u32, background: u32, held: &mut Held) -> Option<(P, i32, i32)> {
    let null = std::ptr::null_mut();
    // SAFETY: the interfaces' methods at the slots of their documented vtables (wincodec.h)
    unsafe {
        let f = held.create(&sys::CLSID_WIC_IMAGING_FACTORY1, &sys::IID_WIC_IMAGING_FACTORY)?;
        // IWICImagingFactory::CreateStream, IWICStream::InitializeFromMemory
        let mut s = null;
        ok(slot::<Make>(f, 14)(f, &mut s))?;
        held.hold(s);
        type FromMemory = unsafe extern "system" fn(P, *const u8, u32) -> i32;
        ok(slot::<FromMemory>(s, 16)(s, data.as_ptr(), data.len() as u32))?;
        // CreateDecoderFromStream (no vendor, metadata on demand), its first frame, its size
        let mut d = null;
        type FromStream = unsafe extern "system" fn(P, P, *const c_void, u32, *mut P) -> i32;
        ok(slot::<FromStream>(f, 4)(f, s, std::ptr::null(), 0, &mut d))?;
        held.hold(d);
        let mut frame = null;
        ok(slot::<unsafe extern "system" fn(P, u32, *mut P) -> i32>(d, 13)(d, 0, &mut frame))?;
        held.hold(frame);
        let (mut w, mut h) = (0u32, 0u32);
        ok(slot::<unsafe extern "system" fn(P, *mut u32, *mut u32) -> i32>(frame, 3)(frame, &mut w, &mut h))?;
        let scaled = |n: u32| ((n as u64 * dpi as u64 + 48) / 96).max(1);
        let (tw, th) = (scaled(w), scaled(h));
        if tw * th > 1 << 24 {
            return None;
        }
        let (tw, th) = (tw as u32, th as u32);
        // CreateFormatConverter: premultiplied BGRA (no dither, no palette), then
        // CreateBitmapScaler (Fant) where the DPI is not 96
        let mut c = null;
        ok(slot::<Make>(f, 10)(f, &mut c))?;
        held.hold(c);
        type Convert = unsafe extern "system" fn(P, P, *const sys::Guid, u32, P, f64, u32) -> i32;
        ok(slot::<Convert>(c, 8)(c, frame, &sys::GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA, 0, null, 0.0, 0))?;
        let mut source = c;
        if (tw, th) != (w, h) {
            let mut sc = null;
            ok(slot::<Make>(f, 11)(f, &mut sc))?;
            held.hold(sc);
            ok(slot::<unsafe extern "system" fn(P, P, u32, u32, u32) -> i32>(sc, 8)(sc, c, tw, th, 3))?;
            source = sc;
        }
        let (tw, th) = (tw as usize, th as usize);
        let mut px = vec![0u8; tw * th * 4];
        type Copy = unsafe extern "system" fn(P, *const c_void, u32, u32, *mut u8) -> i32;
        ok(slot::<Copy>(source, 7)(source, std::ptr::null(), tw as u32 * 4, px.len() as u32, px.as_mut_ptr()))?;

        // over the background, as rows of 24 bits (top down; a bitmap of 32 the static control
        // of common controls 6 copies)
        let stride = (tw * 3 + 3) & !3;
        let info = sys::BitmapInfoHeader {
            size: 40,
            width: tw as i32,
            height: -(th as i32),
            planes: 1,
            bits: 24,
            compression: 0,
            size_image: 0,
            x_pels: 0,
            y_pels: 0,
            used: 0,
            important: 0,
        };
        let mut bits: *mut u8 = std::ptr::null_mut();
        let bmp = sys::CreateDIBSection(null, &info, 0, &mut bits, null, 0);
        if bmp.is_null() || bits.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts_mut(bits, stride * th);
        let bg = [(background >> 16) as u8 as u32, (background >> 8) as u8 as u32, background as u8 as u32];
        for y in 0..th {
            for x in 0..tw {
                let p = &px[(y * tw + x) * 4..][..4];
                let left = 255 - p[3] as u32;
                for k in 0..3 {
                    out[y * stride + x * 3 + k] = (p[k] as u32 + (bg[k] * left + 127) / 255).min(255) as u8;
                }
            }
        }
        Some((bmp, tw as i32, th as i32))
    }
}

/// Frees a bitmap of [`bitmap`].
pub fn free(b: P) {
    // SAFETY: a bitmap made here, selected nowhere
    unsafe { sys::DeleteObject(b) };
}

mod sys {
    use super::P;

    pub use aqr_win_common::com::Guid;

    pub const CLSID_WIC_IMAGING_FACTORY1: Guid = Guid::from_u128(0xcacaf262_9370_4615_a13b_9f5539da4c0a);
    pub const IID_WIC_IMAGING_FACTORY: Guid = Guid::from_u128(0xec5ec8a9_c395_4314_9c77_54d7a935ff70);
    pub const GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA: Guid = Guid::from_u128(0x6fddc324_4e03_4bfe_b185_3d77768dc910);

    #[repr(C)]
    pub struct BitmapInfoHeader {
        pub size: u32,
        pub width: i32,
        pub height: i32,
        pub planes: u16,
        pub bits: u16,
        pub compression: u32,
        pub size_image: u32,
        pub x_pels: i32,
        pub y_pels: i32,
        pub used: u32,
        pub important: u32,
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        pub fn CreateDIBSection(
            dc: P,
            info: *const BitmapInfoHeader,
            usage: u32,
            bits: *mut *mut u8,
            section: P,
            offset: u32,
        ) -> P;
        pub fn DeleteObject(o: P) -> i32;
    }
}
