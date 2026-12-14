//! The convolutional code under every M17 frame: rate 1/2, constraint length 5, generators `G1 = 1 + D^3 + D^4` and
//! `G2 = 1 + D + D^2 + D^4`, with four zero flush bits after the last information bit so the encoder returns to the
//! all-zero state (M17 spec, Convolutional Encoder). The two output bits of a step are read alternately.
//!
//! Which of the two comes first is not said in so many words; it follows from puncturing. P1 drops the coded bits
//! at pattern positions 2, 6, 10 and so on, and the specification says its first pass drops G1 bits only, so the
//! even positions of the coded stream are G1's. [`encode`] writes G1 first.
//!
//! Each frame type then punctures the code: P1 keeps 368 of the LSF's 488 coded bits, P2 keeps 272 of a stream
//! frame's 296, and P3 keeps 368 of a packet frame's 420 (M17 spec, Code Puncturing). Puncturing throws bits away,
//! so the decoder puts an erasure back where one is missing and the Viterbi decoder gives it no weight.
//!
//! The decoder is soft: each bit is a [`Soft`] whose magnitude is the confidence, which is worth about
//! 2 dB over hard decisions at these code rates. Erasures are zero.

use crate::bits;
use crate::Soft;

/// Constraint length: five bits of history, the current one included.
pub const K: usize = 5;
/// Encoder states (the last four input bits).
pub const STATES: usize = 1 << (K - 1);
/// Zero bits appended to every frame before coding.
pub const FLUSH: usize = 4;
/// Longest information block of a frame: the LSF's 240 bits.
pub const MAX_BITS: usize = 240;
/// Longest run of input bits the decoder holds survivors for.
pub const MAX_STEPS: usize = MAX_BITS + FLUSH;

/// The two output bits for a state and an input bit; bit 1 is G1, bit 0 is G2.
///
/// The state holds the last four input bits, the newest in bit 0, so the five-bit window the generators tap is the
/// new bit shifted in at bit 0 with the oldest bit at bit 4: G1 taps the bits at 0, 3 and 4 (0x19) and G2 the bits
/// at 0, 1, 2 and 4 (0x17).
#[inline]
pub const fn output(state: u8, bit: u8) -> u8 {
    let w = ((state << 1) | (bit & 1)) & 0x1F;
    ((((w & 0x19).count_ones() & 1) << 1) | ((w & 0x17).count_ones() & 1)) as u8
}

/// The state after shifting `bit` in.
#[inline]
pub const fn next(state: u8, bit: u8) -> u8 {
    ((state << 1) | (bit & 1)) & 0xF
}

/// `n` information bits (packed, most significant first) with the four flush bits, coded: `2 * (n + FLUSH)` bits
/// written to `out`, most significant first. Returns how many bits were written.
pub fn encode(input: &[u8], n: usize, out: &mut [u8]) -> usize {
    let mut state = 0u8;
    let mut at = 0;
    for i in 0..n + FLUSH {
        let bit = if i < n { bits::get(input, i) } else { 0 };
        let o = output(state, bit);
        bits::set(out, at, (o >> 1) & 1);
        bits::set(out, at + 1, o & 1);
        at += 2;
        state = next(state, bit);
    }
    at
}

/// Which puncturing scheme a frame uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scheme {
    /// The LSF: 488 coded bits to 368.
    P1,
    /// Stream frames: 296 coded bits to 272.
    P2,
    /// Packet frames: 420 coded bits to 368.
    P3,
}

impl Scheme {
    /// Bits in the repeating pattern. P1's is a partial one of 61, used eight times over the 488 bits.
    pub const fn period(self) -> usize {
        match self {
            Scheme::P1 => 61,
            Scheme::P2 => 12,
            Scheme::P3 => 8,
        }
    }

    /// Whether coded bit `j` is kept.
    pub const fn keep(self, j: usize) -> bool {
        let m = j % self.period();
        match self {
            // A leading one, then fifteen times the rate 2/3 matrix 1, 0, 1, 1: 46 of 61 bits kept. The pattern
            // starts over one bit further along each pass, so the first pass drops only G1 bits, the next only G2.
            Scheme::P1 => m == 0 || (m - 1) % 4 != 1,
            // Eleven of every twelve: the last bit of each pair of six.
            Scheme::P2 => m != 11,
            // Seven of every eight: the last bit of each four pairs.
            Scheme::P3 => m != 7,
        }
    }

    /// Coded bits a frame of this scheme has.
    pub const fn coded(self) -> usize {
        match self {
            Scheme::P1 => 488,
            Scheme::P2 => 296,
            Scheme::P3 => 420,
        }
    }
}

/// Puncture `n` coded bits: the kept ones are written to `out`, most significant first, and their count returned.
pub fn puncture(scheme: Scheme, input: &[u8], n: usize, out: &mut [u8]) -> usize {
    let mut k = 0;
    for j in 0..n {
        if scheme.keep(j) {
            if k < out.len() * 8 {
                bits::set(out, k, bits::get(input, j));
            }
            k += 1;
        }
    }
    k
}

/// Put the erasures back: `n` positions, the kept ones from `input` in order and a zero where one was punctured.
/// Returns the number of bits of `input` used.
pub fn depuncture(scheme: Scheme, input: &[Soft], n: usize, out: &mut [Soft]) -> usize {
    let mut k = 0;
    for j in 0..n.min(out.len()) {
        out[j] = if scheme.keep(j) {
            let v = input.get(k).copied().unwrap_or(0);
            k += 1;
            v
        } else {
            0
        };
    }
    k
}

/// A path metric that is not reached is this far below every real one, far enough that adding 244 steps of score
/// cannot bring it back into contention.
const UNREACHED: i32 = i32::MIN / 4;

/// How well two soft bits match the two output bits of a branch: positive when they agree.
#[inline]
fn score(o: u8, g1: Soft, g2: Soft) -> i32 {
    let a = if o & 2 != 0 { g1 as i32 } else { -(g1 as i32) };
    let b = if o & 1 != 0 { g2 as i32 } else { -(g2 as i32) };
    a + b
}

/// Soft-decision Viterbi decoder for the rate 1/2 code: sixteen states, one survivor per state per step.
///
/// RAM: 244 survivor words (488 bytes) and sixteen metrics, so the caller decides where it lives. The survivor
/// words are why a frame is decoded at once, not bit by bit: [`finish`](Viterbi::finish) walks them back.
pub struct Viterbi {
    metric: [i32; STATES],
    /// For each step, one bit per state: the third bit of the state the survivor came from.
    path: [u16; MAX_STEPS],
    steps: usize,
    /// More steps were pushed than [`MAX_STEPS`]: nothing can be returned.
    full: bool,
}

impl Viterbi {
    pub const fn new() -> Self {
        // Only the all-zero state is reachable before the first bit.
        let mut metric = [UNREACHED; STATES];
        metric[0] = 0;
        Viterbi { metric, path: [0; MAX_STEPS], steps: 0, full: false }
    }

    /// Clear the decoder for another frame.
    pub fn reset(&mut self) {
        *self = Viterbi::new();
    }

    /// Add a step: the soft forms of the G1 and G2 bits.
    pub fn push(&mut self, g1: Soft, g2: Soft) {
        if self.steps == MAX_STEPS {
            self.full = true;
            return;
        }
        let mut next = [UNREACHED; STATES];
        let mut choice = 0u16;
        for s in 0..STATES {
            // Both branches into a state carry the same input bit (bit 0 of the state); they differ in the oldest
            // bit of the state they come from, which is the one that was shifted out.
            let bit = (s & 1) as u8;
            let p0 = s >> 1;
            let p1 = p0 | (STATES / 2);
            let m0 = self.metric[p0] + score(output(p0 as u8, bit), g1, g2);
            let m1 = self.metric[p1] + score(output(p1 as u8, bit), g1, g2);
            if m1 > m0 {
                next[s] = m1;
                choice |= 1 << s;
            } else {
                next[s] = m0;
            }
        }
        self.path[self.steps] = choice;
        self.steps += 1;
        self.metric = next;
    }

    /// Walk the survivors back from the all-zero state the flush bits end in, and write the information bits (all
    /// but the last [`FLUSH`] steps) to `out`, most significant first. Returns their count, or `None` if the decoder
    /// overflowed or `out` is too small.
    pub fn finish(&mut self, out: &mut [u8]) -> Option<usize> {
        let steps = core::mem::take(&mut self.steps);
        let full = core::mem::take(&mut self.full);
        self.metric = [UNREACHED; STATES];
        self.metric[0] = 0;
        if full {
            return None;
        }
        let n = steps.checked_sub(FLUSH)?;
        if out.len() * 8 < n {
            return None;
        }
        let mut state = 0u8;
        for i in (0..steps).rev() {
            let bit = state & 1;
            if i < n {
                bits::set(out, i, bit);
            }
            let c = ((self.path[i] >> state) & 1) as u8;
            state = (state >> 1) | (c << 3);
        }
        Some(n)
    }
}

/// Decode a whole frame from its soft pairs: `soft.len() / 2` steps, the last [`FLUSH`] of them the flush bits.
pub fn viterbi(soft: &[Soft], out: &mut [u8]) -> Option<usize> {
    if soft.len() % 2 != 0 || soft.len() / 2 > MAX_STEPS {
        return None;
    }
    let mut v = Viterbi::new();
    let mut i = 0;
    while i + 1 < soft.len() {
        v.push(soft[i], soft[i + 1]);
        i += 2;
    }
    v.finish(out)
}
