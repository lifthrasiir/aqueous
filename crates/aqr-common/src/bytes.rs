//! Byte slices compared: natively the slices' `==` (the C library's `memcmp`, in SIMD); in
//! WebAssembly 16 bytes at a time in SIMD128, where `==` would be compiler-builtins' `memcmp`, a
//! byte at a time (the modules are not built for SIMD). Also the fixed-width integers of the
//! formats' fields ([`le32`], [`try_le32`], ...).

macro_rules! fixed {
    ($($name:ident, $try:ident, $ty:ty, $from:ident;)*) => {$(
        /// The integer at `b[p..]`; panics where `b` is too short (for the decoders' own streams, and
        /// the callers that have checked their structures' sizes).
        #[inline]
        pub fn $name(b: &[u8], p: usize) -> $ty {
            <$ty>::$from(b[p..p + size_of::<$ty>()].try_into().unwrap())
        }

        /// The integer at `b[p..]`, or `None` where `b` is too short (for the parsers of the files
        /// to be recompressed, which are not trusted).
        #[inline]
        pub fn $try(b: &[u8], p: usize) -> Option<$ty> {
            Some(<$ty>::$from(*b.get(p..)?.first_chunk()?))
        }
    )*};
}

fixed! {
    le16, try_le16, u16, from_le_bytes;
    le32, try_le32, u32, from_le_bytes;
    le64, try_le64, u64, from_le_bytes;
    be16, try_be16, u16, from_be_bytes;
    be32, try_be32, u32, from_be_bytes;
    be64, try_be64, u64, from_be_bytes;
}

/// Whether `a` and `b` are the same bytes.
#[cfg(not(target_family = "wasm"))]
#[inline]
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a == b
}

/// Whether `a` and `b` are the same bytes.
#[cfg(target_family = "wasm")]
#[inline(never)]
#[target_feature(enable = "simd128")]
pub fn same(a: &[u8], b: &[u8]) -> bool {
    use core::arch::wasm32::*;
    if a.len() != b.len() {
        return false;
    }
    let (ac, at) = a.as_chunks::<64>();
    let (bc, bt) = b.as_chunks::<64>();
    for (p, q) in ac.iter().zip(bc) {
        // SAFETY: the loads are within the chunks of 64 bytes.
        let d = unsafe {
            let (p, q) = (p.as_ptr() as *const v128, q.as_ptr() as *const v128);
            let x = |k: usize| v128_xor(v128_load(p.add(k)), v128_load(q.add(k)));
            v128_or(v128_or(x(0), x(1)), v128_or(x(2), x(3)))
        };
        if v128_any_true(d) {
            return false;
        }
    }
    let (ac, at) = at.as_chunks::<16>();
    let (bc, bt) = bt.as_chunks::<16>();
    for (p, q) in ac.iter().zip(bc) {
        // SAFETY: the loads are of the chunks of 16 bytes.
        let d = unsafe { v128_xor(v128_load(p.as_ptr() as *const v128), v128_load(q.as_ptr() as *const v128)) };
        if v128_any_true(d) {
            return false;
        }
    }
    at.iter().zip(bt).all(|(x, y)| x == y)
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_bytes() {
        let a: Vec<u8> = (0..301u32).map(|i| (i * 7) as u8).collect();
        for n in [0, 1, 15, 16, 17, 63, 64, 65, 130, 300] {
            assert!(super::same(&a[..n], &a[..n]));
            for k in 0..n {
                let mut b = a[..n].to_vec();
                b[k] ^= 0x40;
                assert!(!super::same(&a[..n], &b), "{n} at {k}");
            }
            assert!(!super::same(&a[..n], &a[..n + 1]));
        }
    }
}

#[cfg(test)]
mod fixed_tests {
    use super::*;

    #[test]
    fn fixed_width_readers() {
        let d = [9, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!((le16(&d, 1), be16(&d, 1)), (0x0201, 0x0102));
        assert_eq!((le32(&d, 1), be32(&d, 1)), (0x0403_0201, 0x0102_0304));
        assert_eq!((le64(&d, 1), be64(&d, 1)), (0x0807_0605_0403_0201, 0x0102_0304_0506_0708));
        assert_eq!(try_le32(&d, 5), Some(0x0807_0605));
        assert_eq!(try_be16(&d, 8), None);
        assert_eq!(try_le64(&d, 2), None);
        assert_eq!(try_be32(&d, usize::MAX), None);
    }

    #[test]
    #[should_panic]
    fn panicking_reader_past_the_end() {
        le32(&[1, 2, 3], 0);
    }
}
