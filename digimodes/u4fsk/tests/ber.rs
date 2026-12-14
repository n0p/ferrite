//! Bit error rate against Eb/N0, over a simulated channel: the modulator's samples, white Gaussian noise added at
//! the receiver's input, the demodulator's hard decisions.
//!
//! The noise is calibrated as a real baseband signal's: with symbol rate `Rs` = 4800 symbols/s and two bits per
//! symbol, `Es = Ps / Rs` and `Eb = Es / 2`; a one-sided noise density `N0 = 2 sigma^2 / fs`. So
//! `Eb/N0 = Ps fs / (4 Rs sigma^2)` (`common::sigma_for_ebno`), with the noise white over the whole 24 or 48 kHz
//! band, as a discriminator's is. Every point uses a fixed seed, so these curves are the same on every run.
//!
//! The thresholds are the measured curves with room: a 4-level slicer on a discriminator's output has an
//! implementation loss of a couple of decibels against coherent 4-PAM theory (the matched filter is truncated at 8
//! or 12 symbols, the sampler jitters by a few per cent of a symbol, and the level estimate carries the noise it
//! averages), so 14 dB lands at 1e-4 to 1e-3 rather than 1e-6. The curves are monotonic and about 2 dB apart per
//! order of magnitude, which is what a working detector looks like.

mod common;

use common::*;
use u4fsk::{Alpha, DibitMap, RxConfig, TxConfig};

/// One point of the curve: symbols sent, bit errors, bits compared.
fn measure(alpha: Alpha, rate: u32, ebno_db: f64, symbols: usize, seed: u64) -> (usize, usize) {
    let tx_cfg = TxConfig { rate_hz: rate, alpha, span: if alpha == Alpha::Rc05 { 4 } else { 6 }, amp: 16_000 };
    let rx_cfg = RxConfig { rate_hz: rate, alpha, span: tx_cfg.span, inverted: false };
    let b = burst(tx_cfg, symbols, 192, seed);
    let ps = power(&b.audio[b.preamble * (rate as usize / 4800)..]);
    let sigma = sigma_for_ebno(ps, rate, 4800, ebno_db);
    let mut audio = b.audio.clone();
    add_noise(&mut audio, sigma, seed ^ 0x5DEE_CE66);
    let rx = demodulate(rx_cfg, &audio);
    payload_bit_errors(&b, &rx, DibitMap::M17)
}

#[test]
fn ber_curves() {
    for (alpha, rate) in [(Alpha::Rc05, 48_000u32), (Alpha::Rc05, 24_000), (Alpha::Rc02, 48_000), (Alpha::Rc02, 24_000)] {
        let mut last = 1.0;
        for ebno in [4.0, 6.0, 8.0, 10.0, 12.0, 14.0] {
            let (errors, bits) = measure(alpha, rate, ebno, 2000, 0x1234_5678);
            let ber = errors as f64 / bits as f64;
            std::println!("{alpha:?} {rate} Eb/N0 {ebno:4.1} dB: {errors} of {bits} bits, BER {ber:.2e}");
            // A 4-level slicer: 1e-2 at 10 dB and 1e-3 at 14 dB, with room for the seeds' luck.
            let bound = match ebno {
                4.0 => 0.12,
                6.0 => 0.06,
                8.0 => 0.03,
                10.0 => 0.015,
                12.0 => 0.006,
                _ => 0.004,
            };
            assert!(ber < bound, "{alpha:?} {rate} at {ebno} dB: BER {ber:.2e} over the bound {bound:.2e}");
            assert!(ber > 0.0, "{alpha:?} {rate} at {ebno} dB: no errors at all, the simulation is not noisy");
            // More signal, fewer errors: one order of magnitude per 2 dB is the shape of the curve.
            if ebno > 4.0 {
                assert!(ber <= last, "{alpha:?} {rate} at {ebno} dB: BER {ber:.2e} rose from {last:.2e}");
            }
            last = ber;
        }
    }
}

/// The same channel at the M17 symbol rate tolerance: a 100 ppm clock error costs a fraction of a decibel, not the
/// lock.
#[test]
fn ber_with_a_clock_error() {
    let (alpha, rate) = (Alpha::Rc05, 48_000u32);
    let tx_cfg = TxConfig { rate_hz: rate, alpha, span: 4, amp: 16_000 };
    let b = burst(tx_cfg, 2000, 192, 0x0BAD_F00D);
    let ps = power(&b.audio[1920..]);
    for (ppm, ebno) in [(0.0, 12.0), (100.0, 12.0), (-100.0, 12.0)] {
        let mut audio = resample(&b.audio, 1.0 + ppm * 1e-6, 0.0);
        let sigma = sigma_for_ebno(ps, rate, 4800, ebno);
        add_noise(&mut audio, sigma, 0xFEED);
        let rx = demodulate(RxConfig { rate_hz: rate, alpha, span: 4, inverted: false }, &audio);
        let (errors, bits) = payload_bit_errors(&b, &rx, DibitMap::M17);
        let ber = errors as f64 / bits as f64;
        std::println!("{ppm} ppm at {ebno} dB: {errors} of {bits}, BER {ber:.2e}");
        assert!(ber < 0.01, "{ppm} ppm at {ebno} dB: BER {ber:.2e}");
    }
}
