//! Experimental M17 low-IF receive front end: a real 8 kHz IF at 48 kHz in, discriminator baseband at
//! [`crate::decoders::RATE_HZ`] out.
//!
//! The BK4829's mixer output (REG_47 route 4) is sampled on PA2 at [`crate::audio::ADC_HZ`] together with the
//! normal AF audio. The radio tunes the chip's LO 8 kHz *below* the signal, so the mixer output carries the
//! signal at +8 kHz (IF = carrier - LO): a positive carrier deviation moves the IF above 8 kHz. Mixing with the
//! 8 kHz NCO below (cos - j sin, i.e. `e^-j 2 pi 8000 n / 48000`, exactly fs/6) puts a signal at +8 kHz at DC
//! with positive deviation as a positive phase step. The companion image at -8 kHz lands at -16 kHz and is
//! rejected by the first low-pass before the 2:1 step to 24 kHz. Both signs (of the offset and the NCO) are
//! chosen from that arithmetic; M17's own receiver reads both baseband polarities anyway, but the hardware
//! convention should stay documented and deterministic.
//!
//! Chain, per ADC sample: DC removal -> 6-phase NCO to complex I/Q at 48 kHz -> 25-tap symmetric low-pass and
//! decimate 2:1 to 24 kHz complex -> 15-tap symmetric low-pass at 24 kHz -> phase-step discriminator
//! (`arg(z[n] conj(z[n-1]))`) via a polynomial atan2 (no libm) -> i16 samples. The two-stage complex FIR follows
//! the reference receiver's split (roughly 6.5 kHz channel filter at 48 kHz, then 4.4 kHz at 24 kHz) rather than
//! one wide filter, so the 48 kHz anti-alias filter can be short while the 24 kHz filter shapes the final
//! baseband. Full-scale i16 is the 24 kHz Nyquist deviation (+-12 kHz), so an M17 outer symbol's +-2.4 kHz is
//! about +-6550 counts (less the channel filter's roll-off near 3.6 kHz); the 4FSK demodulator's AGC takes it
//! from there.
//!
//! All arithmetic is f32 for the Cortex-M4F's FPU, no allocations, no tables read per sample outside the named
//! `static`s below (which the firmware's fast-flash audit keeps in zero-wait flash).

use core::f32::consts::{FRAC_PI_2, PI};

/// The IF frequency the hardware produces: the LO is tuned 8 kHz below the carrier.
pub const IF_HZ: u32 = 8_000;

/// Stage 1: 25-tap linear-phase Kaiser (beta 6.5) low-pass for 48 kHz, -6 dB at 6.5 kHz, unity DC.
/// Flat to 4 kHz (-0.50 dB), -6.0 dB at 6.5 kHz, -15.0 dB at 8 kHz, -41.8 dB at 10 kHz,
/// -72.5 dB at 12 kHz (the first alias fold after 2:1) and -80.8 dB at 16 kHz (the image of the real IF).
const TAPS_48K_LEN: usize = 25;
static TAPS_48K: [f32; TAPS_48K_LEN] = [
    -0.000_176_492_57,
    6.316_788e-5,
    0.001_896_319_4,
    0.004_784_933,
    0.004_440_389,
    -0.004_813_44,
    -0.022_132_34,
    -0.033_243_056,
    -0.014_649_59,
    0.048_780_48,
    0.145_172_6,
    0.234_436_48,
    0.270_881_12,
    0.234_436_48,
    0.145_172_6,
    0.048_780_48,
    -0.014_649_59,
    -0.033_243_056,
    -0.022_132_34,
    -0.004_813_44,
    0.004_440_389,
    0.004_784_933,
    0.001_896_319_4,
    6.316_788e-5,
    -0.000_176_492_57,
];

/// Stage 2: 15-tap linear-phase Kaiser (beta 6.0) low-pass for 24 kHz complex baseband, -6 dB at 4.4 kHz,
/// unity DC. -0.24 dB at 2 kHz, -1.5 dB at 3 kHz, -4.7 dB at 4 kHz, -18.9 dB at 6 kHz, -35.2 dB at 7 kHz,
/// -63.2 dB at 8 kHz and -69.6 dB at 12 kHz. With stage 1 the cascade is -4.7 dB at 4 kHz and -23 dB at 6 kHz.
const TAPS_24K_LEN: usize = 15;
static TAPS_24K: [f32; TAPS_24K_LEN] = [
    0.000_661_767_67,
    0.002_437_312_6,
    -0.006_361_316_4,
    -0.029_968_579,
    -0.019_394_059,
    0.094_221_45,
    0.275_010_7,
    0.366_785_4,
    0.275_010_7,
    0.094_221_45,
    -0.019_394_059,
    -0.029_968_579,
    -0.006_361_316_4,
    0.002_437_312_6,
    0.000_661_767_67,
];

/// cos(2 pi n / 6) and -sin(2 pi n / 6), n = 0..5: the 8 kHz NCO at 48 kHz (fs / 6) needs no trig.
static NCO_COS: [f32; 6] = [1.0, 0.5, -0.5, -1.0, -0.5, 0.5];
static NCO_NSIN: [f32; 6] = [0.0, -0.866_025_4, -0.866_025_4, 0.0, 0.866_025_4, 0.866_025_4];

/// 32767 / pi: phase step in radians to the i16 output (full scale at +-pi per sample).
const SCALE: f32 = 10_430.378; // 32767 / pi

/// Two complex FIR delay lines: 25 + 15 complex f32 samples (320 bytes), plus the DC, NCO and discriminator state.
pub struct IfDemod {
    hi48: [f32; TAPS_48K_LEN],
    hq48: [f32; TAPS_48K_LEN],
    at48: u8,
    hi24: [f32; TAPS_24K_LEN],
    hq24: [f32; TAPS_24K_LEN],
    at24: u8,
    /// Inputs since the last 24 kHz output (every second ADC sample).
    phase: u8,
    /// NCO phase, 0..5.
    nco: u8,
    /// Running mean (DC), Q16 of an ADC count: a one-pole average over 2,048 samples (43 ms), as the normal decimator.
    dc_q16: i32,
    primed: bool,
    /// The previous complex baseband sample after the second low-pass, for the phase step.
    prev_i: f32,
    prev_q: f32,
}

impl Default for IfDemod {
    fn default() -> Self {
        Self::new()
    }
}

impl IfDemod {
    pub const fn new() -> Self {
        IfDemod {
            hi48: [0.0; TAPS_48K_LEN],
            hq48: [0.0; TAPS_48K_LEN],
            at48: 0,
            hi24: [0.0; TAPS_24K_LEN],
            hq24: [0.0; TAPS_24K_LEN],
            at24: 0,
            phase: 0,
            nco: 0,
            dc_q16: 2048 << 16,
            primed: false,
            prev_i: 0.0,
            prev_q: 0.0,
        }
    }

    /// Start again with empty filters, DC and discriminator state (a new capture, decoder or tune).
    pub fn reset(&mut self) {
        for k in 0..TAPS_48K_LEN {
            self.hi48[k] = 0.0;
            self.hq48[k] = 0.0;
        }
        for k in 0..TAPS_24K_LEN {
            self.hi24[k] = 0.0;
            self.hq24[k] = 0.0;
        }
        self.at48 = 0;
        self.at24 = 0;
        self.phase = 0;
        self.nco = 0;
        self.dc_q16 = 2048 << 16;
        self.primed = false;
        self.prev_i = 0.0;
        self.prev_q = 0.0;
    }

    /// One ADC sample (0-4095) in, one 24 kHz i16 discriminator sample out every second call.
    pub fn push(&mut self, adc: u16, mut out: impl FnMut(i16)) {
        // DC removal, as the normal decimator: the ADC's 12 bits become the top of a 16-bit sample.
        let x = (adc as i32) << 16;
        if !self.primed {
            (self.dc_q16, self.primed) = (x, true);
        }
        self.dc_q16 += (x - self.dc_q16) >> 11;
        let s = ((x - self.dc_q16) >> 12).clamp(-32768, 32767) as f32;
        let p = self.nco as usize;
        self.nco = if p == 5 { 0 } else { self.nco + 1 };

        // Stage 1: mix to complex baseband at 48 kHz and low-pass (25 taps, ~6.5 kHz).
        self.hi48[self.at48 as usize] = s * NCO_COS[p];
        self.hq48[self.at48 as usize] = s * NCO_NSIN[p];
        self.at48 = if self.at48 as usize + 1 == TAPS_48K_LEN { 0 } else { self.at48 + 1 };
        // The ring's oldest sample is at `at48`.
        let (mut ai, mut aq) = (0.0f32, 0.0f32);
        let mut j = self.at48 as usize;
        for &t in TAPS_48K.iter() {
            ai += t * self.hi48[j];
            aq += t * self.hq48[j];
            j = if j + 1 == TAPS_48K_LEN { 0 } else { j + 1 };
        }

        self.phase += 1;
        if self.phase < 2 {
            return;
        }
        self.phase = 0;

        // 2:1 decimation to 24 kHz complex, then stage 2 low-pass (15 taps, ~4.4 kHz).
        self.hi24[self.at24 as usize] = ai;
        self.hq24[self.at24 as usize] = aq;
        self.at24 = if self.at24 as usize + 1 == TAPS_24K_LEN { 0 } else { self.at24 + 1 };
        let (mut bi, mut bq) = (0.0f32, 0.0f32);
        let mut j = self.at24 as usize;
        for &t in TAPS_24K.iter() {
            bi += t * self.hi24[j];
            bq += t * self.hq24[j];
            j = if j + 1 == TAPS_24K_LEN { 0 } else { j + 1 };
        }

        let dot = bi * self.prev_i + bq * self.prev_q;
        let cross = bq * self.prev_i - bi * self.prev_q;
        self.prev_i = bi;
        self.prev_q = bq;
        let y = (atan2_approx(cross, dot) * SCALE).clamp(-32768.0, 32767.0) as i16;
        out(y);
    }
}

/// Fast atan2 (f32), a minimax odd polynomial on |r| <= 1 with octant reduction (max error about 6e-4 rad).
/// Avoids libm's atan2f and works with the FPU's divide.
#[inline]
fn atan2_approx(y: f32, x: f32) -> f32 {
    let ax = if x < 0.0 { -x } else { x };
    let ay = if y < 0.0 { -y } else { y };
    if ax == 0.0 && ay == 0.0 {
        return 0.0;
    }
    let mut a = if ax >= ay {
        let z = atan_small(ay / ax);
        if x < 0.0 {
            PI - z
        } else {
            z
        }
    } else {
        let z = atan_small(ax / ay);
        if x < 0.0 {
            FRAC_PI_2 + z
        } else {
            FRAC_PI_2 - z
        }
    };
    if y < 0.0 {
        a = -a;
    }
    a
}

#[inline]
fn atan_small(r: f32) -> f32 {
    let r2 = r * r;
    // Cubic minimax on [0, 1]: max error 6e-4 rad (2 Hz of deviation at 24 kHz), far under a symbol step.
    r * (0.995_354 + r2 * (-0.288_679 + r2 * 0.079_331))
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    /// Real IF tone at `IF_HZ + offset_hz`, `amp` ADC counts peak, through the demod; returns the settled
    /// samples (after the filters and DC tracker have filled).
    fn tone(offset_hz: f32, amp: f32) -> Vec<i16> {
        let mut d = IfDemod::new();
        let mut out = Vec::new();
        let n = 4800;
        for i in 0..n {
            let ph = 2.0 * core::f64::consts::PI * (IF_HZ as f64 + offset_hz as f64) * i as f64 / crate::audio::ADC_HZ as f64;
            let adc = (2048.0 + amp * (ph.cos() as f32)).round() as u16;
            d.push(adc, |x| out.push(x));
        }
        out.split_off(out.len() / 2)
    }

    fn mean(x: &[i16]) -> f32 {
        x.iter().map(|&v| v as f32).sum::<f32>() / x.len() as f32
    }

    /// Magnitude response of a real-tap FIR at `hz`, `fs` (symmetric taps, phase ignored).
    fn response(taps: &[f32], hz: f32, fs: f32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (k, &t) in taps.iter().enumerate() {
            let ph = -2.0 * core::f64::consts::PI * hz as f64 * k as f64 / fs as f64;
            re += t as f64 * ph.cos();
            im += t as f64 * ph.sin();
        }
        (re * re + im * im).sqrt() as f32
    }

    /// The cascade response at a 24 kHz baseband frequency: stage 1 at 48 kHz times stage 2 at 24 kHz.
    fn cascade(hz: f32) -> f32 {
        response(&TAPS_48K, hz, 48_000.0) * response(&TAPS_24K, hz, 24_000.0)
    }

    /// A positive IF offset (above 8 kHz) is a positive discriminator step; negative the other way. A 1 kHz
    /// offset is 32767 * 2 * 1000 / 24000 = 2731 counts at full scale.
    #[test]
    fn tone_polarity_and_scale() {
        let up = mean(&tone(1_000.0, 1000.0));
        let down = mean(&tone(-1_000.0, 1000.0));
        let zero = mean(&tone(0.0, 1000.0));
        std::println!("1 kHz: +{up} {down}, zero {zero}");
        assert!((up - 2_731.0).abs() < 150.0, "up {up}");
        assert!((down + 2_731.0).abs() < 150.0, "down {down}");
        assert!(zero.abs() < 30.0, "zero {zero}");
    }

    /// Frequencies across M17's band pass: 4 kHz is near the top of the 4FSK shaping. The discriminator's
    /// phase-step gain is amplitude-invariant, so a tone that survives the cascade comes out at its true
    /// deviation; the cascade response at 4 kHz is still over half amplitude (-4.7 dB).
    #[test]
    fn passband_to_4k() {
        for hz in [500.0, 1000.0, 2000.0, 3000.0, 4000.0] {
            let got = mean(&tone(hz, 1000.0));
            let want = 32767.0 * 2.0 * hz / 24_000.0;
            let g = got / want;
            std::println!("{hz} Hz gain {g:.3}, cascade amplitude {:.3}", cascade(hz));
            assert!((0.88..1.02).contains(&g), "{hz} Hz gain {g}");
        }
        assert!(cascade(4_000.0) > 0.55, "4 kHz cascade gain {}", cascade(4_000.0));
    }

    /// Stage 1 stops the alias fold at 12 kHz and the real IF's image at 16 kHz; stage 2 stops the
    /// out-of-band baseband above its 4.4 kHz cutoff.
    #[test]
    fn stopband_above_8k() {
        let h1 = |hz| response(&TAPS_48K, hz, 48_000.0);
        let h2 = |hz| response(&TAPS_24K, hz, 24_000.0);
        assert!(h1(4_000.0) > 0.9 && (h1(6_500.0) - 0.5).abs() < 0.03, "stage 1 passband 4k/6.5k: {} {}", h1(4_000.0), h1(6_500.0));
        assert!(h1(12_000.0) < 0.002, "12 kHz alias fold: {}", h1(12_000.0));
        assert!(h1(16_000.0) < 0.001, "16 kHz image: {}", h1(16_000.0));
        assert!(h2(3_000.0) > 0.8 && (h2(4_400.0) - 0.5).abs() < 0.03, "stage 2 passband 3k/4.4k: {} {}", h2(3_000.0), h2(4_400.0));
        assert!(h2(8_000.0) < 0.002, "stage 2 8 kHz: {}", h2(8_000.0));
        assert!(h2(10_000.0) < 0.001, "stage 2 10 kHz: {}", h2(10_000.0));
        assert!(cascade(8_000.0) < 0.001, "cascade 8 kHz: {}", cascade(8_000.0));
    }

    #[test]
    fn atan2_matches_quadrants() {
        let s = 0.707_106_77f32;
        let cases = [(1.0, 1.0, PI / 4.0), (1.0, -1.0, 3.0 * PI / 4.0), (-1.0, -1.0, -3.0 * PI / 4.0), (1.0, 0.0, FRAC_PI_2), (-1.0, 0.0, -FRAC_PI_2)];
        for (y, x, want) in cases {
            assert!((atan2_approx(y * s, x * s) - want).abs() < 1e-3, "({y},{x}) -> {}", atan2_approx(y * s, x * s));
        }
        assert_eq!(atan2_approx(0.0, 0.0), 0.0);
    }
}
