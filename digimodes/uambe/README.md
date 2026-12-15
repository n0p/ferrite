# uambe

Fixed-point AMBE+2 (DMR 3600x2450) **encoder** for Ferrite's private
experimental voice branch (`voice-priv`), packaged as a `no_std`,
allocation-free Rust crate with caller-owned encoder state and caller-owned
work scratch (reentrant: no mutable C file-scope state).  It is the transmit
counterpart of `umbelib`: one call consumes 160 16-bit PCM samples (20 ms at
8 kHz) and, once the one-frame look-ahead is filled, returns 9 bytes: the
72 channel bits of a DMR AMBE+2 voice frame with FEC already applied, MSB
first — exactly what `udmr::ambe::decode_frame` takes apart for
`umbelib::Ambe2450::decode`.

## Licence: BSD-3 clause 4 + mbelib ISC (private use only, do not distribute)

The C sources in [`third_party/ambe/`](third_party/ambe/) are copied from
`va3bpf/dmr-vocoder` branch `develop` (clone `1b93128`), directory `c/ambe/`,
with the minimal adaptation that moves the encoder's work scratch into the
caller's `ambe_work` (the algorithm is unchanged):

* `ambe.h`, `ambe_fx.h`, `ambe_enc.c`, `ambe_parms.c`, `ambe_frame.c`,
  `ambe_tables.c`, `ambe_tables.h`, `ambe_dec.c` (decoder copied for
  provenance, not compiled).
* The upstream `LICENSE` is kept verbatim in
  [`third_party/ambe/LICENSE`](third_party/ambe/LICENSE); copyright is
  Junqiang Shi, VA3BPF / BG8AM.  Clause 4 forbids commercial use without
  written permission.  The decoder and tables derive from mbelib (ISC), whose
  notice is included in that file.  AMBE+2 is DVSI patented technology.
* `third_party/ambe/CREDITS` records the provenance and the upstream notices.
* `third_party/ambe/uambe.c` is the only added file: a small wrapper
  (`uambe_init`, `uambe_encode`, `uambe_state_size`, `uambe_work_size`).  The
  upstream symbols are renamed `uambe_*` at compile time by `build.rs` so the
  mbelib-derived table names (`Ws`, `AmbeHOCb5`, …) do not collide with
  `umbelib`'s in the same test binary or firmware image.  The encoder C
  sources were minimally adapted to take the caller's `ambe_work` scratch
  instead of mutable file-scope statics; the algorithm is unchanged.

This branch is private, experimental, and must not be distributed.  The crate
is not a dependency of the crates Console compiles; it is off unless a future
firmware step adds it under `--features voice`.

`tests/reference/` is an untouched copy of upstream `c/ref/` (double
precision, bit-exact with the Python reference) with the same interface,
compiled on the host with all exported symbols renamed `ref_*` as the
equivalence oracle (plus `ref.c`, a small host wrapper).  It is under the
same licence.

## Using it

```rust
use uambe::{AmbeEnc, AmbeScratch};

// In firmware, place the state and its scratch in BSS (7,128 + 10,968 B on
// the target, no heap):
// static mut AMBE_ENC: AmbeEnc = AmbeEnc::zeroed(); // then init() once.
// static mut AMBE_SCRATCH: AmbeScratch = AmbeScratch::zeroed();
let mut enc = AmbeEnc::new();
let mut scratch = AmbeScratch::new();
let pcm = [0i16; 160];
let mut out = [0u8; 9];
let got = enc.encode_with_scratch(&mut scratch, &pcm, &mut out); // false on the first call
// ... push the remaining frames; at the end push one zero frame to flush.
```

API:

* `AmbeEnc::STATE_BYTES` — `sizeof(ambe_encoder)` for the target.
* `AmbeScratch::BYTES` — `sizeof(ambe_work)`, 10,968 on host and target.
* `AmbeEnc::zeroed()` / `AmbeScratch::zeroed()` — `const`, for a `static`/arena.
* `AmbeEnc::init()` — initialises the C state (`ambe_enc_init`).
* `encode_with_scratch(&mut self, scratch: &mut AmbeScratch, pcm: &[i16; 160],
  out: &mut [u8; 9]) -> bool` — returns `false` on the look-ahead call (output
  untouched), `true` once a frame is ready (`AMBE_ENC_DELAY = 1`; push one zero
  frame at the end for the last frame).  An encoder and its scratch are
  independent of every other encoder/scratch (reentrant; safe to interleave or
  call from two threads with separate instances).
* `c_state_size()` / `AmbeScratch::c_scratch_size()` — sizes reported by the C
  side, and `SAMPLES_PER_FRAME = 160`, `FRAME_BYTES = 9`.

### Caller-owned scratch and reentrancy

The upstream C encoder kept its work area and per-call buffers as mutable
file-scope statics (`ambe_scratch[2052]` 8,208 B, `spec_e[258]` 1,032 B,
`fit_t fit` 696 B, `sr/si[NBINS]` 1,028 B, `dstar_rate` 4 B and a `rate`
pointer).  That is now one caller-owned `ambe_work` struct (`AmbeScratch`),
10,968 B, with no mutable globals left in the compiled C (`.bss` and `.data`
are 0 for all five objects; `nm` shows only `const` rate tables).  One encoder
therefore owns `7,128 B` state + `10,968 B` scratch = **18,096 B** on the
target (plus its C stack; worst path 6,544 B) — the old 11,176 B shared voice
arena only holds the state, so firmware integration must budget the scratch
separately (or enlarge the arena).  Host tests still share one `LOCK` mutex so
the double-precision reference oracle, which keeps its own statics, is not
called concurrently.

## Measured size (thumbv7em-none-eabihf, Cortex-M4F, `-Os -fsingle-precision-constant`)

| Item | Bytes |
| --- | ---: |
| `sizeof(ambe_encoder)` / `AmbeEnc::STATE_BYTES` (target, 32-bit `long`) | **7,128** |
| same on host x86-64 (64-bit `long`, tests) | 7,152 |
| `sizeof(ambe_work)` / `AmbeScratch::BYTES` (host and target) | **10,968** |
| encoder state + scratch on target | **18,096** |
| shared voice arena (`Codec2_3200::STATE_BYTES` rounded to 8) | 11,176 (only the state fits) |
| C `.text` + `.rodata` (total, `arm-none-eabi-size`) | 57,693 |
| C `.data` | 0 |
| C `.bss` | 0 |
| C objects total before `--gc-sections` | 57,693 |

Per object: `ambe_enc.o` 9,498 text / 0 data / 0 bss; `ambe_frame.o` 1,668
/ 0 / 0; `ambe_parms.o` 1,805 / 0 / 0; `ambe_tables.o` 44,702 / 0 / 0;
`uambe.o` 20 / 0 / 0 (`arm-none-eabi-size`; `size` counts `.rodata` in
`text`).  With `-ffunction-sections -fdata-sections` and `--gc-sections`
(bench link, C symbols only), unused mbelib float/decoder tables drop
(12,272 B: `AmbePRBA24/58`, `Ws`, `AmbeHOCb*`, `AmbePhaseDispQ32`, etc.).

Host build of the C encoder needs no libm (`nm -u`: only `memcpy`/`memmove`/
`memset` and the `__aeabi_*` compiler helpers on the target — no C libm
shims are required).  The reference oracle on the host links system `-lm`.

### Stack (`-fstack-usage`, C frames, bytes)

| Function | Frame |
| --- | ---: |
| `quantize` | 3,400 |
| `ambe_enc_frame` (includes inlined `pitch`/`harmonics`/`track`) | 2,056 |
| `spectrum` (in `ambe_parms.c`) | 1,000 |
| `ambe_decode_parms` | 88 |
| `best_all` | 72 |
| `E_of` | 64 |
| `harmonic_fit` | 56 |
| `ambe_encode_frame` / `encode_fr` / `refine` / `gram` / `quad` | 128 / 48 / 48 / 48 / 48 |
| `ambe_enc_init` / `ambe_enc_init_dstar` / `ambe_parms_init` | 8 / 8 / 8 |

Worst C path: `ambe_enc_frame` (2,056) → `quantize` (3,400) →
`ambe_decode_parms` (88) → `spectrum` (1,000) = **6,544 B** of C frames
(plus the small Rust wrapper / `memcpy`/`memset`/`__aeabi_*` frames).  The
`sr`/`si` arrays live in the caller's scratch, not on the stack.

## CPU: qemu-arm instruction counts (Cortex-M4F, newlib-nano, `-Os`)

Method identical to `codec-spike/bench/run_umbelib_bench.py`: compile the C
sources with `arm-none-eabi-gcc -mcpu=cortex-m4 -mthumb -mfpu=fpv4-sp-d16
-mfloat-abi=hard -Os -ffunction-sections -fdata-sections -fno-common
-fno-strict-aliasing -fstack-usage -DNDEBUG -fsingle-precision-constant
-fno-math-errno`, link `bench/uambe_bench.c` with `-specs=nano.specs
-specs=nosys.specs -nostartfiles -Wl,--gc-sections -Wl,-e,_start
-T bench/link.ld -lm`, run `qemu-arm -cpu cortex-m4 -plugin
codec-spike/out/libinsn.so`, subtract the `NF=0` setup pass (init + one
look-ahead pre-roll) and divide by frames.  Harness and script:
[`bench/uambe_bench.c`](bench/uambe_bench.c),
[`bench/run_uambe_bench.py`](bench/run_uambe_bench.py).

| Signal / frame (20 ms) | Instructions/frame | ms @ 120 MHz (CPI 1.0) |
| --- | ---: | ---: |
| sine 400 Hz (steady avg) | **1,130,254** (min 1,092,465, max 1,404,168*) | **9.42** (max 11.70) |
| noise (steady avg) | **1,092,076** (min 992,817, max 1,406,874*) | **9.10** (max 11.72) |
| complex tone+noise (steady avg) | **1,134,141** (min 1,089,298, max 1,402,764*) | **9.45** (max 11.69) |
| silence (b0 = 124 path) | **387,879** (387,874..387,889) | **3.23** |
| stream-start frame (look-ahead silence branch) | 387,865 | 3.23 |

*The max is the first voiced frame after the stream-start frame (pitch
tracker warm-up); steady voiced frames are 1.09–1.12 M instructions.  At
120 MHz with CPI 1.0 that leaves ~2× margin against the 20 ms frame; with a
rough CPI 1.3 the average would be ~12.2 ms and the worst frame ~15.2 ms.
The upstream DM-32 (CK803S, 168 MHz, no FPU, soft float) reports 13.1 ms per
encoded frame; the AT32F403A's hard-float M4F does not pay soft-float cost.
`qemu` counts instructions, not wait states: flash wait states and memory
contention are not included (the bench links code into the qemu image).

## Tests (host)

`cargo test -p uambe` (also run by the workspace `cargo test`):

* `determinism::deterministic_repeat_and_panic_free`: sine, noise, silence
  and complex frames encode identically across fresh encoders and repeated
  runs (including a reused scratch); extreme/alternating `i16::MIN/MAX` frames
  and the look-ahead timing never panic.
* `determinism::two_encoders_with_own_scratch_are_independent`: two encoders
  interleaved frame by frame with their own `AmbeScratch` give exactly the
  frames each gives alone (reentrancy).
* `determinism::state_sizes_agree`: C `sizeof(ambe_encoder)` matches
  `AmbeEnc::STATE_BYTES` (`STATE_BYTES <= 11_176`); C `sizeof(ambe_work)`
  matches `AmbeScratch::BYTES == 10,968`.
* `equivalence::matches_double_reference_on_synthetic_frames`: fixed point
  vs the untouched double reference on sine/noise/complex/silence frames,
  comparing the `b0..b8` parameter fields (the repository `c_eval.py`
  criterion): silence is bit-identical (6/6 frames, b0 = 124); mean field
  agreement is 61% / 82% / 85% for sine / noise / complex (b0 and b1 100% on
  all four signals), asserted against conservative floors; all frames FEC
  clean.
* `roundtrip::roundtrip_through_udmr_and_umbelib`: every encoded frame
  decodes through `udmr::ambe::decode_frame` (0 FEC errors) and
  `umbelib::Ambe2450::decode` deterministically, with real audio out (sine
  RMS ~11,284, noise ~27,012, complex ~11,938; 19/20 non-silent frames).

The host C build uses upstream `c/build.sh`'s `gcc -O2` semantics (no
`-fsingle-precision-constant`, which `gcc` on x86 produces the same bytes
with anyway); the target build uses the firmware flags.
