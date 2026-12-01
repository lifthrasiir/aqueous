//! What a task reads of the memory of the instance spawning it ([`crate::task::spawn_with`]): the
//! bytes a value takes and those it points to, as regions of the working memory, which are all
//! a task starts from (spec, "Tasks"). The rest of its memory is as instantiation made it: the
//! data segments, and zeros (where the decoder poisons it, `-Z wasm:poison`, 0xCC bytes, so that
//! a value read and not told of is told by the task going wrong).
//!
//! A value tells the bytes it points to ([`Region::indirect`]); its own bytes are told by what
//! holds it, or by [`Regions::of`] for the value given. A type of no pointers tells none
//! ([`Region::FLAT`], [`flat!`](crate::flat)).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// The bytes of a value that a task may read beyond its own.
///
/// # Safety
/// [`Region::indirect`] tells every byte the value points to that a task given it reads (and
/// what those point to, in turn); a type of [`Region::FLAT`] points to nothing. A byte left out
/// reads as 0 (or 0xCC) in the task: its output then differs from what it is natively.
pub unsafe trait Region {
    /// Whether it points to nothing: its regions are its own bytes alone.
    const FLAT: bool = false;

    /// Tells to `r` the bytes it points to.
    fn indirect(&self, r: &mut Regions) {
        let _ = r;
    }
}

/// Ranges of the working memory (start, end), as told.
#[derive(Default)]
pub struct Regions(pub(crate) Vec<(usize, usize)>);

/// Ranges this close are put together: the region records are fewer, a task copies a little more.
#[cfg(any(target_family = "wasm", test))]
const GAP: usize = 256;

impl Regions {
    /// The `len` bytes from `p`.
    pub fn add(&mut self, p: *const u8, len: usize) {
        if len > 0 {
            self.0.push((p as usize, p as usize + len));
        }
    }

    /// The bytes of `v` and those it points to.
    pub fn of<T: Region + ?Sized>(&mut self, v: &T) {
        self.add(v as *const T as *const u8, core::mem::size_of_val(v));
        v.indirect(self);
    }

    /// Sorted, and those overlapping or less than [`GAP`] apart put together.
    #[cfg(any(target_family = "wasm", test))]
    pub(crate) fn merged(mut self) -> Vec<(usize, usize)> {
        // (an insertion sort: the ranges are few, and the standard sort's code is large in a module)
        let v = &mut self.0;
        for i in 1..v.len() {
            let mut j = i;
            while j > 0 && v[j - 1] > v[j] {
                v.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut out: Vec<(usize, usize)> = Vec::with_capacity(self.0.len());
        for (a, b) in self.0 {
            match out.last_mut() {
                Some(last) if a <= last.1.saturating_add(GAP) => last.1 = last.1.max(b),
                _ => out.push((a, b)),
            }
        }
        out
    }
}

/// [`Region`] of types of no pointers: `flat!(A, B, ...)`.
///
/// Every type named is to hold no pointer (nor reference, nor anything that holds one).
#[macro_export]
macro_rules! flat {
    ($($t:ty),* $(,)?) => {
        $(
            // SAFETY: as the caller of the macro makes sure, it points to nothing
            unsafe impl $crate::region::Region for $t {
                const FLAT: bool = true;
            }
        )*
    };
}

flat!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64, bool, char, (), str);

// SAFETY: a reference points to its value (and what that points to)
unsafe impl<T: Region + ?Sized> Region for &T {
    fn indirect(&self, r: &mut Regions) {
        r.of(*self)
    }
}

// SAFETY: as a reference
unsafe impl<T: Region + ?Sized> Region for &mut T {
    fn indirect(&self, r: &mut Regions) {
        r.of(&**self)
    }
}

// SAFETY: the elements' own bytes are the slice's
unsafe impl<T: Region> Region for [T] {
    const FLAT: bool = T::FLAT;

    fn indirect(&self, r: &mut Regions) {
        if !T::FLAT {
            self.iter().for_each(|e| e.indirect(r));
        }
    }
}

// SAFETY: as a slice
unsafe impl<T: Region, const N: usize> Region for [T; N] {
    const FLAT: bool = T::FLAT;

    fn indirect(&self, r: &mut Regions) {
        self[..].indirect(r)
    }
}

// SAFETY: its elements (those of its length: the capacity past it is read by nothing)
unsafe impl<T: Region> Region for Vec<T> {
    fn indirect(&self, r: &mut Regions) {
        r.of(&self[..])
    }
}

// SAFETY: its bytes
unsafe impl Region for String {
    fn indirect(&self, r: &mut Regions) {
        r.of(self.as_str())
    }
}

// SAFETY: its value
unsafe impl<T: Region + ?Sized> Region for Box<T> {
    fn indirect(&self, r: &mut Regions) {
        r.of(&**self)
    }
}

// SAFETY: its value, within its own bytes
unsafe impl<T: Region> Region for Option<T> {
    const FLAT: bool = T::FLAT;

    fn indirect(&self, r: &mut Regions) {
        if let Some(v) = self {
            v.indirect(r)
        }
    }
}

// SAFETY: its fields, within its own bytes
unsafe impl<T: Region> Region for core::ops::Range<T> {
    const FLAT: bool = T::FLAT;

    fn indirect(&self, r: &mut Regions) {
        self.start.indirect(r);
        self.end.indirect(r);
    }
}

macro_rules! tuple {
    ($($t:ident $i:tt),*) => {
        // SAFETY: its fields, within its own bytes
        unsafe impl<$($t: Region),*> Region for ($($t,)*) {
            const FLAT: bool = $($t::FLAT)&&*;

            fn indirect(&self, r: &mut Regions) {
                $(self.$i.indirect(r);)*
            }
        }
    };
}

tuple!(A 0);
tuple!(A 0, B 1);
tuple!(A 0, B 1, C 2);
tuple!(A 0, B 1, C 2, D 3);
tuple!(A 0, B 1, C 2, D 3, E 4);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5);

#[cfg(test)]
mod tests {
    use super::*;

    /// A value's regions: its own bytes, and those it points to (a vector's elements as far as
    /// its length, a box's value, a reference's), but nothing of flat values; ranges close
    /// together merged.
    #[test]
    fn told() {
        let words: Vec<String> = alloc::vec!["ab".into(), "cde".into()];
        let boxed: Box<[u32; 3]> = Box::new([1, 2, 3]);
        let n = 7u64;
        let v = (&words, &boxed, &n, 5u8);
        let mut r = Regions::default();
        r.of(&v);
        let has = |p: *const u8, len: usize| r.0.contains(&(p as usize, p as usize + len));
        assert!(has(&v as *const _ as *const u8, core::mem::size_of_val(&v)));
        assert!(has(&words as *const _ as *const u8, core::mem::size_of_val(&words)));
        assert!(has(words.as_ptr() as *const u8, 2 * core::mem::size_of::<String>()));
        assert!(has(words[0].as_ptr(), 2) && has(words[1].as_ptr(), 3));
        assert!(has(boxed.as_ptr() as *const u8, 12));
        assert!(has(&n as *const u64 as *const u8, 8));
        assert_eq!(r.0.len(), 8);
        let mut r = Regions::default();
        r.add(1000 as *const u8, 10);
        r.add(1010 as *const u8, 5);
        r.add(1200 as *const u8, 4);
        r.add(2000 as *const u8, 1);
        r.add(5 as *const u8, 0);
        assert_eq!(r.merged(), [(1000, 1204), (2000, 2001)]);
    }
}
