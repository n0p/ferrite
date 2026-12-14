//! The randomizer: every payload bit XORed with a fixed 368-bit sequence before it becomes symbols (M17 spec Part I
//! §1.4.4 Randomizer, Appendix B "Randomizer Sequence").
//!
//! The sequence is exactly one frame's payload long, so it starts again at every frame: byte 0's most significant
//! bit randomizes payload bit 0, byte 45's least significant bit payload bit 367. The physical layer applies it
//! last, after the LICH, the convolutional code, puncturing and interleaving, so the 368 bits a modem hands up are
//! the randomized ones and the frame types' `encode`/`decode` undo it before the codes look. Every frame type's
//! payload is randomized, the LSF's included (§2.7; stream §2.8.1, packet §2.9.1, BERT §2.10.1); the sync burst and
//! the preamble are not.
//!
//! What it is for: a long run of equal payload bits would otherwise be a long run of one symbol, with no symbol
//! transitions for a receiver's timing loop and all of the energy at one frequency. The sequence breaks both.
//!
//! XOR is its own inverse, so [`derandomize`] does what [`randomize`] does, and either undoes the other.

/// Bytes in the sequence: one frame's payload (M17 spec Part I §1.4.4, Appendix B).
pub const BYTES: usize = 46;
/// Bits in the sequence.
pub const BITS: usize = BYTES * 8;

/// The sequence, as the specification's table gives it (Appendix B, "Randomizer Sequence", sequence numbers 0 to
/// 45).
pub static SEQUENCE: [u8; BYTES] = [
    0xD6, 0xB5, 0xE2, 0x30, 0x82, 0xFF, 0x84, 0x62, 0xBA, 0x4E, 0x96, 0x90, 0xD8, 0x98, 0xDD, 0x5D, 0x0C, 0xC8, 0x52,
    0x43, 0x91, 0x1D, 0xF8, 0x6E, 0x68, 0x2F, 0x35, 0xDA, 0x14, 0xEA, 0xCD, 0x76, 0x19, 0x8D, 0xD5, 0x80, 0xD1, 0x33,
    0x87, 0x13, 0x57, 0x18, 0x2D, 0x29, 0x78, 0xC3,
];

/// A randomizer that keeps its place in the sequence: for a stream of bits that is not a whole number of frames, or
/// for one handed over a byte or a bit at a time.
///
/// [`new`](Randomizer::new) starts at the sequence's first bit, which is where every frame starts; the place wraps
/// at [`BITS`], so a long run of bits carries on with the sequence repeated, byte 0 after byte 45.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Randomizer {
    at: usize,
}

impl Randomizer {
    /// A randomizer at the start of the sequence.
    pub const fn new() -> Self {
        Randomizer { at: 0 }
    }

    /// The sequence bit the next one is XORed with.
    pub const fn at(&self) -> usize {
        self.at
    }

    /// Back to the start of the sequence.
    pub fn restart(&mut self) {
        self.at = 0;
    }

    /// One bit, randomized (or, the same thing, put back).
    #[inline]
    pub fn bit(&mut self, b: u8) -> u8 {
        let m = crate::bits::get(&SEQUENCE, self.at);
        self.step();
        b ^ m
    }

    /// `n` bits of `buf`, most significant bit first, randomized in place (`n` must fit in `buf`).
    pub fn apply(&mut self, buf: &mut [u8], n: usize) {
        for i in 0..n {
            crate::bits::set(buf, i, self.bit(crate::bits::get(buf, i)));
        }
    }

    #[inline]
    fn step(&mut self) {
        self.at += 1;
        if self.at == BITS {
            self.at = 0;
        }
    }
}

/// Randomize a frame's payload in place, as the physical layer does between the interleaver and the symbols.
pub fn randomize(payload: &mut [u8; crate::PAYLOAD_BYTES]) {
    Randomizer::new().apply(payload, crate::PAYLOAD_BITS);
}

/// Put a received payload back, undoing [`randomize`]: the same XOR, named for the receiver.
pub fn derandomize(payload: &mut [u8; crate::PAYLOAD_BYTES]) {
    randomize(payload);
}

/// A soft bit with the randomizer's one: the bit is its sign, so a one turns the sign round and leaves the
/// confidence where it was. An erasure (zero) stays an erasure, and the most negative soft bit, a zero at full
/// confidence, comes back one step short (+127): `i8` has no +128.
#[inline]
pub fn flip(s: crate::Soft) -> crate::Soft {
    if s == crate::Soft::MIN {
        crate::Soft::MAX
    } else {
        -s
    }
}

/// Derandomize a received payload of soft bits in place, keeping every confidence: what the receiver undoes before
/// the deinterleaver, so that the Viterbi decoder still has the demodulator's soft decisions to work with.
pub fn derandomize_soft(soft: &mut [crate::Soft; crate::PAYLOAD_BITS]) {
    for (i, s) in soft.iter_mut().enumerate() {
        if crate::bits::get(&SEQUENCE, i) != 0 {
            *s = flip(*s);
        }
    }
}

// The sequence is exactly one frame's payload: that is why it can start at byte 0 again every frame.
const _: () = assert!(BITS == crate::PAYLOAD_BITS);
