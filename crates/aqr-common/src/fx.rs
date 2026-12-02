//! A quick hasher for the encoders' tables (aqr-num's `times`, aqr-log): Fx's multiplication,
//! the result mixed. Not in WebAssembly: the modules do not hash.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// A quick hasher of hashes and bytes (Fx's multiplication, the result mixed).
#[derive(Default)]
pub struct Fx(u64);

pub const K: u64 = 0x517c_c1b7_2722_0a95;

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        let h = self.0 ^ (self.0 >> 32);
        (h.wrapping_mul(K) ^ (h >> 29)).wrapping_mul(K)
    }
    fn write(&mut self, b: &[u8]) {
        let (words, r) = b.as_chunks::<8>();
        for w in words {
            self.write_u64(u64::from_le_bytes(*w));
        }
        if !r.is_empty() {
            let mut w = [0u8; 8];
            w[..r.len()].copy_from_slice(r);
            self.write_u64(u64::from_le_bytes(w) ^ (r.len() as u64) << 56);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(K);
    }
}

pub type FxMap<Key, V> = HashMap<Key, V, BuildHasherDefault<Fx>>;
