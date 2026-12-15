# uambe

Fixed-point AMBE+2 (DMR 3600x2450) **encoder** for Ferrite's private
experimental voice branch (`voice-priv`), packaged as a `no_std`,
allocation-free Rust crate with caller-owned state.  It is the transmit
counterpart of `umbelib`: one call consumes 160 16-bit PCM samples (20 ms at
8 kHz) and, once the one-frame look-ahead is filled, returns 9 bytes: the
72 channel bits of a DMR AMBE+2 voice frame with FEC already applied, MSB
first — exactly what `udmr::ambe::decode_frame` takes apart for
`umbelib::Ambe2450::decode`.

## Licence: BSD-3 clause 4 + mbelib ISC (private use only, do not distribute)

The C sources in [`third_party/ambe/`](third_party/ambe/) are copied
unmodified from `va3bpf/dmr-vocoder` branch `develop` (clone `1b93128`),
directory `c/ambe/`:

* `ambe.h`, `ambe_fx.h`, `ambe_enc.c`, `ambe_parms.c`, `ambe_frame.c`,
  `ambe_tables.c`, `ambe_tables.h`, `ambe_dec.c` (decoder copied for
  provenance, not compiled).
* The upstream `LICENSE` is kept verbatim in
  [`third_party/ambe/LICENSE`](third_party/ambe/LICENSE); copyright is
  Junqiang Shi, VA3BPF / BG8AM.  Clause 4 forbids commercial use without
  written permission.  The decoder and tables derive from mbelib (ISC), whose
  notice is included in that file.  AMBE+2 is DVSI patented technology.
* `third_party/ambe/CREDITS` records the provenance and the upstream notices.
* `third_party/ambe/uambe.c` is the only added file: a 3-function wrapper
  (`uambe_init`, `uambe_encode`, `uambe_state_size`).  The upstream symbols
  are renamed `uambe_*` at compile time by `build.rs` so the mbelib-derived
  table names (`Ws`, `AmbeHOCb5`, …) do not collide with `umbelib`'s in the
  same test binary or firmware image.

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
use uambe::AmbeEnc;

// In firmware, place the state in BSS (7,128 B on the target, no heap):
// static mut AMBE_ENC: AmbeEnc = AmbeEnc::zeroed(); // then init() once.
let mut enc = AmbeEnc::new();
let pcm = [0i16; 160];
let mut out = [0u8; 9];
let got = enc.encode(&pcm, &mut out); // false on the first call (look-ahead)
// ... push the remaining frames; at the end push one zero frame to flush.
```

API:

* `AmbeEnc::STATE_BYTES` — `sizeof(ambe_encoder)` for the target.
* `AmbeEnc::zeroed()` — `const`, for a `static`/arena.
* `AmbeEnc::init()` — initialises the C state (`ambe_enc_init`).
* `encode(&mut self, pcm: &[i16; 160], out: &mut [u8; 9]) -> bool` — returns
  `false` on the look-ahead call (output untouched), `true` once a frame is
  ready (`AMBE_ENC_DELAY = 1`; push one zero frame at the end for the last
  frame).
* `c_state_size()` — size reported by the C side, and `SAMPLES_PER_FRAME = 160`,
  `FRAME_BYTES = 9`.

### RAM warning: C work statics

The C encoder keeps its own scratch and a few per-call buffers as file-scope
statics (upstream is written for a single radio vocoder): `ambe_scratch[2052]`
(8,208 B), `spec_e[258]` (1,032 B), `fit_t fit` (696 B), the static
`sr[NBINS]`/`si[NBINS]` inside `ambe_enc_frame` (1,028 B) and `dstar_rate`
(4 B), plus a 4-byte `rate` pointer in `.data`.  **That is 10,968 B of
`.bss` + 4 B of `.data` in addition to the caller-owned `AmbeEnc` state**, and
the encoder is not reentrant/reentrant-safe across threads; one encode
sequence may run at a time.  Upstream was not modified ("port it as is"), so
firmware integration must budget this extra RAM (or later move the work
area into a caller-provided buffer); the 11,176 B shared voice arena only
holds the 7,128 B state today.  Host tests serialise access with a mutex.

## Measured size (thumbv7em-none-eabihf, Cortex-M4F, `-Os -fsingle-precision-constant`)

| Item | Bytes |
| --- | ---: |
| `sizeof(ambe_encoder)` / `AmbeEnc::STATE_BYTES` (target, 32-bit `long`) | **7,128** |
| same on host x86-64 (64-bit `long`, tests) | 7,152 |
| shared voice arena (`Codec2_3200::STATE_BYTES` rounded to 8) | 11,176 (state fits with 4,048 B spare) |
| C `.text` (code) | 12,232 |
| C `.rodata` (AMBE/D-STAR tables + literals) | 45,347 |
| C `.data` (`rate` pointer) | 4 |
| C `.bss` (scratch + statics, see above) | 10,968 |
| C objects total before `--gc-sections` | 68,551 |

Per object: `ambe_enc.o` 9,390 text / 4 data / 2,760 bss; `ambe_frame.o` 1,668
/ 0 / 8,208; `ambe_parms.o` 1,805 / 0 / 0; `ambe_tables.o` 44,702 / 0 / 0;
`uambe.o` 14 / 0 / 0 (`arm-none-eabi-size`; `size` counts `.rodata` in
`text`).  With `-ffunction-sections -fdata-sections` and `--gc-sections`
(bench link, C symbols only), unused mbelib float/decoder tables drop:
**≈45,125 B code+rodata, 4 B data, 10,968 B bss** (12,272 B of unused tables
gone: `AmbePRBA24/58`, `Ws`, `AmbeHOCb*`, `AmbePhaseDispQ32`, etc.).

Host build of the C encoder needs no libm (`nm -u`: only `memcpy`/`memmove`/
`memset` and the `__aeabi_*` compiler helpers on the target — no C libm
shims are required).  The reference oracle on the host links system `-lm`.

### Stack (`-fstack-usage`, C frames, bytes)

| Function | Frame |
| --- | ---: |
| `quantize` | 3,400 |
| `ambe_enc_frame` (includes inlined `pitch`/`harmonics`/`track`) | 2,032 |
| `spectrum` (in `ambe_parms.c`) | 1,000 |
| `ambe_decode_parms` | 88 |
| `best_all` | 72 |
| `E_of` | 64 |
| `harmonic_fit` | 56 |
| `ambe_encode_frame` / `encode_fr` / `refine` / `gram` / `quad` | 128 / 48 / 48 / 48 / 48 |
| `ambe_enc_init` / `ambe_enc_init_dstar` / `ambe_parms_init` | 8 / 8 / 8 |

Worst C path: `ambe_enc_frame` (2,032) → `quantize` (3,400) →
`ambe_decode_parms` (88) → `spectrum` (1,000) = **6,520 B** of C frames
(plus the small Rust wrapper / `memcpy`/`memset`/`__aeabi_*` frames).  The
static `sr`/`si` arrays are in `.bss`, not on the stack.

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
  runs; extreme/alternating `i16::MIN/MAX` frames and the look-ahead timing
  never panic.
* `determinism::state_sizes_agree`: C `sizeof(ambe_encoder)` matches
  `AmbeEnc::STATE_BYTES`, and `STATE_BYTES <= 11_176`.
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
