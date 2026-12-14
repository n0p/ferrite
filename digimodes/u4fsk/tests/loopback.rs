//! The modem against itself: every supported configuration, a clean burst, then the things a radio does to it —
//! an inverted discriminator, a frequency error, a clock that is not quite 4800, a volume control.

mod common;

use common::*;
use u4fsk::{Alpha, DibitMap, Modulator, RxConfig, Symbol, TxConfig};

const ALPHAS: [Alpha; 2] = [Alpha::Rc05, Alpha::Rc02];
const RATES: [u32; 2] = [24_000, 48_000];
const SPANS: [u8; 2] = [4, 6];

fn configs() -> impl Iterator<Item = (TxConfig, RxConfig)> {
    ALPHAS.into_iter().flat_map(move |alpha| {
        RATES.into_iter().flat_map(move |rate| {
            SPANS.into_iter().map(move |span| {
                (
                    TxConfig { rate_hz: rate, alpha, span, amp: 16_000 },
                    RxConfig { rate_hz: rate, alpha, span, inverted: false },
                )
            })
        })
    })
}

/// Every configuration, a preamble and 600 random symbols: after the preamble, no symbol may be wrong.
#[test]
fn loopback_every_configuration() {
    for (tx_cfg, rx_cfg) in configs() {
        let b = burst(tx_cfg, 600, 192, 11);
        let rx = demodulate(rx_cfg, &b.audio);
        let (off, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble);
        assert_eq!(errors, 0, "{tx_cfg:?}: {errors} of {compared} wrong, offset {off}");
        // The loop's rate estimate settles on zero (both ends run at exactly 4800), and the deviation estimate
        // on the modulator's one symbol step, amp/3 = 5333, to a few per cent.
        assert!(rx.clock_ppm.abs() < 500, "{tx_cfg:?}: clock {} ppm", rx.clock_ppm);
        let step = rx.deviation_q8 / 256;
        assert!((step - 5333).abs() < 5333 / 10, "{tx_cfg:?}: deviation {step}");
        // Soft values: outer symbols near ±768, inner near ±256, and confident.
        let mean_conf: u32 = rx.symbols[b.preamble..].iter().map(|s| s.confidence as u32).sum::<u32>()
            / (rx.symbols.len() - b.preamble) as u32;
        assert!(mean_conf > 150, "{tx_cfg:?}: mean confidence {mean_conf}");
        // The mean soft value of each level sits on its nominal Q8 level (−768, −256, 256, 768) to within a
        // fifth: the spread around it is the pulse's truncated tails and the sampler's jitter.
        for level in [-3i32, -1, 1, 3] {
            let mut sum = 0i64;
            let mut n = 0i64;
            for s in &rx.symbols[b.preamble..] {
                if s.level() as i32 == level {
                    sum += s.value as i64;
                    n += 1;
                }
            }
            assert!(n > 50, "{tx_cfg:?}: only {n} symbols at level {level}");
            let mean = sum / n;
            let want = 3 * level * Symbol::SCALE as i32 / 3;
            assert!(
                (mean - want as i64).abs() < (want as i64).abs() / 5,
                "{tx_cfg:?}: level {level} averages {mean}, want {want}"
            );
        }
    }
}

/// An inverted discriminator: the whole waveform negated. The setting, not the signal, has to say so — a receiver
/// cannot tell (M17 spec Part I §1.5) — and with it every symbol comes back.
#[test]
fn polarity_is_a_setting() {
    for (tx_cfg, mut rx_cfg) in configs() {
        let b = burst(tx_cfg, 400, 192, 12);
        let mut audio = b.audio.clone();
        scale(&mut audio, -1, 1);
        // Wrong setting: the symbols come back inverted, which is a burst of errors.
        let wrong = demodulate(rx_cfg, &audio);
        let (_, errors, _) = align(&b.symbols, &wrong.symbols, b.preamble);
        assert!(errors > 100, "{tx_cfg:?}: an inverted burst decoded with the wrong polarity");
        // Right setting.
        rx_cfg.inverted = true;
        let right = demodulate(rx_cfg, &audio);
        let (_, errors, compared) = align(&b.symbols, &right.symbols, b.preamble);
        assert_eq!(errors, 0, "{tx_cfg:?}: {errors} of {compared} wrong with the polarity flipped");
        // The soft values come out the right way up, not just the decisions.
        let (off, _, _) = align(&b.symbols, &right.symbols, b.preamble);
        let mut agreeing = 0;
        let mut total = 0;
        for (i, s) in right.symbols.iter().enumerate().skip(b.preamble) {
            let j = i as isize + off;
            if j < 0 || j >= b.symbols.len() as isize {
                continue;
            }
            total += 1;
            if s.value.signum() == b.symbols[j as usize].signum() as i16 {
                agreeing += 1;
            }
        }
        assert!(agreeing * 10 > total * 9, "{tx_cfg:?}: {agreeing} of {total} soft values point the wrong way");
    }
}

/// A frequency error on the air is a constant on the discriminator's output: a third of a symbol step, either way.
/// That is 800 Hz for M17, inside its +-1 kHz carrier tolerance (M17 spec Part I §1.5).
#[test]
fn frequency_error_is_a_dc_offset() {
    for (tx_cfg, rx_cfg) in configs() {
        for dc in [-5333 / 3, 5333 / 3] {
            let b = burst(tx_cfg, 400, 192, 13);
            let mut audio = b.audio.clone();
            add_dc(&mut audio, dc);
            let rx = demodulate(rx_cfg, &audio);
            let (_, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble);
            assert_eq!(errors, 0, "{tx_cfg:?} dc {dc}: {errors} of {compared} wrong");
        }
    }
}

/// Volume: a quarter and full scale. The level tracker and the AGC make the slicer's thresholds independent of it.
#[test]
fn level_does_not_matter() {
    for (tx_cfg, rx_cfg) in configs() {
        for (num, den) in [(1, 4), (1, 1)] {
            let b = burst(tx_cfg, 400, 192, 14);
            let mut audio = b.audio.clone();
            scale(&mut audio, num, den);
            let rx = demodulate(rx_cfg, &audio);
            let (_, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble);
            assert_eq!(errors, 0, "{tx_cfg:?} gain {num}/{den}: {errors} of {compared} wrong");
        }
    }
}

/// The burst can start at any sampling phase. A quarter symbol early and a quarter symbol late are the worst
/// cases the timing loop has to pull in from; the preamble is what it pulls in on.
#[test]
fn timing_offset_of_a_quarter_symbol() {
    for (tx_cfg, rx_cfg) in configs() {
        let tps = (tx_cfg.rate_hz / 4800) as f64;
        for quarter in [-0.25, 0.0, 0.25] {
            let b = burst(tx_cfg, 600, 192, 15);
            let audio = resample(&b.audio, 1.0, quarter * tps);
            let rx = demodulate(rx_cfg, &audio);
            let (_, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble);
            assert_eq!(errors, 0, "{tx_cfg:?} at {quarter} symbol: {errors} of {compared} wrong");
        }
    }
}

/// A clock that is not quite 4800: M17 allows +-100 ppm (Part I §1.5), and the loop should read the offset back.
#[test]
fn clock_offset_of_a_hundred_ppm() {
    for (tx_cfg, rx_cfg) in configs() {
        for ppm in [-100.0, 100.0] {
            let b = burst(tx_cfg, 600, 192, 16);
            // A transmitter 100 ppm fast sends its symbols 100 ppm closer together: resample with step < 1.
            let audio = resample(&b.audio, 1.0 + ppm * 1e-6, 0.0);
            let rx = demodulate(rx_cfg, &audio);
            let (_, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble);
            assert_eq!(errors, 0, "{tx_cfg:?} at {ppm} ppm: {errors} of {compared} wrong");
            let got = rx.clock_ppm as f64;
            assert!((got - ppm).abs() < 60.0, "{tx_cfg:?}: clock reads {got} ppm for {ppm} ppm");
        }
    }
}

/// Dibits through the modulator's map and back out of the demodulator's hard decisions.
#[test]
fn dibits_round_trip() {
    let map = DibitMap::M17;
    assert_eq!(map, DibitMap::DMR, "the two protocols' maps are the same four levels in the same order");
    for (tx_cfg, rx_cfg) in configs() {
        let mut rng = Rng::new(17);
        let mut dibits: Vec<u8> = preamble(192, true).iter().map(|&s| map.dibit(s).unwrap()).collect();
        dibits.extend((0..600).map(|_| rng.dibit()));
        let mut tx = Modulator::new(tx_cfg);
        let tps = tx.samples_per_symbol();
        let mut audio = vec![0i16; dibits.len() * tps + tx.tail_samples()];
        let mut w = tx.push_dibits(&dibits, map, &mut audio);
        w += tx.flush(&mut audio[w..]);
        audio.truncate(w);
        let rx = demodulate(rx_cfg, &audio);
        // The modulator runs `span` symbols behind: find the shift by the dibits themselves.
        let mut best = (0isize, usize::MAX);
        for off in -40isize..=40 {
            let mut wrong = 0;
            for (i, s) in rx.symbols.iter().enumerate().skip(192) {
                let j = i as isize + off;
                if j < 0 || j >= dibits.len() as isize {
                    continue;
                }
                if s.dibit(map) != Some(dibits[j as usize]) {
                    wrong += 1;
                }
            }
            if wrong < best.1 {
                best = (off, wrong);
            }
        }
        // One symbol in the payload of 792 may land on a threshold; the rest must be exact.
        assert!(best.1 * 200 < dibits.len(), "{tx_cfg:?}: offset {} with {} wrong dibits", best.0, best.1);
    }
}

/// Blocks: the same symbols come out however the samples are handed over, one at a time or all at once.
#[test]
fn block_size_does_not_matter() {
    let (tx_cfg, rx_cfg) = (TxConfig::m17(48_000), RxConfig::m17(48_000));
    let b = burst(tx_cfg, 300, 192, 18);
    let whole = demodulate(rx_cfg, &b.audio);
    for chunk in [1usize, 7, 160, 1000] {
        let mut rx: u4fsk::Demodulator = u4fsk::Demodulator::new(rx_cfg);
        let mut got = Vec::new();
        for block in b.audio.chunks(chunk) {
            let mut out = vec![Symbol { value: 0, confidence: 0 }; rx.max_symbols(block.len())];
            let n = rx.push(block, &mut out);
            got.extend_from_slice(&out[..n]);
        }
        assert_eq!(got, whole.symbols, "chunk {chunk}");
    }
    // And the callback form is the same stream.
    let mut rx = u4fsk::Demodulator::new(rx_cfg);
    let mut got = Vec::new();
    for block in b.audio.chunks(333) {
        rx.push_each(block, |s| got.push(s));
    }
    assert_eq!(got, whole.symbols);
}

/// Silence and noise: nothing crashes, nothing locks, and the statistics are honest about it.
#[test]
fn silence_and_noise() {
    let cfg = RxConfig::m17(48_000);
    for (name, fill) in [("silence", 0i16), ("full scale", 20_000), ("tiny", 3)] {
        let mut samples = vec![0i16; 48_000];
        let mut rng = Rng::new(19);
        for s in samples.iter_mut() {
            *s = (rng.next_u64() as i32 % (2 * fill as i32 + 1) - fill as i32) as i16;
        }
        let rx = demodulate(cfg, &samples);
        // One symbol per ten samples, give or take the loop running wide on noise.
        assert!((4700..=5052).contains(&rx.symbols.len()), "{name}: {} symbols", rx.symbols.len());
        // Noise gives levels, but no lock: the rate estimate is whatever the loop made of it, and only has to
        // stay inside the loop's own pull-in range.
        assert!(rx.clock_ppm.abs() <= 10_000, "{name}: clock {} ppm", rx.clock_ppm);
        assert!(rx.deviation_q8 >= 0);
    }
}

/// A burst that is already in progress (the receiver starts mid-transmission) still decodes: the first symbols
/// are damage, the rest are not.
#[test]
fn joining_mid_burst() {
    let (tx_cfg, rx_cfg) = (TxConfig::m17(48_000), RxConfig::m17(48_000));
    let b = burst(tx_cfg, 400, 192, 20);
    let rx = demodulate(rx_cfg, &b.audio[19 * 10..]);
    let (_, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble + 40);
    assert_eq!(errors, 0, "{errors} of {compared} wrong after the first 40 symbols");
}
