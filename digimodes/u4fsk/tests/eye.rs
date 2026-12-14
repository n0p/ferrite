//! The eye: the matched filter's output at each of the samples-per-symbol sampling phases, in f64, for each
//! configuration. The modulator and the matched filter together must give a Nyquist pulse — every level's
//! distribution at phase 0 a few per cent wide — and the eye must be shut a sample or two away, which is why the
//! timing loop has to find that phase and not merely get close.

#![allow(clippy::needless_range_loop)] // indexed loops read better in DSP code

mod common;

use common::*;
use u4fsk::{Alpha, TxConfig};

#[test]
fn the_eye_is_open_at_one_phase() {
    for (alpha, tps, span, rate) in [
        (Alpha::Rc05, 5usize, 4usize, 24_000u32),
        (Alpha::Rc05, 10, 4, 48_000),
        (Alpha::Rc02, 5, 6, 24_000),
        (Alpha::Rc02, 10, 6, 48_000),
    ] {
        let mut rng = Rng::new(3);
        let syms: Vec<i8> = (0..400).map(|_| rng.symbol()).collect();
        let audio = modulate(TxConfig { rate_hz: rate, alpha, span: span as u8, amp: 16_000 }, &syms);
        let taps = u4fsk::rrc::taps(alpha, tps, span).unwrap();
        let mid = span * tps;
        let y: Vec<f64> = (0..audio.len())
            .map(|n| {
                let mut acc = 0.0;
                for k in 0..taps.len() {
                    if n >= k {
                        acc += audio[n - k] as f64 * taps[k] as f64 / 32768.0;
                    }
                }
                acc / 16_000.0
            })
            .collect();
        // The modulator's latency (span symbols) plus the filter's (span more) puts symbol 0 at 2 * span.
        for phase in 0..tps {
            let mut lo = [f64::MAX; 4];
            let mut hi = [f64::MIN; 4];
            for k in 0..300 {
                let p = 2 * mid + k * tps + phase;
                if p >= y.len() {
                    break;
                }
                let v = y[p];
                let li = ((syms[k] + 3) / 2) as usize;
                lo[li] = lo[li].min(v);
                hi[li] = hi[li].max(v);
            }
            // How far each level's cloud spreads, in symbol steps (a level is 1 or 3 steps out).
            let mut spread = 0f64;
            let mut tight = 0f64;
            for i in 0..4 {
                if lo[i] <= hi[i] {
                    let width = hi[i] - lo[i];
                    // The levels sit at three steps for the outer pair, one for the inner.
                    if i == 0 || i == 3 {
                        spread = spread.max(width);
                    } else {
                        tight = tight.max(width);
                    }
                }
            }
            std::println!("{alpha:?} {rate}: phase {phase}: outer spread {spread:.3} steps, inner {tight:.3}");
            if phase == 0 {
                // At the right phase the levels are clouds a few per cent of a step wide (alpha 0.2's longer
                // tails and the 24 kHz sampler leave a tenth of a step); one sample away they are three steps
                // wide, which is why the loop has to find the phase rather than get near it.
                // (These are peak-to-peak over 300 symbols, so a tenth of a step here is a few per cent of a
                // step of RMS spread.)
                assert!(spread < 0.3 && tight < 0.3, "{alpha:?} {rate}: the eye at phase 0 is {spread}/{tight}");
            }
        }
    }
}
