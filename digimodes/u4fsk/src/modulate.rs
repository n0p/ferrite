//! 4FSK modulator: symbols in, discriminator-baseband samples out, one symbol period at a time.
//!
//! The symbol stream goes through a polyphase interpolator: the symbol rate is 4800 and the sample rate a whole
//! multiple of it (5 or 10), so every output sample is the sum of the 2·span+1 symbols around it times the taps of
//! its phase — the RRC impulse response sampled at that phase. Nothing is buffered but the symbols in the pulse's
//! span, so the modulator costs `2 * span + 1` multiply-accumulates per output sample (9 or 13 by default, about
//! 0.6 M/s at 48 000 samples/s) and its output is exact for the taps: the same samples a full-rate upsampler
//! followed by the same FIR would give.
//!
//! Because the pulse extends `span` symbols *past* the current one, the modulator runs `span` symbols behind its
//! input ([`Modulator::latency`]); [`Modulator::flush`] pushes that tail out as the trailing ramp.

use crate::rrc::{self, Alpha, BAUD, MAX_SPAN, RATES, SPANS};
use crate::DibitMap;

/// Settings for transmission.
///
/// `rate_hz` is the sample rate of the output (24000 or 48000, i.e. 5 or 10 samples per symbol), `alpha` the
/// roll-off of the pulse-shaping filter, `span` the symbols the filter reaches each side of the current one (4, the
/// M17 specification's minimum, or 6) and `amp` the peak sample for an outer symbol (±3).
///
/// `amp` is a sample value, not a frequency: how many hertz a full-scale sample deviates is the radio's
/// calibration. For M17, whose outer symbol deviates 2400 Hz at the symbol centre (M17 spec Part I §1.2), if a
/// full-scale sample is 5 kHz of deviation then `amp` is `32767 * 2400 / 5000 ≈ 15 700`; 16 000 is that to within
/// a calibration tweak. The shaped waveform overshoots the symbol levels between instants by up to about 1.6 times
/// (worst-case symbol patterns, measured in the tests), so `amp` up to [`TxConfig::MAX_AMP`] cannot clip.
#[derive(Clone, Copy, Debug)]
pub struct TxConfig {
    pub rate_hz: u32,
    pub alpha: Alpha,
    pub span: u8,
    pub amp: i16,
}

impl TxConfig {
    /// The largest `amp` whose shaped output stays inside an `i16` for every symbol pattern: the shaped waveform
    /// peaks at 1.66 times the outer symbol level (measured over every pattern of six symbols in the tests: 1.45
    /// for the M17 pulse, 1.65 for DMR's), so 32767 / 1.66 = 19 739; 19 500 leaves a little room.
    pub const MAX_AMP: i16 = 19_500;

    /// M17 at `rate_hz`: α = 0.5, the specification's 8-symbol span (4 each side), half-scale output.
    pub const fn m17(rate_hz: u32) -> Self {
        TxConfig { rate_hz, alpha: Alpha::Rc05, span: 4, amp: 16_000 }
    }

    /// DMR at `rate_hz`: α = 0.2, a 12-symbol span (6 each side, for the longer tails of the narrower roll-off),
    /// half-scale output.
    pub const fn dmr(rate_hz: u32) -> Self {
        TxConfig { rate_hz, alpha: Alpha::Rc02, span: 6, amp: 16_000 }
    }
}

/// Symbols in, samples out.
pub struct Modulator {
    taps: &'static [i16],
    tps: usize,
    span: usize,
    /// `amp / 3` in Q16 divided by the table's symbol-spaced gain: a symbol level in Q15 out of the accumulator
    /// times this, shifted down by 16, is the sample.
    scale_q16: i64,
    /// The last `2 * span + 1` symbols, oldest first: exactly the ones the pulse at the current instant needs.
    hist: [i8; 2 * MAX_SPAN + 1],
}

impl Modulator {
    pub fn new(cfg: TxConfig) -> Self {
        assert!(RATES.contains(&cfg.rate_hz), "rate_hz must be 24000 or 48000");
        assert!(SPANS.contains(&cfg.span), "span must be 4 or 6");
        assert!(cfg.amp > 0 && cfg.amp <= TxConfig::MAX_AMP, "amp must be 1 to MAX_AMP");
        let tps = (cfg.rate_hz / BAUD) as usize;
        let span = cfg.span as usize;
        let Some(taps) = rrc::taps(cfg.alpha, tps, span) else {
            panic!("no RRC table for this configuration");
        };
        // A constant symbol level comes out of the accumulator as level * gain; scale so an outer symbol (±3)
        // comes out as amp.
        let gain = rrc::gain(taps, tps, span);
        Modulator {
            taps,
            tps,
            span,
            scale_q16: cfg.amp as i64 * 65536 / (3 * gain),
            hist: [0; 2 * MAX_SPAN + 1],
        }
    }

    /// Samples per symbol: 5 at 24 000 samples/s, 10 at 48 000.
    pub fn samples_per_symbol(&self) -> usize {
        self.tps
    }

    /// Symbols the output runs behind the input, and the symbols of tail [`Modulator::flush`] emits.
    pub fn latency(&self) -> usize {
        self.span
    }

    /// Samples [`Modulator::flush`] will write.
    pub fn tail_samples(&self) -> usize {
        self.span * self.tps
    }

    /// Push symbols (−3, −1, +1 or +3), writing `samples_per_symbol()` samples for each into `out`, which must
    /// hold `symbols.len() * samples_per_symbol()` samples. Returns how many samples were written.
    ///
    /// A symbol outside −3..=3 is a caller's bug: it is clamped, which keeps the output in range but is not a
    /// valid transmission.
    pub fn push(&mut self, symbols: &[i8], out: &mut [i16]) -> usize {
        let n = symbols.len() * self.tps;
        assert!(out.len() >= n, "out must hold symbols * samples_per_symbol");
        let mut w = 0;
        for &s in symbols {
            // Shift the span's worth of history along and append: no modulo in the inner loop.
            self.hist.copy_within(1..=2 * self.span, 0);
            self.hist[2 * self.span] = s.clamp(-3, 3);
            w += self.emit(&mut out[w..]);
        }
        w
    }

    /// Push dibits (0 to 3 each) through `map`, as [`Modulator::push`] does with the levels they stand for.
    pub fn push_dibits(&mut self, dibits: &[u8], map: DibitMap, out: &mut [i16]) -> usize {
        let n = dibits.len() * self.tps;
        assert!(out.len() >= n, "out must hold dibits * samples_per_symbol");
        let mut w = 0;
        for &d in dibits {
            self.hist.copy_within(1..=2 * self.span, 0);
            self.hist[2 * self.span] = map.symbol(d);
            w += self.emit(&mut out[w..]);
        }
        w
    }

    /// Push one symbol, at the same cost as a block of one.
    pub fn push_symbol(&mut self, symbol: i8, out: &mut [i16]) -> usize {
        self.push(core::slice::from_ref(&symbol), out)
    }

    /// Push the pulse's tail: `latency()` zero symbols, so the last real symbol's shaping comes out complete.
    /// Call it once, after the last symbol; `out` must hold [`Modulator::tail_samples`] samples.
    pub fn flush(&mut self, out: &mut [i16]) -> usize {
        let n = self.tail_samples();
        assert!(out.len() >= n, "out must hold tail_samples() samples");
        let zeros = [0i8; MAX_SPAN];
        let mut w = 0;
        for &z in &zeros[..self.span] {
            self.hist.copy_within(1..=2 * self.span, 0);
            self.hist[2 * self.span] = z;
            w += self.emit(&mut out[w..]);
        }
        w
    }

    /// Forget the symbols in the pulse and the sample phase: the next push starts a new transmission.
    pub fn reset(&mut self) {
        self.hist = [0; 2 * MAX_SPAN + 1];
    }

    /// One symbol period of samples, for the symbol at the middle of the history.
    ///
    /// Output sample `m` of the period is the convolution `sum_j a_j h[m - j*tps]`: walking back from the newest
    /// symbol (at lag 0) to older ones, the tap index grows with the lag, `k * tps + p`. At phase 0 the oldest
    /// symbol of the span still lands inside the table; at any other phase its tap would sit one sample past the
    /// last one stored (the pulse is truncated at `span` symbols), so that term is dropped — a tail of the same
    /// size as the truncation itself.
    fn emit(&mut self, out: &mut [i16]) -> usize {
        let span = self.span;
        let tps = self.tps;
        for (p, o) in out[..tps].iter_mut().enumerate() {
            let kmax = if p == 0 { 2 * span } else { 2 * span - 1 };
            let mut acc = 0i32;
            for k in 0..=kmax {
                acc += self.hist[2 * span - k] as i32 * self.taps[k * tps + p] as i32;
            }
            let y = (acc as i64 * self.scale_q16) >> 16;
            *o = y.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
        }
        tps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every symbol pattern of a short run, to find the pulse's worst overshoot.
    fn peak_ratio(cfg: TxConfig) -> f64 {
        let mut tx = Modulator::new(cfg);
        let n = 6;
        let mut out = [0i16; 32 * 10];
        let mut peak = 0i32;
        // 4^4 = 256 patterns, each surrounded by alternating outer symbols (the worst case for a single symbol).
        for pat in 0..256u32 {
            let mut syms = [3i8, -3, 3, -3, 3, -3, 3, -3];
            for (j, s) in syms.iter_mut().enumerate().take(n) {
                *s = (((pat >> (2 * j)) & 3) as i8) * 2 - 3;
            }
            let w = tx.push(&syms, &mut out);
            for &v in &out[..w] {
                peak = peak.max((v as i32).abs());
            }
            tx.reset();
        }
        peak as f64 / cfg.amp as f64
    }

    #[test]
    fn output_is_a_constant_level_for_a_constant_symbol() {
        for cfg in [TxConfig::m17(24_000), TxConfig::m17(48_000), TxConfig::dmr(48_000)] {
            let mut tx = Modulator::new(cfg);
            let tps = tx.samples_per_symbol();
            let mut out = [0i16; 64 * 10];
            let syms = [3i8; 40];
            let w = tx.push(&syms, &mut out);
            assert_eq!(w, syms.len() * tps);
            // Once the span's worth of history is real (2 * span symbols through the modulator), the folded
            // response is flat: every sample of every phase is the symbol level, to the ripple of the pulse's
            // truncated tails (under 1% here, the phase sums are checked in rrc's tests).
            let start = 2 * tx.latency() * tps;
            for (i, &v) in out[start..w].iter().enumerate() {
                let want = cfg.amp as i32;
                assert!(
                    (v as i32 - want).abs() <= want / 50,
                    "{cfg:?} sample {i} of {}: {v} vs {want}",
                    w - start
                );
            }
        }
    }

    #[test]
    fn overshoot_is_bounded_and_amp_fits() {
        let mut worst = 0.0f64;
        for cfg in [TxConfig::m17(24_000), TxConfig::m17(48_000), TxConfig::dmr(24_000), TxConfig::dmr(48_000)] {
            let r = peak_ratio(cfg);
            worst = worst.max(r);
            std::println!("{cfg:?}: peak {} x amp", r);
        }
        std::println!("worst {worst}");
        // The documented bound in TxConfig::MAX_AMP, with the measured value as a check on it.
        assert!(worst < 1.66, "peak ratio {worst}");
        assert!((TxConfig::MAX_AMP as f64) * worst < i16::MAX as f64);
    }

    #[test]
    fn flush_emits_the_tail() {
        let mut tx = Modulator::new(TxConfig::m17(48_000));
        let mut out = [0i16; 64 * 10];
        let w = tx.push(&[3, 3, 3, 3], &mut out);
        assert_eq!(w, 40);
        let t = tx.flush(&mut out[w..]);
        assert_eq!(t, 40);
        // The tail decays: the last sample is much smaller than the symbol level.
        assert!((out[w + t - 1] as i32).abs() < 16_000 * 3 / 20, "tail end {}", out[w + t - 1]);
        assert!(tx.tail_samples() == 40 && tx.latency() == 4);
    }

    #[test]
    fn dibits_follow_the_map() {
        let map = DibitMap::M17;
        let mut a = Modulator::new(TxConfig::m17(24_000));
        let mut b = Modulator::new(TxConfig::m17(24_000));
        let mut x = [0i16; 40];
        let mut y = [0i16; 40];
        let dibits = [0u8, 1, 2, 3, 3, 2, 1, 0];
        let symbols: [i8; 8] = core::array::from_fn(|i| map.symbol(dibits[i]));
        assert_eq!(a.push_dibits(&dibits, map, &mut x), 40);
        assert_eq!(b.push(&symbols, &mut y), 40);
        assert_eq!(x, y);
        assert_eq!(symbols, [1, 3, -1, -3, -3, -1, 3, 1]);
    }

    #[test]
    fn amp_maps_to_the_outer_symbol() {
        // amp is the outer symbol's amplitude: +-3 comes out at +-amp once the pulse is full.
        let mut tx = Modulator::new(TxConfig { amp: 10_000, ..TxConfig::m17(24_000) });
        let mut out = [0i16; 40 * 5];
        let w = tx.push(&[-3i8; 16], &mut out);
        assert!((out[w - 1] as i32 + 10_000).abs() < 200, "{}", out[w - 1]);
        let mut tx = Modulator::new(TxConfig { amp: 10_000, ..TxConfig::m17(24_000) });
        let w = tx.push(&[1i8; 16], &mut out);
        assert!((out[w - 1] as i32 - 3_333).abs() < 70, "{}", out[w - 1]);
    }
}
