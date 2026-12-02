//! Adaptive bits of a shift that grows with the bits seen (aqr-ima, aqr-msadpcm), and the
//! sides of a coder that code them: [`arith`](crate::arith)'s own [`Bit`](crate::arith::Bit)
//! learns at a rate of 1/(n + 1.5) instead, which is another model.

use crate::arith::{ArithDecoder, ArithEncoder};

/// An adaptive bit: the probability of a 1 (16 bits) and how many bits it has seen; each bit
/// coded moves the probability a 2^-shift of the way to it, the shift growing with the count
/// ([`SHIFTS`]) so that it learns fast, then steadily. It stays within 1 and 65535.
#[derive(Debug, Clone, Copy)]
pub struct Bit {
    p: u16,
    n: u8,
}

/// The shift of a bit after each count of bits seen (the last for any more).
const SHIFTS: [u8; 16] = [1, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 5, 5, 5, 6];

impl Default for Bit {
    fn default() -> Self {
        Bit { p: 1 << 15, n: 0 }
    }
}

impl Bit {
    #[inline(always)]
    pub fn update(&mut self, b: bool) {
        let (p, sh) = (self.p as i32, SHIFTS[self.n as usize] as u32);
        self.p = if b { p + ((65535 - p) >> sh) } else { p - ((p - 1) >> sh) } as u16;
        self.n += (self.n < 15) as u8;
    }
}

/// Codes decisions: the encoder codes `b` and returns it, the decoder returns what it decodes.
pub trait Coder {
    fn bit(&mut self, k: &mut Bit, b: bool) -> bool;
    /// Whether decoding has run past its record (never encoding).
    fn failed(&self) -> bool {
        false
    }
}

impl Coder for ArithEncoder {
    #[inline(always)]
    fn bit(&mut self, k: &mut Bit, b: bool) -> bool {
        self.encode(b, k.p as u32);
        k.update(b);
        b
    }
}

impl Coder for ArithDecoder<'_> {
    #[inline(always)]
    fn bit(&mut self, k: &mut Bit, _: bool) -> bool {
        let b = self.decode(k.p as u32);
        k.update(b);
        b
    }
    fn failed(&self) -> bool {
        self.overrun()
    }
}
