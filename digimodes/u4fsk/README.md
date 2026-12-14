# u4fsk

**Four-level FSK as M17 and DMR send it: 4800 symbols/s, root-raised-cosine pulse shaping, integer only, in under
half a kilobyte of RAM.**

u4fsk is the physical layer the two modes share: a modulator that turns symbols (−3 to +3, or dibits through a
map) into discriminator baseband, and a demodulator that turns baseband back into soft symbols with a confidence
each, plus the symbol clock and the deviation it measured. It is `no_std`, allocates nothing, and never touches a
float at run time: the pulse-shaping taps are Q15 tables built at compile time by `udsp::trig`'s `const` sine.

Protocol framing is not here — sync words, FEC, the randomiser, which dibit means which level in which mode — that
is [um17](../um17/index.html)'s and [udmr](../udmr/index.html)'s. This crate stops at a symbol.

Status: **prototype, 0.1**. Tested against itself in simulation (loopback, noise, timing and frequency errors, both
sample rates, both roll-offs); not yet run on a radio.

## At a glance

| | |
| --- | --- |
| RAM, `Demodulator` | **456 bytes** (121-sample matched filter line, 16-sample interpolator history, the loops' state) |
| RAM, `Modulator` | **56 bytes** (the pulse's span of symbols and four scalars) |
| Flash, tap tables | **1216 bytes** (eight Q15 tables: two roll-offs × two rates × two spans) |
| CPU | 81 multiply-accumulates per sample at 48 kHz (M17's 8-symbol span; 121 for DMR's 12), 64-bit; a few per cent of a 240 MHz Cortex-M4. Not yet measured with `tools/cpu-bench` |
| Modes | M17 (α = 0.5, outer symbol ±2400 Hz) and DMR (α = 0.2, ±1944 Hz) |
| Rates | 24 000 and 48 000 samples/s (5 and 10 samples per symbol) |

## Using it

Transmitting — symbols (−3, −1, +1, +3) into samples; `push` writes `samples_per_symbol()` samples per symbol and
`flush` the pulse's tail:

```rust
use u4fsk::{Modulator, TxConfig};

let mut tx = Modulator::new(TxConfig::m17(48_000));   // or TxConfig::dmr(48_000)
let symbols: [i8; 4] = [-3, -1, 1, 3];
let tps = tx.samples_per_symbol();
let mut audio = [0i16; 4 * 10 + 40];   // symbols * samples_per_symbol + tail_samples
let mut n = tx.push(&symbols, &mut audio);
n += tx.flush(&mut audio[n..]);
// audio[..n] is what the radio's deviation input takes; the modulator ran 4 symbols behind the input.
```

Dibits instead, through a protocol's map: `tx.push_dibits(&dibits, DibitMap::M17, &mut audio)`.

Receiving — samples in, soft symbols out. Size the output with `max_symbols`, or use `push_each` and skip the
buffer:

```rust
use u4fsk::{Demodulator, RxConfig};

let mut rx = Demodulator::new(RxConfig::m17(48_000));
for block in audio.chunks(480) {
    let mut out = [u4fsk::Symbol { value: 0, confidence: 0 }; 64];   // >= rx.max_symbols(480)
    let n = rx.push(block, &mut out);
    for s in &out[..n] {
        let level = s.level();            // -3, -1, +1 or +3 (the hard decision)
        let soft = s.value;               // Q8: -768, -256, 256, 768 nominal
        let confidence = s.confidence;    // 0 (on a decision boundary) to 255
    }
}
// After some symbols: rx.clock_ppm(), rx.deviation_q8(), rx.deviation_hz(hz_per_lsb_q8), rx.level()
```

`Demodulator::set_inverted(true)` for a radio whose discriminator is upside down; `Symbol::dibit(map)` turns a hard
decision back into the protocol's dibit.

The samples are **discriminator baseband**: one sample is the instantaneous frequency deviation at that instant,
which is what an FM discriminator delivers and what an FM transmitter's deviation input takes. There is no carrier
here.

## How it works

**Modulator** ([`src/modulate.rs`](src/modulate.rs)). The sample rate is a whole number of samples per symbol, so
the pulse shaper is a polyphase interpolator: output sample `q·T + p/fs` is the sum of the `2·span + 1` symbols
around it times the taps of phase `p`. Nine multiply-accumulates per sample at M17's span, thirteen at DMR's; no
buffer but the span's symbols. The pulse reaches `span` symbols into the future, so the modulator runs that far
behind its input and `flush` emits the last symbol's tail.

**Demodulator** ([`src/demod.rs`](src/demod.rs)), integer throughout:

1. **Matched filter**, the same RRC taps, 64-bit accumulator.
2. **DC**: the mean of the first samples, then a one-pole average of the signed symbol values. A frequency error on
   the air is a constant on the discriminator's output.
3. **Symbol timing**: a numerically controlled oscillator pulled by a Gardner detector
   `(y[k] − y[k−1])·y[k−½]` through a proportional-integral loop, sampling with a 4-point cubic interpolator so the
   resolution is not the sample period. Two gears: five times the gains for the first 128 symbols (a burst starts at
   an arbitrary sampling phase, and at 48 000 samples/s the eye is only two samples wide), then the narrow loop that
   leaves little jitter.
4. **Level**: the mean square of the symbol instants, normalised to Q8 symbol steps. Mean *square*, not mean
   magnitude: intersymbol interference inflates `E|z|` by ten per cent but `E[z²]` by one.
5. **Slicer**: levels at ±1 and ±3 steps, thresholds half-way between, and a confidence — the Q8 distance past the
   nearest threshold, saturating at 255.
6. **Deviation**: the least-squares amplitude from the decided levels against the matched filter's output, divided
   by the filter's energy and by the pulse's peak (a constant run of one symbol is normalised to that symbol's
   deviation, so an isolated pulse peaks `1 − α + 4α/π` above it).

**Polarity is a setting, not a measurement.** Inverting a 4-level constellation maps it onto itself, so a receiver
cannot tell a flipped discriminator from a correct one — M17 says so itself: "A receiver cannot detect the polarity
from the signal" (Part I §1.5). `RxConfig::inverted`, fixed at build time or set by the operator; the protocol layer
can also decide with the sync word.

## What the tests show

`cargo test -p u4fsk` runs, in simulation:

- **Loopback, every configuration** (2 roll-offs × 2 rates × 2 spans): a 192-symbol preamble of alternating outer
  symbols (what both protocols send) and 600 random symbols, **no symbol wrong** after the preamble, the symbol-rate
  estimate within 500 ppm of zero, the deviation estimate within 10% of the modulator's step, and the mean soft value
  of each level within a fifth of ±768 / ±256.
- **Polarity**: the waveform negated decodes to nothing with the wrong setting and to every symbol with the right
  one.
- **Frequency error**: ±⅓ symbol step of DC on the input (800 Hz for M17, inside its ±1 kHz carrier tolerance), no
  symbol wrong.
- **Level**: a quarter and full scale, no symbol wrong.
- **Timing**: the burst starting a quarter symbol early, on time, and a quarter symbol late, no symbol wrong.
- **Clock**: ±100 ppm (M17's tolerance, Part I §1.5), no symbol wrong, and the estimate reads the offset back to
  within 60 ppm.
- **Dibits**: 792 dibits through `push_dibits` and back through `Symbol::dibit`, at most one symbol wrong.
- **Blocks**: any block size gives the same symbol stream, and so does `push_each`.
- **Silence, full-scale noise and a whisper**: no panic, no lock, the loop stays inside its pull-in range.
- **Joining mid-burst**: starting the receiver 19 symbols in still decodes everything after the first 40 symbols.
- **The eye** ([`tests/eye.rs`](tests/eye.rs)): with the matched filter in f64, the levels at the right sampling
  phase are clouds 0.02 to 0.23 symbol steps wide (peak to peak over 300 symbols), and three steps wide one sample
  away.

**Bit error rate** ([`tests/ber.rs`](tests/ber.rs)), white Gaussian noise at the receiver's input, Eb/N0 defined as
`Ps·fs / (4·4800·σ²)` for a real baseband signal (documented in the test), 2000 symbols per point, fixed seeds:

| Eb/N0 | M17 48 k | M17 24 k | DMR 48 k | DMR 24 k |
| --- | --- | --- | --- | --- |
| 4 dB | 6.1e-2 | 6.6e-2 | 6.4e-2 | 6.7e-2 |
| 6 dB | 3.2e-2 | 3.5e-2 | 3.4e-2 | 3.5e-2 |
| 8 dB | 1.3e-2 | 1.7e-2 | 1.5e-2 | 1.6e-2 |
| 10 dB | 3.7e-3 | 6.2e-3 | 5.7e-3 | 7.7e-3 |
| 12 dB | 1.0e-3 | 2.0e-3 | 2.2e-3 | 3.5e-3 |
| 14 dB | 2.5e-4 | 2.5e-4 | 1.2e-3 | 2.2e-3 |

A hundred ppm of clock error at 12 dB costs a fraction of a decibel (`ber_with_a_clock_error`). The implementation
loss against coherent 4-PAM theory is a couple of decibels: the matched filter is truncated at 8 or 12 symbols, the
sampler jitters by a few per cent of a symbol, and the level and timing estimates carry the noise they average.

## Assumptions and limits

- **Sample amplitude ↔ hertz is the radio's calibration, not ours.** `TxConfig::amp` is the peak sample of an outer
  symbol; how many hertz a full-scale sample deviates is the radio's business (M17's outer symbol is 2400 Hz at the
  symbol centre, DMR's 1944 Hz — `M17_OUTER_DEVIATION_HZ` and `DMR_OUTER_DEVIATION_HZ`). `amp` above 19 500 clips:
  the shaped waveform peaks at 1.66 times the outer level for DMR's roll-off.
- **The span is a choice.** Four symbols each side is M17's minimum (8 symbols in all, 81 taps at 48 kHz); six is
  better for α = 0.2, whose tails decay as 1/t³. The tables cover 4 and 6; α = 0.2 with four leaves 0.0025 dB of
  intersymbol interference, with six 0.0001 dB.
- **Deviation estimate**: least-squares from the decisions, good to a few per cent on a clean signal, worse as the
  error rate rises (wrong decisions bias it).
- **Clock estimate**: the average symbol period since the wide gear let go, exact to the oscillator's phase, and
  good to tens of ppm; it is a burst-average, not a per-symbol tracker.
- **No carrier, no protocol.** No sync words, no FEC, no randomiser, no bit-to-symbol map of its own beyond the two
  constants in `DibitMap`.

## Licence

[PolyForm Noncommercial 1.0.0](../../LICENSE.md).
