//! Shared test gear: a deterministic noise source, whole bursts (preamble, payload, the modulator's tail), the
//! demodulator with its statistics, alignment of the demodulated symbols with the transmitted ones, and the
//! pieces the timing and noise tests need.
//!
//! Each of the integration tests is its own crate and uses a different part of this, so the unused ones are
//! expected.
#![allow(dead_code)]

use u4fsk::{Demodulator, DibitMap, Modulator, RxConfig, Symbol, TxConfig};

/// xorshift64*, so a test's noise and symbols are the same on every run and every machine.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A level from −3 to +3, evenly likely.
    pub fn symbol(&mut self) -> i8 {
        2 * (self.next_u64() % 4) as i8 - 3
    }

    /// A dibit, 0 to 3, evenly likely.
    pub fn dibit(&mut self) -> u8 {
        (self.next_u64() % 4) as u8
    }

    /// Standard normal, Box-Muller.
    pub fn normal(&mut self) -> f64 {
        let u1 = (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
        let u2 = (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
        (-2.0 * u1.max(1e-300).ln()).sqrt() * (core::f64::consts::TAU * u2).cos()
    }
}

/// A whole transmission: an alternating ±3 preamble (as both protocols send, so a receiver has something to lock
/// to), then random payload symbols, then the modulator's tail.
pub struct Burst {
    pub symbols: Vec<i8>,
    pub audio: Vec<i16>,
    /// Symbols of preamble at the front.
    pub preamble: usize,
}

/// The preamble M17 and DMR both send: alternating outer symbols at the symbol rate.
pub fn preamble(n: usize, positive_first: bool) -> Vec<i8> {
    (0..n).map(|i| if (i % 2 == 0) == positive_first { 3 } else { -3 }).collect()
}

/// Modulate `payload` random symbols behind a preamble of `preamble` symbols.
pub fn burst(cfg: TxConfig, payload: usize, preamble_len: usize, seed: u64) -> Burst {
    let mut rng = Rng::new(seed);
    let mut symbols = preamble(preamble_len, true);
    symbols.extend((0..payload).map(|_| rng.symbol()));
    let audio = modulate(cfg, &symbols);
    Burst { preamble: preamble_len, symbols, audio }
}

/// A whole burst from the given symbols: the modulator's samples plus its tail.
pub fn modulate(cfg: TxConfig, syms: &[i8]) -> Vec<i16> {
    let mut tx = Modulator::new(cfg);
    let tps = tx.samples_per_symbol();
    let mut out = vec![0i16; syms.len() * tps + tx.tail_samples()];
    let mut w = tx.push(syms, &mut out);
    w += tx.flush(&mut out[w..]);
    out.truncate(w);
    out
}

/// The demodulator's side of the story.
pub struct Rx {
    pub symbols: Vec<Symbol>,
    pub clock_ppm: i32,
    pub level: i32,
    pub deviation_q8: i32,
}

/// Demodulate a whole burst, keeping the statistics at the end of it.
pub fn demodulate(cfg: RxConfig, samples: &[i16]) -> Rx {
    let mut rx = Demodulator::new(cfg);
    let mut out = vec![Symbol { value: 0, confidence: 0 }; rx.max_symbols(samples.len())];
    let n = rx.push(samples, &mut out);
    out.truncate(n);
    Rx { symbols: out, clock_ppm: rx.clock_ppm(), level: rx.level(), deviation_q8: rx.deviation_q8() }
}

/// How many symbols the demodulator's stream is shifted against the transmitted one, found by trying them all:
/// the offset with the fewest level errors after `skip` symbols. Returns (offset, errors, compared).
pub fn align(tx: &[i8], rx: &[Symbol], skip: usize) -> (isize, usize, usize) {
    let mut best = (0isize, usize::MAX, 0usize);
    for off in -40isize..=40 {
        let mut errors = 0;
        let mut compared = 0;
        for (i, s) in rx.iter().enumerate().skip(skip) {
            let j = i as isize + off;
            if j < 0 || j >= tx.len() as isize {
                continue;
            }
            compared += 1;
            if s.level() != tx[j as usize] {
                errors += 1;
            }
        }
        if compared > 0 && errors < best.1 {
            best = (off, errors, compared);
        }
    }
    best
}

/// Symbol errors in the payload: everything after the preamble, aligned by [`align`], as (errors, compared).
pub fn payload_errors(b: &Burst, rx: &Rx) -> (usize, usize) {
    let (off, errors, compared) = align(&b.symbols, &rx.symbols, b.preamble);
    let _ = off;
    (errors, compared)
}

/// Bit errors of the payload under `map`, as (errors, bits).
pub fn payload_bit_errors(b: &Burst, rx: &Rx, map: DibitMap) -> (usize, usize) {
    let (off, _, _) = align(&b.symbols, &rx.symbols, b.preamble);
    let (mut errors, mut bits) = (0, 0);
    for (i, s) in rx.symbols.iter().enumerate().skip(b.preamble) {
        let j = i as isize + off;
        if j < 0 || j >= b.symbols.len() as isize {
            continue;
        }
        let a = b.symbols[j as usize];
        let bb = s.level();
        bits += 2;
        match (map.dibit(a), map.dibit(bb)) {
            (Some(x), Some(y)) => errors += (x ^ y).count_ones() as usize,
            _ => errors += 2,
        }
    }
    (errors, bits)
}

/// Add white Gaussian noise of the given standard deviation per sample.
pub fn add_noise(samples: &mut [i16], sigma: f64, seed: u64) {
    let mut rng = Rng::new(seed);
    for s in samples.iter_mut() {
        let v = *s as f64 + sigma * rng.normal();
        *s = v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
    }
}

/// Mean power of a signal.
pub fn power(samples: &[i16]) -> f64 {
    samples.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / samples.len() as f64
}

/// Noise standard deviation for a given Eb/N0, for a real baseband signal at `rate_hz` carrying 4800 symbols/s
/// with two bits each: Eb = Es/2 = Ps/(2·4800), N0 = 2σ²/rate_hz, so σ² = Ps·rate_hz/(4·4800·Eb/N0).
/// Documented in `tests/ber.rs`, which is where the measured curves come from.
pub fn sigma_for_ebno(ps: f64, rate_hz: u32, baud: u32, ebno_db: f64) -> f64 {
    let ebno = 10f64.powf(ebno_db / 10.0);
    (ps * rate_hz as f64 / (4.0 * baud as f64 * ebno)).sqrt()
}

/// Resample with a cubic, `step` input samples per output sample and `phase` input samples of delay: a
/// transmitter whose clock runs fast has `step` > 1, and a fractional `phase` shifts the symbol instants.
pub fn resample(x: &[i16], step: f64, phase: f64) -> Vec<i16> {
    let n = ((x.len() as f64 - phase - 2.0) / step).floor().max(0.0) as usize;
    let at = |i: isize| -> f64 {
        if i < 0 || i as usize >= x.len() {
            0.0
        } else {
            x[i as usize] as f64
        }
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let p = phase + i as f64 * step;
        let k = p.floor() as isize;
        let mu = p - k as f64;
        let (y0, y1, y2, y3) = (at(k - 1), at(k), at(k + 1), at(k + 2));
        let a = y2 - y0;
        let b = 2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3;
        let c = 3.0 * (y1 - y2) + y3 - y0;
        let v = y1 + 0.5 * mu * (a + mu * (b + mu * c));
        out.push(v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
    }
    out
}

/// A constant added to every sample: what a frequency error is on the discriminator's output.
pub fn add_dc(samples: &mut [i16], dc: i32) {
    for s in samples.iter_mut() {
        *s = (*s as i32 + dc).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    }
}

/// Scale every sample by `num/den`, the way a volume control or a discriminator's gain would.
pub fn scale(samples: &mut [i16], num: i32, den: i32) {
    for s in samples.iter_mut() {
        *s = ((*s as i32 * num / den).clamp(i16::MIN as i32, i16::MAX as i32)) as i16;
    }
}
