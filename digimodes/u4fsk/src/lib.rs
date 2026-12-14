//! # u4fsk
//!
//! Four-level FSK as M17 and DMR transmit it: 4800 symbols/s, two bits per symbol, root-raised-cosine pulse
//! shaping (α = 0.5 for M17, 0.2 for DMR). [`Modulator`] turns symbols into samples, [`Demodulator`] turns samples
//! back into soft symbols with a confidence each, and both are integer only, `no_std`, and allocate nothing.
//!
//! **The samples are discriminator baseband**: one sample is the instantaneous frequency deviation at that
//! instant, which is what an FM discriminator delivers and what an FM transmitter's deviation input takes. There
//! is no carrier here; mixing to and from an intermediate frequency is the radio's business.
//!
//! Protocol framing (sync words, FEC, randomiser, the bit-to-symbol map in use) is *not* here: that is
//! [um17](../um17/index.html)'s and [udmr](../udmr/index.html)'s. This crate does the physical layer both share
//! and stops at a symbol.
//!
//! - [`rrc`]: the pulse-shaping taps, Q15, made at compile time; also the deviation constants the two modes quote.
//! - [`modulate`]: symbols in, samples out, through a polyphase interpolator.
//! - [`demod`]: samples in, symbols out: matched filter, DC and level tracking, Gardner symbol timing, 4-level
//!   slicer.
//!
//! ```
//! use u4fsk::{Alpha, Modulator, TxConfig};
//!
//! let mut tx = Modulator::new(TxConfig::m17(48_000));
//! let symbols = [-3i8, -1, 1, 3, 3, 1, -1, -3];
//! let mut audio = [0i16; 8 * 10];
//! let n = tx.push(&symbols, &mut audio);
//! assert_eq!(n, 80);
//! ```

#![no_std]
#![allow(clippy::needless_range_loop)] // indexed loops read better in DSP code

#[cfg(test)]
extern crate std; // the tests print their measurements

pub mod demod;
pub mod modulate;
pub mod rrc;

pub use demod::{Demodulator, RxConfig};
pub use modulate::{Modulator, TxConfig};
pub use rrc::{
    Alpha, BAUD, DMR_INNER_DEVIATION_HZ, DMR_OUTER_DEVIATION_HZ, M17_INNER_DEVIATION_HZ, M17_OUTER_DEVIATION_HZ,
    RATES, SPANS,
};

/// A protocol's map from a dibit (two bits, most significant first) to a symbol level.
///
/// Which map a transmission uses is the protocol's business; the modem only needs to know which level is which.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DibitMap(pub [i8; 4]);

impl DibitMap {
    /// M17: `01` → +3, `00` → +1, `10` → −1, `11` → −3 (M17 spec Part I §1.2, Table 1.1).
    pub const M17: DibitMap = DibitMap([1, 3, -1, -3]);

    /// DMR: `00` → +1, `01` → +3, `10` → −1, `11` → −3 (ETSI TS 102 361-1 §10.2, the bit-to-symbol table).
    /// The same four levels in the same order as M17's.
    pub const DMR: DibitMap = DibitMap([1, 3, -1, -3]);

    /// The dibit's binary value as the level: `00` → −3, `01` → −1, `10` → +1, `11` → +3. No protocol uses
    /// this; it is the map that makes a test's symbols read as counting numbers.
    pub const BINARY: DibitMap = DibitMap([-3, -1, 1, 3]);

    /// The level a dibit (0 to 3) transmits.
    #[inline]
    pub const fn symbol(&self, dibit: u8) -> i8 {
        self.0[(dibit & 3) as usize]
    }

    /// The dibit a decided level transmits, if the map holds that level.
    pub fn dibit(&self, symbol: i8) -> Option<u8> {
        let mut i = 0;
        while i < 4 {
            if self.0[i] == symbol {
                return Some(i as u8);
            }
            i += 1;
        }
        None
    }
}

/// One symbol out of the demodulator.
///
/// `value` is soft, in Q8 symbol steps: −768 to +768 for the four levels (−3, −1, +1, +3), and beyond that when
/// the signal is off-level or the level estimate is still settling. It is what a soft-decision decoder wants;
/// [`Symbol::level`] is the hard decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// Soft symbol value, Q8: one symbol step is [`Symbol::SCALE`].
    pub value: i16,
    /// Distance from the nearest decision boundary, 0 (on the fence) to 255 (a clean eye): the soft value's
    /// magnitude beyond the boundary in Q8, saturating.
    pub confidence: u8,
}

impl Symbol {
    /// Q8: one symbol step (the 2 between levels) in [`Symbol::value`].
    pub const SCALE: i16 = 256;

    /// The hard decision: −3, −1, +1 or +3. A value of exactly zero (a coin toss) reads as +1.
    #[inline]
    pub fn level(&self) -> i8 {
        let a = self.value.unsigned_abs() as i32;
        let level: i8 = if a < 2 * Self::SCALE as i32 { 1 } else { 3 };
        if self.value < 0 {
            -level
        } else {
            level
        }
    }

    /// The dibit this symbol carries under `map`, if the hard decision is one of the map's levels.
    pub fn dibit(&self, map: DibitMap) -> Option<u8> {
        map.dibit(self.level())
    }
}

/// The symbol level a sample amplitude stands for, for tests and for callers that keep their own decisions.
///
/// `step` is the amplitude of one symbol step in whatever units `value` is in; the thresholds sit half-way, at
/// `step` and `3 * step`.
pub fn level_of(value: i32, step: i32) -> i8 {
    let a = value.unsigned_abs() as i32;
    let level: i8 = if a < 2 * step { 1 } else { 3 };
    if value < 0 {
        -level
    } else {
        level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_levels_and_confidence() {
        let s = |value| Symbol { value, confidence: 0 };
        assert_eq!((s(-768).level(), s(-300).level(), s(-256).level()), (-3, -1, -1));
        assert_eq!((s(0).level(), s(200).level(), s(256).level(), s(900).level()), (1, 1, 1, 3));
        assert_eq!(s(-3 * Symbol::SCALE).dibit(DibitMap::M17), Some(3));
        assert_eq!(s(3 * Symbol::SCALE).dibit(DibitMap::M17), Some(1));
        assert_eq!(s(1 * Symbol::SCALE).dibit(DibitMap::M17), Some(0));
        assert_eq!(s(-Symbol::SCALE).dibit(DibitMap::M17), Some(2));
        assert_eq!(s(Symbol::SCALE).dibit(DibitMap::BINARY), Some(2));
        assert_eq!(s(-3 * Symbol::SCALE).dibit(DibitMap::BINARY), Some(0));
        assert_eq!(s(3 * Symbol::SCALE).dibit(DibitMap::BINARY), Some(3));
    }

    #[test]
    fn dibit_maps_round_trip() {
        for map in [DibitMap::M17, DibitMap::DMR, DibitMap::BINARY] {
            for d in 0..4u8 {
                assert_eq!(map.dibit(map.symbol(d)), Some(d));
            }
            assert_eq!(map.dibit(0), None);
            assert_eq!(map.dibit(-4), None);
        }
        assert_eq!(DibitMap::BINARY.0, [-3, -1, 1, 3]);
    }

    #[test]
    fn level_of_steps() {
        assert_eq!(level_of(0, 100), 1);
        assert_eq!(level_of(199, 100), 1);
        assert_eq!(level_of(200, 100), 3);
        assert_eq!(level_of(-200, 100), -3);
        assert_eq!(level_of(-199, 100), -1);
    }
}
