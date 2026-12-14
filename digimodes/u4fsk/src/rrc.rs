//! Root-raised-cosine pulse shaping: the taps both the modulator and the demodulator's matched filter use.
//!
//! The taps are Q15 and made at compile time by [`rrc_q15`], which needs nothing but [`udsp::trig`]'s `const` sine
//! and cosine, so each supported configuration is a `static` array in flash: no floating point runs on the radio.
//!
//! Normalisation: a run of one symbol level comes out of the modulator, and out of the matched filter, as that
//! level at the symbol instants. The taps at symbol spacing therefore sum to one (32768 in Q15); the sum over
//! *all* taps is `tps` times that, because the impulse response is sampled `tps` times per symbol.

use udsp::trig::{ccos, csin};

/// Symbols per second: 4800 for both M17 and DMR (M17 spec Part I §1.1; ETSI TS 102 361-1 §10.2).
pub const BAUD: u32 = 4800;

/// Sample rates the modem supports: 5 and 10 samples per symbol. M17 recommends upsampling by 10 (M17 spec
/// Part I §1.3).
pub const RATES: [u32; 2] = [24_000, 48_000];

/// Outer symbol (±3) deviation of M17 after the receive RRC (M17 spec Part I §1.2, Table 1.1).
pub const M17_OUTER_DEVIATION_HZ: u32 = 2_400;
/// Inner symbol (±1) deviation of M17 (M17 spec Part I §1.2, Table 1.1).
pub const M17_INNER_DEVIATION_HZ: u32 = 800;
/// Outer symbol (±3) deviation of DMR at the symbol centre: deviation index 0.27 (ETSI TS 102 361-1 §10.2).
pub const DMR_OUTER_DEVIATION_HZ: u32 = 1_944;
/// Inner symbol (±1) deviation of DMR: a third of the outer one, the four levels being evenly spaced.
pub const DMR_INNER_DEVIATION_HZ: u32 = 648;

/// Longest one-sided span the tables cover, in symbols.
pub const MAX_SPAN: usize = 6;

/// Longest tap table, at 10 samples per symbol and [`MAX_SPAN`] symbols each side.
pub const MAX_TAPS: usize = 2 * MAX_SPAN * 10 + 1;

/// Roll-off factor of the pulse-shaping filter: the one thing that differs between the two modes' physical
/// layers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alpha {
    /// α = 0.5, M17 (M17 spec Part I §1.3: "root-raised-cosine (alpha=0.5) shaping filter").
    Rc05,
    /// α = 0.2, DMR (ETSI TS 102 361-1 §10.2, 4FSK modulator: square-root raised cosine, roll-off 0.2).
    Rc02,
}

impl Alpha {
    /// The roll-off in hundredths, for tables and diagnostics.
    pub const fn percent(self) -> u32 {
        match self {
            Alpha::Rc05 => 50,
            Alpha::Rc02 => 20,
        }
    }

    const fn value(self) -> f64 {
        self.percent() as f64 / 100.0
    }
}

/// Root-raised-cosine impulse response at `taps_per_symbol` samples per symbol, `span` symbols each side of the
/// centre, Q15, normalised to a symbol-spaced sum of one.
///
/// `N` must be `2 * span * taps_per_symbol + 1`. Even taps are built on one side and mirrored: the response is
/// even, and evaluating both sides of the closed form separately rounds differently by an LSB.
///
/// The closed form is the standard one (the inverse transform of the root of a raised cosine),
/// `h(u) = [sin(pi u (1-a)) + 4 a u cos(pi u (1+a))] / [pi u (1 - (4 a u)^2)]` in symbol periods `u`, with the two
/// removable singularities handled explicitly at `u = 0` and `u = +-1/(4a)`; the derivation is textbook, the
/// constants here are only pi and the roll-off.
pub const fn rrc_q15<const N: usize>(alpha: Alpha, taps_per_symbol: usize, span: usize) -> [i16; N] {
    assert!(N == 2 * span * taps_per_symbol + 1, "N must be 2 * span * tps + 1");
    let a = alpha.value();
    let pi = core::f64::consts::PI;
    let mid = (N - 1) / 2;
    let mut h = [0f64; N];
    let mut n = 0;
    while n <= mid {
        // Time in symbol periods, negative on the left half.
        let u = (n as f64 - mid as f64) / taps_per_symbol as f64;
        let q = 4.0 * a * u;
        let v = if u == 0.0 {
            // h(0) = 1 - a + 4a/pi.
            1.0 - a + 4.0 * a / pi
        } else if q * q == 1.0 {
            // h(+-1/(4a)): the limit of the closed form, a/ sqrt(2) * [(1 + 2/pi) sin(pi/(4a)) + (1 - 2/pi) cos(...)].
            let x = pi / (4.0 * a);
            a / core::f64::consts::SQRT_2
                * ((1.0 + 2.0 / pi) * csin(x) + (1.0 - 2.0 / pi) * ccos(x))
        } else {
            let x = pi * u;
            (csin(x * (1.0 - a)) + q * ccos(x * (1.0 + a))) / (x * (1.0 - q * q))
        };
        h[n] = v;
        h[N - 1 - n] = v;
        n += 1;
    }
    // Scale so the largest tap fills Q15. The peak of the response is above one (1 - a + 4a/pi), so normalising
    // the symbol-spaced sum to one would overflow 16 bits; a constant symbol level then comes out at
    // `level * gain / 32768`, where `gain` is the sum of the taps at symbol spacing. Both users measure that sum
    // from the table (it is 0.88 * 32768 at alpha 0.5, 0.87 at 0.2).
    let mut peak = 0.0;
    let mut n = 0;
    while n <= mid {
        let a = if h[n] < 0.0 { -h[n] } else { h[n] };
        if a > peak {
            peak = a;
        }
        n += 1;
    }
    let mut out = [0i16; N];
    let mut n = 0;
    while n < N {
        let v = h[n] / peak * 32767.0;
        out[n] = if v >= 0.0 { (v + 0.5) as i16 } else { (v - 0.5) as i16 };
        n += 1;
    }
    out
}

/// Sum of the taps at symbol spacing, in Q15: what a constant symbol level comes out of the filter as, divided by
/// the level. Close to 0.88 * 32768 for the M17 pulse and 0.87 for DMR's, because the peak of a root-raised cosine
/// is above one and the table is scaled to put the peak at full scale.
pub fn gain(taps: &[i16], taps_per_symbol: usize, span: usize) -> i64 {
    let mut sum = 0i64;
    for k in 0..=2 * span {
        sum += taps[k * taps_per_symbol] as i64;
    }
    sum
}

/// Taps for (roll-off, samples per symbol, one-sided span in symbols), or `None` for a configuration without a
/// table. The four tables per rate are what a build carries; [`Alpha::Rc05`] with a span of 4 is the M17
/// specification's minimum of 8 symbols in all (81 taps at 48 000 samples/s).
pub fn taps(alpha: Alpha, taps_per_symbol: usize, span: usize) -> Option<&'static [i16]> {
    Some(match (alpha, taps_per_symbol, span) {
        (Alpha::Rc05, 5, 4) => &RC05_T5_S4,
        (Alpha::Rc05, 5, 6) => &RC05_T5_S6,
        (Alpha::Rc02, 5, 4) => &RC02_T5_S4,
        (Alpha::Rc02, 5, 6) => &RC02_T5_S6,
        (Alpha::Rc05, 10, 4) => &RC05_T10_S4,
        (Alpha::Rc05, 10, 6) => &RC05_T10_S6,
        (Alpha::Rc02, 10, 4) => &RC02_T10_S4,
        (Alpha::Rc02, 10, 6) => &RC02_T10_S6,
        _ => return None,
    })
}

/// Spans a configuration may ask for.
pub const SPANS: [u8; 2] = [4, 6];

static RC05_T5_S4: [i16; 41] = rrc_q15(Alpha::Rc05, 5, 4);
static RC05_T5_S6: [i16; 61] = rrc_q15(Alpha::Rc05, 5, 6);
static RC02_T5_S4: [i16; 41] = rrc_q15(Alpha::Rc02, 5, 4);
static RC02_T5_S6: [i16; 61] = rrc_q15(Alpha::Rc02, 5, 6);
static RC05_T10_S4: [i16; 81] = rrc_q15(Alpha::Rc05, 10, 4);
static RC05_T10_S6: [i16; 121] = rrc_q15(Alpha::Rc05, 10, 6);
static RC02_T10_S4: [i16; 81] = rrc_q15(Alpha::Rc02, 10, 4);
static RC02_T10_S6: [i16; 121] = rrc_q15(Alpha::Rc02, 10, 6);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_symmetric_and_normalised() {
        for alpha in [Alpha::Rc05, Alpha::Rc02] {
            for tps in [5, 10] {
                for span in SPANS {
                    let h = taps(alpha, tps, span as usize).unwrap();
                    assert_eq!(h.len(), 2 * span as usize * tps + 1);
                    for k in 0..h.len() / 2 {
                        assert_eq!(h[k], h[h.len() - 1 - k], "{alpha:?} tps {tps} span {span}: tap {k}");
                    }
                    // The peak is full scale; the symbol-spaced sum is one over the peak's height, and that is
                    // what a constant symbol level comes out as.
                    assert_eq!(h[h.len() / 2], 32767, "{alpha:?} tps {tps} span {span}");
                    // The symbol-spaced sum is one over the peak's height; truncating the pulse at a few
                    // symbols tilts it a little (0.1% at alpha 0.5, 2% at alpha 0.2 with 8 symbols), which the
                    // modulator measures and divides out and the demodulator's level tracker absorbs.
                    let sum = gain(h, tps, span as usize);
                    let h0 = 1.0 - alpha.value() + 4.0 * alpha.value() / core::f64::consts::PI;
                    let want = 32767.0 / h0;
                    assert!((sum as f64 - want).abs() < want / 30.0, "{alpha:?} tps {tps} span {span}: {sum} vs {want}");
                    // The truncated tail at +-span symbols: tiny for alpha 0.5, up to 3% of full scale for
                    // alpha 0.2 with 8 symbols (its tails decay as 1/t^3; a 12-symbol span halves it).
                    assert!(h[0].abs() <= 1200, "{alpha:?} tps {tps} span {span}: tail {}", h[0]);
                }
            }
        }
    }

    /// The two removable singularities of the closed form match the limit taken from either side.
    #[test]
    fn singular_values_are_continuous() {
        // alpha = 0.5 puts a tap exactly on t = +-T/(4a) when there are 10 samples per symbol.
        let h = rrc_q15::<81>(Alpha::Rc05, 10, 4);
        let mid = 40;
        // h(+-0.5T) from the closed form, and the same point approached from 1e-6 symbol periods away.
        let a = 0.5f64;
        let pi = core::f64::consts::PI;
        let x = pi / (4.0 * a);
        let special = a / core::f64::consts::SQRT_2 * ((1.0 + 2.0 / pi) * csin(x) + (1.0 - 2.0 / pi) * ccos(x));
        let near = |u: f64| {
            let q = 4.0 * a * u;
            let x = pi * u;
            (csin(x * (1.0 - a)) + q * ccos(x * (1.0 + a))) / (x * (1.0 - q * q))
        };
        let limit = (near(0.5 - 1e-9) + near(0.5 + 1e-9)) / 2.0;
        assert!((special - limit).abs() < 1e-6, "special {special} limit {limit}");
        // The table holds that value against the peak, to the LSB.
        let h0 = 1.0 - a + 4.0 * a / pi;
        let want = special / h0 * 32767.0;
        assert!((h[mid + 5] as f64 - want).abs() <= 1.5, "{} vs {want}", h[mid + 5]);
    }

    /// The pair of matched filters is a Nyquist pulse: at the symbol instants it is the symbol and nothing else.
    /// What is left is the truncation of the pulse's tails, so the test measures the intersymbol interference as
    /// the SNR it costs, `10 log10(1 + sum_k isi_k^2)` over the neighbouring symbols, and holds every table to a
    /// hundredth of a decibel.
    #[test]
    fn no_intersymbol_interference() {
        for alpha in [Alpha::Rc05, Alpha::Rc02] {
            for tps in [5, 10] {
                for span in SPANS {
                    let h = taps(alpha, tps, span as usize).unwrap();
                    let mut e = 0f64;
                    for &t in h {
                        e += (t as f64) * (t as f64);
                    }
                    let mut isi = 0f64;
                    let mut worst = 0f64;
                    for k in 1..=2 * span as usize {
                        let mut acc = 0f64;
                        for i in 0..h.len() {
                            let j = i + k * tps;
                            if j < h.len() {
                                acc += h[i] as f64 * h[j] as f64;
                            }
                        }
                        isi += (acc / e) * (acc / e);
                        worst = worst.max((acc / e).abs());
                    }
                    let loss_db = 10.0 * (1.0 + isi).log10();
                    std::println!("{alpha:?} tps {tps} span {span}: isi {isi:e} worst {worst:e} loss {loss_db:.4} dB");
                    assert!(loss_db < 0.01, "{alpha:?} tps {tps} span {span}: {loss_db} dB");
                }
            }
        }
    }
}
