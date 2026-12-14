//! 4FSK demodulator: discriminator-baseband samples in, soft symbols out.
//!
//! The chain, integer throughout, in the order a sample meets it:
//!
//! 1. **Matched filter** ([`Demodulator::new`] takes the same RRC taps the modulator shapes with: Q15, the pulse's
//!    peak at full scale). Its accumulator is 64-bit: 121 taps of Q15 against full-scale 16-bit input do not fit
//!    32 bits, and a 64-bit multiply-accumulate is one `SMLAL` on a Cortex-M4.
//! 2. **DC**: a frequency error on the air is a constant offset on the discriminator's output, and so is the
//!    radio's own. The mean of the first samples starts the estimate, which then tracks the signed symbol values
//!    (the data's mean is zero). A per-sample tracker slow enough not to eat the data's own band would take
//!    hundreds of symbols to settle, which a 40 ms preamble has not got.
//! 3. **Symbol timing**: a numerically controlled oscillator advances by `samples_per_symbol()` per symbol, pulled
//!    by a Gardner detector (`(y[k] - y[k-1]) * y[k-1/2]`, which needs no decisions and is insensitive to the
//!    level) through a proportional-integral loop. Samples are read at the instant with a 4-point cubic
//!    (Catmull-Rom) interpolator, so the loop's resolution is not the sample period. The loop holds the lock
//!    through the ±100 ppm symbol-rate tolerance M17 allows (M17 spec Part I §1.5) with a few hundred ppm of
//!    margin, and it is what [`Demodulator::clock_ppm`] measures.
//! 4. **Level**: the mean *square* of the symbol instants (mean magnitude grows with intersymbol interference,
//!    mean square barely does), tracked once per symbol: skipped over the modulator's ramp, averaged exactly for
//!    the next hundred-odd, then a few hundred symbols long. It normalises the soft value to Q8 symbol steps
//!    ([`Symbol::SCALE`]).
//! 5. **Slicer**: four levels at −3, −1, +1, +3 steps, thresholds half-way between them (0 and ±2 steps), and a
//!    confidence: the distance past the nearest threshold in Q8, saturating at 255. The decided levels against the
//!    pre-AGC values are also the least-squares deviation estimate [`Demodulator::deviation_q8`] reports.
//!
//! **Polarity** is a setting, not a measurement: inverting a 4-level constellation maps it onto itself, so a
//! receiver cannot tell a flipped discriminator from the correct one — M17 says so itself (Part I §1.5: "A
//! receiver cannot detect the polarity from the signal"), because inverting it swaps one sync burst for another.
//! Build-time or operator setting here; the protocol layer decides with the sync word.

use crate::rrc::{self, Alpha, BAUD, MAX_TAPS};
use crate::Symbol;

/// Mean magnitude of the symbol instants the level tracker aims for, Q8: two symbol steps, the mean of
/// |−3|, |−1|, |1|, |3| for equally likely symbols.
const AGC_MEAN: i32 = 2 * Symbol::SCALE as i32;

/// Floor of the square root of a non-negative `u64`. `core`'s `u64::isqrt` reads a 512-byte lookup table
/// that lands in the slow flash, and the level tracker runs this once per symbol in the DSP task; Newton's
/// method from a power-of-two upper bound needs no table.
fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let bits = 64 - n.leading_zeros();
    let mut x = 1u64 << bits.div_ceil(2);
    loop {
        let y = (x + n / x) >> 1;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// Samples of post-DC matched filter output kept for the interpolator: the symbol instant is up to 3 samples
/// old when it is computed, the half-symbol point 5 more, and the cubic needs one each side.
const HIST: usize = 16;

/// DC tracker: the mean of the first samples while a burst is being acquired, then a one-pole average of the
/// signed symbol values, in symbols. A frequency error on the air is a constant on the discriminator's output and
/// the data's mean is zero, so the symbol instants are the place to measure it: a per-sample tracker with a
/// corner low enough not to eat the data's own band would take hundreds of symbols to settle.
const DC_INIT_SAMPLES: u32 = 512;
const DC_SYMBOL_SHIFT: u32 = 9;

/// Level tracker, in symbols: the first few are the modulator's ramp and say nothing about the level, so they are
/// skipped; the ones after that are averaged exactly (a fast, unbiased start), then a one-pole average with a few
/// hundred symbols' time constant — long enough for a run of equal symbols not to move it much, short enough to
/// follow a fade.
const LEVEL_SKIP_SYMBOLS: u32 = 8;
const LEVEL_AVERAGE_SYMBOLS: u32 = 128;
const LEVEL_SLOW: u32 = 8;

/// Level the AGC assumes before it has any: mid-scale, so the first soft values are neither saturated nor lost.
const LEVEL_GUESS: i32 = 1 << 15;

/// Gains of the timing loop. The Gardner error is in Q8 x Q8 and, for this pulse shape, measures 95 000 per sample
/// of timing error near the centre and about 70 000 on average (measured in the tests, `gardner_slope`); the step
/// correction is Q16.16 samples.
///
/// The proportional term takes `TIMING_KP / 2^32 * 95 000 = 0.027` of a sample of timing error out per symbol
/// (`alpha`); the integral term adds `TIMING_KI / 2^36 * 70 000 = 1e-4` samples per symbol per sample of error
/// (`beta`, which for a second-order loop is `alpha^2 / 4`: critical damping, `sqrt(beta)` = 0.01 rad/symbol, a
/// natural frequency of 7.6 Hz). The narrow gear leans on the preamble: 2% of the error a symbol would take two
/// hundred symbols to walk in a whole sample, and a quarter symbol is what a burst can start with.
const TIMING_KP: i64 = 1_226;
const TIMING_KI: i64 = 98;
const TIMING_KI_SHIFT: u32 = 20;

/// The wide gear, for pulling in: the same loop with five times the gains, for the first `GEAR_SYMBOLS`. A fresh
/// burst starts at an arbitrary sampling phase (the oscillator has no idea where the symbols are) and at 48 000
/// samples/s the eye is only two samples wide, so the narrow gear alone would take hundreds of symbols to walk
/// in. The wide gear's extra jitter costs nothing on a preamble, whose alternating outer symbols have the whole
/// eye to themselves.
const TIMING_KP_FAST: i64 = 6_100;
const TIMING_KI_FAST: i64 = 2_455;
const GEAR_SYMBOLS: u32 = 128;

/// Fraction of the nominal step the loop's integrator may pull the symbol rate by: 1%, a hundred times M17's
/// ±100 ppm tolerance (M17 spec Part I §1.5) and far more than any sound card's, without letting a runaway
/// wander. The proportional path may swing five times that.
const PULL_IN_PERCENT: i32 = 1;
const SWING_PERCENT: i32 = 5;

/// Settings for reception. `alpha`, `span` and `rate_hz` must match what was transmitted: they pick the matched
/// filter. `inverted` is the discriminator's polarity (see the module notes).
#[derive(Clone, Copy, Debug)]
pub struct RxConfig {
    pub rate_hz: u32,
    pub alpha: Alpha,
    pub span: u8,
    pub inverted: bool,
}

impl RxConfig {
    /// M17 at `rate_hz`: α = 0.5, an 8-symbol span (4 each side), normal polarity.
    pub const fn m17(rate_hz: u32) -> Self {
        RxConfig { rate_hz, alpha: Alpha::Rc05, span: 4, inverted: false }
    }

    /// DMR at `rate_hz`: α = 0.2, a 12-symbol span (6 each side), normal polarity.
    pub const fn dmr(rate_hz: u32) -> Self {
        RxConfig { rate_hz, alpha: Alpha::Rc02, span: 6, inverted: false }
    }
}

/// Samples in, symbols out.
///
/// RAM: the matched filter's delay line (81 samples at 48 000 samples/s and the M17 span: 162 bytes), 16
/// samples of interpolator history and the loop's state, about 300 bytes in all.
pub struct Demodulator {
    cfg: RxConfig,
    taps: &'static [i16],
    /// Samples per symbol, 5 or 10.
    tps: i32,
    inverted: bool,
    /// Matched filter delay line.
    ring: [i16; MAX_TAPS],
    pos: usize,
    /// DC tracker, input units: the offset a frequency error puts on the discriminator's output.
    dc: i32,
    /// Sum of the first samples, for the mean that starts the DC tracker.
    dc_sum: i64,
    /// Post-DC matched filter output, newest at `hist_pos - 1`.
    hist: [i32; HIST],
    hist_pos: usize,
    /// Time since the last symbol instant, Q16.16 samples.
    phase_q16: i32,
    /// Samples per symbol the loop currently runs at, Q16.16.
    step_q16: i32,
    nominal_q16: i32,
    /// Integral term of the timing loop, Q16.16 samples.
    integ_q16: i32,
    /// Where the pending symbol instant sits, Q16.16 samples before the newest sample.
    pend_q: i32,
    pend: bool,
    /// The previous symbol instant's value before the AGC, in input units: the Gardner detector takes the
    /// difference in raw units so that the level tracker's drift does not leak into it.
    prev_raw: i32,
    /// Mean square of the symbol instants, input units squared (before AGC): the level tracker's state, kept as a
    /// mean square because that is what intersymbol interference and noise barely move (`E|z|` grows with them).
    ms: i64,
    /// Mean magnitude of the symbol instants, input units (before AGC): `2 * sqrt(ms / 5)` for the four evenly
    /// spaced levels, refreshed from `ms` at each symbol.
    level: i32,
    /// AGC gain, Q15: normalises the symbol instants to Q8 steps.
    gain_q15: i32,
    /// Matched filter energy, Q16 (sum of the squared Q15 taps, shifted down to Q16).
    energy_q16: i64,
    /// Decision-directed deviation estimate: `num / den` is one symbol step in input units, where
    /// `num = mean(z * level)` and `den = mean(level^2)`. The decisions make it insensitive to the noise and the
    /// intersymbol interference that inflate the level tracker's mean square.
    dev_num: i64,
    dev_den: i64,
    /// Where the rate measurement started (once the wide gear is done): the sample count, the oscillator's phase
    /// at that sample, and the symbols since. The rate is that window's samples per symbol, exactly: the
    /// oscillator's total advance is the samples taken plus the phase it is left at.
    rate_samples: u32,
    rate_phase: i32,
    rate_symbols: u32,
    samples: u32,
    symbols: u32,
    last_e: i32,
}

impl Demodulator {
    pub fn new(cfg: RxConfig) -> Self {
        assert!(matches!(cfg.rate_hz, 24_000 | 48_000), "rate_hz must be 24000 or 48000");
        assert!(matches!(cfg.span, 4 | 6), "span must be 4 or 6");
        let tps = (cfg.rate_hz / BAUD) as i32;
        let span = cfg.span as usize;
        let Some(taps) = rrc::taps(cfg.alpha, tps as usize, span) else {
            panic!("no RRC table for this configuration");
        };
        // The matched filter's gain: the sum of the squared Q15 taps is its energy, in units of the pulse's peak
        // per input sample. The modulator normalises a constant run of one symbol to the symbol's deviation, so
        // that peak is `taps[centre] / gain` (h(0) = 1 - a + 4a/pi, about 1.14 at alpha 0.5) above it: the energy
        // referred to the symbol step is that much larger.
        let mut energy = 0i64;
        for &t in taps {
            energy += t as i64 * t as i64;
        }
        let gain = rrc::gain(taps, tps as usize, span);
        let peak_q16 = ((taps[taps.len() / 2] as i64) << 16) / gain;
        let energy = ((energy >> 14) * peak_q16) >> 16;
        Demodulator {
            cfg,
            taps,
            tps,
            inverted: cfg.inverted,
            ring: [0; MAX_TAPS],
            pos: 0,
            dc: 0,
            dc_sum: 0,
            hist: [0; HIST],
            hist_pos: 0,
            phase_q16: 0,
            step_q16: tps << 16,
            nominal_q16: tps << 16,
            integ_q16: 0,
            rate_samples: 0,
            rate_phase: 0,
            rate_symbols: 0,
            pend_q: 0,
            pend: false,
            prev_raw: 0,
            ms: 0,
            level: 0,
            gain_q15: (AGC_MEAN << 15) / LEVEL_GUESS,
            energy_q16: energy,
            dev_num: 0,
            dev_den: 0,
            samples: 0,
            symbols: 0,
            last_e: 0,
        }
    }

    /// Samples per symbol.
    pub fn samples_per_symbol(&self) -> usize {
        self.tps as usize
    }

    /// The most symbols a block of `samples` can produce: the loop never runs faster than `SWING_PERCENT` above
    /// the nominal rate, so this is `samples / samples_per_symbol * 100 / (100 - SWING_PERCENT)`, plus two for the
    /// symbols straddling the block's ends. Size `push`'s output with it, or use [`Demodulator::push_each`].
    pub fn max_symbols(&self, samples: usize) -> usize {
        samples * 100 / (self.tps as usize * (100 - SWING_PERCENT as usize)) + 2
    }

    /// Feed a block of samples, writing each symbol it completes into `out`, which must hold
    /// [`Demodulator::max_symbols`] of them. Returns how many were written.
    pub fn push(&mut self, samples: &[i16], out: &mut [Symbol]) -> usize {
        assert!(
            out.len() >= self.max_symbols(samples.len()),
            "out must hold max_symbols(samples.len()) symbols"
        );
        let mut n = 0;
        for &x in samples {
            if let Some(s) = self.sample(x) {
                out[n] = s;
                n += 1;
            }
        }
        n
    }

    /// Feed samples, calling `f` with each symbol completed: the same as [`Demodulator::push`] without the
    /// output buffer.
    pub fn push_each(&mut self, samples: &[i16], mut f: impl FnMut(Symbol)) {
        for &x in samples {
            if let Some(s) = self.sample(x) {
                f(s);
            }
        }
    }

    /// Input samples processed.
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// Symbols decided.
    pub fn symbols(&self) -> u32 {
        self.symbols
    }

    /// The timing loop's estimate of how far the incoming symbol rate is from 4800, in parts per million:
    /// positive when the transmitter (or the sample clock) runs fast, negative when it runs slow.
    ///
    /// It is the average step the oscillator has been running at, not the integrator: the integrator carries
    /// whatever bias the Gardner detector has at the eye's centre, while the average step must equal the
    /// transmitter's period for the phase to stay put.
    pub fn clock_ppm(&self) -> i32 {
        if self.rate_symbols == 0 {
            return 0;
        }
        let nominal = self.rate_symbols as i64 * self.nominal_q16 as i64;
        // Each sample adds one to the phase and each symbol instant takes a step out of it, so the advance the
        // oscillator made is the samples taken minus the phase it is left holding.
        let actual = ((self.samples - self.rate_samples) as i64) * 65536
            - (self.phase_q16 - self.rate_phase) as i64;
        (((nominal - actual) * 1_000_000) / nominal) as i32
    }

    /// The last Gardner error, in Q8 x Q8: positive when the sampling instant was late, which is the sign the
    /// loop's correction is built on. Diagnostics and tests.
    pub fn timing_error(&self) -> i32 {
        self.last_e
    }

    /// The deviation of one symbol step (±1 to ±3), in input samples, Q8.
    ///
    /// Measured from the decided symbols ([`Symbol::level`]) against the matched filter's output, which is the
    /// least-squares amplitude and so does not grow with noise or intersymbol interference the way a mean
    /// magnitude does. Zero until some symbols have been decided.
    pub fn deviation_q8(&self) -> i32 {
        if self.dev_den <= 0 || self.energy_q16 == 0 {
            return 0;
        }
        // The matched filter's output is the symbol step times its own energy (`energy_q16`), so take that out.
        ((self.dev_num << 24) / (self.dev_den * self.energy_q16)).clamp(0, i32::MAX as i64) as i32
    }

    /// The same in hertz, when the caller knows what a sample is worth: `hz_per_lsb_q8` is hertz per input
    /// sample in Q8 (a full-scale sample is 32767 of them).
    pub fn deviation_hz(&self, hz_per_lsb_q8: i32) -> i32 {
        ((self.deviation_q8() as i64 * hz_per_lsb_q8 as i64) >> 16).clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }

    /// Mean magnitude of the symbol instants in input samples: the signal level the AGC sees. Zero until the
    /// first symbols arrive.
    pub fn level(&self) -> i32 {
        self.level
    }

    pub fn inverted(&self) -> bool {
        self.inverted
    }

    /// Flip the polarity: for a radio whose discriminator is inverted, or an operator's switch.
    pub fn set_inverted(&mut self, inverted: bool) {
        self.inverted = inverted;
    }

    /// Forget the filter, the level, the timing and the symbol count (the polarity setting stays).
    pub fn reset(&mut self) {
        *self = Demodulator::new(self.cfg);
    }

    /// One input sample through the matched filter: the delay line's contents convolved with the taps, in input
    /// sample units.
    #[inline]
    fn matched(&mut self, x: i16) -> i32 {
        self.ring[self.pos] = x;
        self.pos = if self.pos + 1 == self.taps.len() { 0 } else { self.pos + 1 };
        let n = self.taps.len();
        let mut acc = 0i64;
        // The entry about to be overwritten is the oldest, so the delay line is oldest first from `pos` on, then
        // from the start; each sample with the tap of its age (its lag in samples).
        let (newer, older) = self.ring[..n].split_at(self.pos);
        for (age, &v) in older.iter().chain(newer.iter()).enumerate() {
            acc += v as i64 * self.taps[age.min(n - 1)] as i64;
        }
        (acc >> 15) as i32
    }

    /// One input sample through the whole chain; `Some` when it completed a symbol.
    #[inline]
    fn sample(&mut self, x: i16) -> Option<Symbol> {
        let y = self.matched(x);

        // 2. DC: the mean of the first samples starts the tracker, which then runs on the symbol instants inside
        // the timing loop (the history keeps the raw output, so the subtraction happens after interpolating).
        if self.samples < DC_INIT_SAMPLES {
            self.dc_sum += y as i64;
            self.dc = (self.dc_sum / (self.samples as i64 + 1)) as i32;
        }

        // Keep it for the interpolator.
        self.hist[self.hist_pos] = y;
        self.hist_pos = (self.hist_pos + 1) & (HIST - 1);
        self.samples += 1;

        // 3. Timing: one sample further into the symbol.
        self.phase_q16 += 1 << 16;
        if self.phase_q16 >= self.step_q16 {
            self.phase_q16 -= self.step_q16;
            // The instant is `phase` samples behind this one; the cubic wants a sample on its far side, so the
            // symbol is computed on the next call, one sample later.
            self.pend_q = -(self.phase_q16 + (1 << 16));
            self.pend = true;
        }
        if !self.pend {
            return None;
        }
        self.pend = false;
        let q = self.pend_q;
        let sym_raw = self.interp(q);
        let mid_raw = self.interp(q - (self.step_q16 >> 1));

        // 4. DC, level and AGC, once per symbol: the DC on the raw value before it is used, the level on the
        // value after it.
        let sym_z = sym_raw - self.dc;
        let mid_z = mid_raw - self.dc;
        self.dc += sym_z >> DC_SYMBOL_SHIFT;
        let z2 = sym_z as i64 * sym_z as i64;
        if self.symbols >= LEVEL_SKIP_SYMBOLS {
            if self.symbols < LEVEL_AVERAGE_SYMBOLS {
                // The exact mean of the squares since the ramp: right from the first of them on.
                let n = (self.symbols - LEVEL_SKIP_SYMBOLS) as i64;
                self.ms = (self.ms * n + z2) / (n + 1);
            } else {
                self.ms += (z2 - self.ms) >> LEVEL_SLOW;
            }
            // The four levels are evenly spaced, so their mean square is 5 steps squared; the mean magnitude is
            // two steps, which is what the AGC aims at AGC_MEAN.
            let step = if self.ms > 0 { isqrt_u64(self.ms as u64 / 5) as i32 } else { LEVEL_GUESS / 2 };
            self.level = 2 * step;
        }
        let level = if self.level == 0 { LEVEL_GUESS } else { self.level };
        self.gain_q15 = ((AGC_MEAN << 15) / level).min(1 << 22);
        let sym = ((sym_z as i64 * self.gain_q15 as i64) >> 15).clamp(-32767, 32767) as i32;
        let mid = ((mid_z as i64 * self.gain_q15 as i64) >> 15).clamp(-32767, 32767) as i32;
        // Gardner: (y[k] - y[k-1]) * y[k-1/2]. It measures about 70 000 per sample of timing error, positive
        // when the instant is late, so both corrections are subtracted: a positive error shortens the step and
        // the next instant comes sooner.
        let d = (sym_z - self.prev_raw) as i64;
        self.prev_raw = sym_z;
        let e = (mid as i64 * ((d * self.gain_q15 as i64) >> 15)) >> 1;
        self.last_e = e.clamp(-(1 << 30), 1 << 30) as i32;
        // A slow leak (one part in 8192 per symbol) keeps a bias in the detector from walking the integrator
        // away: at ±100 ppm it costs a thousandth of the estimate, and it cannot follow a runaway.
        self.integ_q16 -= self.integ_q16 >> 13;
        let (kp, ki) = if self.symbols < GEAR_SYMBOLS {
            (TIMING_KP_FAST, TIMING_KI_FAST)
        } else {
            (TIMING_KP, TIMING_KI)
        };
        self.integ_q16 += ((e * ki) >> TIMING_KI_SHIFT) as i32;
        // The integrator is the symbol-rate estimate: bounded to PULL_IN_PERCENT. The proportional term is a
        // phase correction and may swing wider (SWING_PERCENT), which is what pulls a burst in.
        let pull = self.nominal_q16 * PULL_IN_PERCENT / 100;
        self.integ_q16 = self.integ_q16.clamp(-pull, pull);
        let step = self.nominal_q16 - ((e * kp) >> 16) as i32 - self.integ_q16;
        let swing = self.nominal_q16 * SWING_PERCENT / 100;
        self.step_q16 = step.clamp(self.nominal_q16 - swing, self.nominal_q16 + swing);
        // The rate measurement starts once the wide gear has done its work: the pull-in itself runs the
        // oscillator at other rates, and counting those in would bias the estimate.
        if self.symbols == GEAR_SYMBOLS {
            self.rate_samples = self.samples;
            self.rate_phase = self.phase_q16;
            self.rate_symbols = 0;
        } else if self.symbols > GEAR_SYMBOLS {
            self.rate_symbols += 1;
        }

        // 5. Slicer, and the deviation estimate from what it decided.
        let v = if self.inverted { -sym } else { sym };
        let out = Symbol { value: v.clamp(-32767, 32767) as i16, confidence: confidence(v) };
        let l = out.level() as i32;
        let zs = if self.inverted { -sym_z } else { sym_z };
        // Both averages carry eight fractional bits: with `level^2` only ever 1 or 9, an unscaled one-pole
        // average would move by less than one count per symbol and never converge.
        let num = (zs as i64 * l as i64) << 8;
        let den = ((l * l) as i64) << 8;
        if self.symbols == 0 {
            self.dev_num = num;
            self.dev_den = den;
        } else {
            self.dev_num += (num - self.dev_num) >> 6;
            self.dev_den += (den - self.dev_den) >> 6;
        }
        self.symbols += 1;
        Some(out)
    }

    /// Cubic (Catmull-Rom) interpolation of the post-DC matched filter output, at `q` samples before the newest
    /// sample (Q16.16, negative). The callers ask for between -2 and -1 samples (the symbol instant, caught one
    /// sample late so that the cubic has a sample on its far side) and down to a half symbol earlier.
    fn interp(&self, q: i32) -> i32 {
        let k = q >> 16; // floor, in samples
        let mu = (q - (k << 16)) as i64; // Q16 fraction
        let y0 = self.at(k - 1);
        let y1 = self.at(k);
        let y2 = self.at(k + 1);
        let y3 = self.at(k + 2);
        let a = y2 - y0;
        let b = 2 * y0 - 5 * y1 + 4 * y2 - y3;
        let c = 3 * (y1 - y2) + y3 - y0;
        let t = ((b + ((c * mu) >> 16)) * mu) >> 16;
        let t = ((a + t) * mu) >> 17;
        (y1 + t) as i32
    }

    /// The sample `p` positions before the newest one.
    #[inline]
    fn at(&self, p: i32) -> i64 {
        self.hist[((self.hist_pos as i32 - 1 + p) & (HIST as i32 - 1)) as usize] as i64
    }
}


/// Distance from the nearest decision boundary, Q8, saturating at 255.
#[inline]
fn confidence(v: i32) -> u8 {
    let a = v.unsigned_abs() as i32;
    let step = Symbol::SCALE as i32;
    let m = if a < 2 * step { a.min(2 * step - a) } else { a - 2 * step };
    m.clamp(0, 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Modulator, TxConfig};

    /// The matched filter against a plain f64 convolution of the same taps: the delay line, its wrap-around and
    /// the tap order, which is the one bit of indexing that is easy to get wrong.
    #[test]
    fn matched_filter_is_the_convolution() {
        let mut tx = Modulator::new(TxConfig::m17(48_000));
        let syms: [i8; 40] = core::array::from_fn(|i| ((i * 7 + i / 3) % 4) as i8 * 2 - 3);
        let mut audio = [0i16; 40 * 10 + 40];
        let mut w = tx.push(&syms, &mut audio);
        w += tx.flush(&mut audio[w..]);
        let taps = rrc::taps(Alpha::Rc05, 10, 4).unwrap();
        let mut rx = Demodulator::new(RxConfig::m17(48_000));
        assert_eq!(rx.taps, taps);
        for (i, &x) in audio[..w].iter().enumerate() {
            let got = rx.matched(x);
            let mut want = 0f64;
            for k in 0..taps.len() {
                if i >= k {
                    want += audio[i - k] as f64 * taps[k] as f64;
                }
            }
            want /= 32768.0;
            // Within two LSB: the accumulator truncates its 15 fractional bits and the taps are rounded.
            assert!((got as f64 - want).abs() <= 32.0, "sample {i}: {got} vs {want}");
        }
    }

    /// The Gardner detector's S-curve: the mean error for a known timing offset, in samples, with the signal
    /// normalized to Q8 (the level the loop works at). Its slope is what the loop gains are set from.
    #[test]
    fn gardner_slope() {
        let mut tx = Modulator::new(TxConfig::m17(48_000));
        let mut syms = [0i8; 400];
        let mut rng = 12345u32;
        for s in syms.iter_mut() {
            rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *s = ((rng >> 16) & 3) as i8 * 2 - 3;
        }
        let mut audio = [0i16; 400 * 10 + 40];
        let mut w = tx.push(&syms, &mut audio);
        w += tx.flush(&mut audio[w..]);
        let mut rx = Demodulator::new(RxConfig::m17(48_000));
        let mut y = std::vec::Vec::new();
        for &x in &audio[..w] {
            y.push(rx.matched(x));
        }
        // Normalize to the level the loop sees (Q8: mean |symbol| = 512).
        let peak = y.iter().map(|&v| v.abs()).max().unwrap() as f64;
        let scale = 512.0 / (peak / 3.0);
        let at = |p: f64| -> f64 {
            let k = p.floor();
            let mu = p - k;
            let g = |i: isize| -> f64 { *y.get(i as usize).unwrap_or(&0) as f64 * scale };
            let (y0, y1, y2, y3) = (g(k as isize - 1), g(k as isize), g(k as isize + 1), g(k as isize + 2));
            let a = y2 - y0;
            let b = 2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3;
            let c = 3.0 * (y1 - y2) + y3 - y0;
            y1 + 0.5 * mu * (a + mu * (b + mu * c))
        };
        for step in [-2.0, -1.5, -1.0, -0.5, -0.25, 0.0, 0.25, 0.5, 1.0, 1.5, 2.0] {
            let mut sum = 0f64;
            let mut sum2 = 0f64;
            let mut n = 0;
            let mut prev = at(80.0 + step);
            for k in 1..300 {
                let t = 80.0 + 10.0 * k as f64 + step;
                let s = at(t);
                let mid = at(t - 5.0);
                let e = mid * (s - prev);
                sum += e;
                sum2 += e * e;
                prev = s;
                n += 1;
            }
            let mean = sum / n as f64;
            let sd = (sum2 / n as f64 - mean * mean).sqrt();
            std::println!("offset {step:5}: mean e {mean:10.0} sd {sd:10.0}");
            // The S-curve: through the origin, about 70 000 per sample, and linear over a quarter symbol either
            // way. The loop's gains are set from the slope, so a change here is a change there.
            if step != 0.0 {
                let slope = mean / step;
                assert!(slope > 40_000.0 && slope < 120_000.0, "slope {slope} at offset {step}");
            }
            // Steepest near the centre (about 100 000 per sample) and saturating a sample out; 70 000 is the
            // average the loop's gains are written against.
            if step.abs() <= 1.0 {
                assert!((mean - 95_000.0 * step).abs() < 40_000.0, "mean {mean} at offset {step}");
            }
        }
    }




    /// The demodulator's RAM: the matched filter's delay line and the loop's state, which is what a caller has to
    /// find room for.
    #[test]
    fn size() {
        std::println!(
            "Demodulator {} bytes, Modulator {} bytes",
            core::mem::size_of::<Demodulator>(),
            core::mem::size_of::<crate::Modulator>()
        );
        assert!(core::mem::size_of::<Demodulator>() <= 512);
    }

    /// The interpolator at a whole sample is that sample, and half way between two it follows the cubic.
    #[test]
    fn interpolation_hits_the_samples() {
        let mut rx = Demodulator::new(RxConfig::m17(48_000));
        for i in 0..8 {
            rx.hist[i] = (i * 1000) as i32;
            rx.hist_pos = i + 1;
        }
        assert_eq!(rx.interp(0), 7000);
        assert_eq!(rx.interp(-1 << 16), 6000);
        assert_eq!(rx.interp(-3 << 16), 4000);
        // Half way between 5000 and 6000 with a straight line around them: the cubic is the straight line.
        rx.hist = [0; HIST];
        for i in 0..12 {
            rx.hist[i] = (i * 1000) as i32;
            rx.hist_pos = i + 1;
        }
        // Half way between the samples two and one back (9000 and 10 000): a straight line, which the cubic
        // reproduces exactly. That is the domain the demodulator asks in.
        assert!((rx.interp(-(3 << 15)) - 9500).abs() <= 1);
        assert_eq!(rx.interp(-2 << 16), 9000);
        assert_eq!(rx.interp(-1 << 16), 10000);
    }
}
