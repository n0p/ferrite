//! Shared by the tests: a deterministic generator (so a failure can be reproduced from its seed) and the way bits
//! are turned into soft ones and flipped.
#![allow(dead_code)]

use um17::{bits, sure, Soft, PAYLOAD_BITS, PAYLOAD_BYTES};

/// xorshift64*: small, deterministic, and good enough to pick bit positions.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }

    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number below `n`, from the high bits: the low ones of a multiply are the weakest part of a generator.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 32) % n as u64) as usize
    }

    /// A byte.
    pub fn byte(&mut self) -> u8 {
        self.next() as u8
    }

    /// Fill a buffer with noise.
    pub fn bytes(&mut self, out: &mut [u8]) {
        for b in out.iter_mut() {
            *b = self.byte();
        }
    }

    /// Flip `n` distinct bits of a payload.
    pub fn flip(&mut self, payload: &mut [u8; PAYLOAD_BYTES], n: usize) {
        let mut chosen = [false; PAYLOAD_BITS];
        let mut k = 0;
        while k < n {
            let i = self.below(PAYLOAD_BITS);
            if !chosen[i] {
                chosen[i] = true;
                let bit = bits::get(payload, i) ^ 1;
                bits::set(payload, i, bit);
                k += 1;
            }
        }
    }
}

/// A payload of hard bits as the demodulator would hand it over at full confidence.
pub fn soft(payload: &[u8; PAYLOAD_BYTES]) -> [Soft; PAYLOAD_BITS] {
    let mut s = [0; PAYLOAD_BITS];
    for i in 0..PAYLOAD_BITS {
        s[i] = sure(bits::get(payload, i));
    }
    s
}

/// The hard bits of a soft payload.
pub fn hard(soft: &[Soft; PAYLOAD_BITS]) -> [u8; PAYLOAD_BYTES] {
    let mut b = [0u8; PAYLOAD_BYTES];
    for i in 0..PAYLOAD_BITS {
        bits::set(&mut b, i, um17::hard(soft[i]));
    }
    b
}
