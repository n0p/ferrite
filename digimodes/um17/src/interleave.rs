//! The interleaver between the coder and the frame: a quadratic permutation polynomial over the 368 payload bits,
//! `pi(x) = (45x + 92x^2) mod 368` (M17 spec, Interleaving).
//!
//! Bit `x` of the coded frame is sent as bit `pi(x)`, which scatters a burst of errors over the whole frame before
//! the convolutional decoder sees it, and puts the bits of one Golay codeword far apart. It is a permutation, so
//! undoing it is just as cheap: the receiver takes bit `x` of its payload from bit `pi(x)` of what arrived.

use crate::{Soft, PAYLOAD_BITS, PAYLOAD_BYTES};

/// Bits the interleaver permutes.
pub const BITS: usize = PAYLOAD_BITS;

/// Where bit `x` goes: `pi(x)`.
#[inline]
pub const fn index(x: usize) -> usize {
    (45 * x + 92 * x * x) % BITS
}

/// Scatter a payload: bit `x` of `input` lands in bit `pi(x)` of `out`.
pub fn interleave(input: &[u8; PAYLOAD_BYTES], out: &mut [u8; PAYLOAD_BYTES]) {
    for x in 0..BITS {
        crate::bits::set(out, index(x), crate::bits::get(input, x));
    }
}

/// Gather a received payload, soft: bit `x` of `out` is bit `pi(x)` of `input`.
pub fn deinterleave(input: &[Soft; BITS], out: &mut [Soft; BITS]) {
    for x in 0..BITS {
        out[x] = input[index(x)];
    }
}
