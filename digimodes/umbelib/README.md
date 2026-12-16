# umbelib

AMBE 3600x2450 (mbelib 1.3.0) parameter decoding and speech synthesis for
Ferrite's **private experimental** voice branch (`voice-priv`), packaged as a
`no_std`, allocation-free Rust crate with caller-owned state.  The encoder is
not included; the input is the 49 information bits already delivered by the
DMR/AMBE frame layer (mbelib's `ambe_d[49]`, one byte per bit, 0 or 1).

## Licence: mbelib ISC (private use only, do not distribute)

The C sources in [`third_party/mbelib/`](third_party/mbelib/) are **mbelib
1.3.0** (commit `9a04ed5`, 2017), Copyright 2010 mbelib Author, under the
**ISC** licence.  The full notice is kept verbatim in
[`third_party/mbelib/COPYRIGHT`](third_party/mbelib/COPYRIGHT) and in every
source file header.  `third_party/mbelib/` is trimmed to `mbelib.c` and
`ambe3600x2450.c` (no `ecc.c`, no other codecs): DMR already hands over the 49
bits, so Golay is not needed (and `golayMatrix` alone is 8 KB).

This branch is private, experimental, and must not be distributed.  The crate
is not a dependency of the crates Console compiles (only `firmware`'s `voice`
feature builds it), and it is off unless `cargo fw --features voice` or
`--features tx,voice` is used.

`tests/reference/` contains an untouched copy of the unoptimised spike
mbelib (v1.3.0 with the spike's local `logf`/`expf`/LCG patches; synthesis
unchanged) compiled on the host with `ref_mbe_*` symbols as the equivalence
oracle.  It is also ISC (same `COPYRIGHT`).

## Using it

```rust
use umbelib::{Ambe2450, SAMPLES_PER_FRAME};

// In firmware, place the state in BSS (3,496 B, no heap):
// static mut AMBE: Ambe2450 = Ambe2450::zeroed();  // then init() once.
let mut dec = Ambe2450::new();
let mut pcm = [0i16; SAMPLES_PER_FRAME];
let ambe49 = [0u8; 49]; // unpacked bits in mbelib ambe_d order (0 or 1)
dec.decode(&ambe49, &mut pcm);                          // uvquality = 3
dec.decode_with_uvquality(&ambe49, &mut pcm, 1);        // explicit uvquality
```

`Ambe2450` owns three `mbe_parms` (current, previous, previous-enhanced) plus
the LCG PRNG seed: **3,496 B** (`STATE_BYTES = sizeof(umbelib_state)`, reported
by `build.rs`), no globals, no `malloc`, deterministic per instance (seed 1 on
`init()`).  The Rust `decode` signature is
`decode(&mut self, ambe49: &[u8; 49], pcm: &mut [i16; 160])`.

On the bare-metal target the C `cosf`/`sinf`/`expf`/`logf`/`sqrtf` calls are
compiled with `-Dcosf=umbelib_cosf ...` and resolved by Rust `libm` shims in
`src/lib.rs`; the names are prefixed `umbelib_*` so they do not collide with
`ucodec2`'s C-ABI `sinf`/`cosf`/... shims in the same firmware.  Host builds
link the system libm instead, so the reference comparison uses the same libm.

## Optimisations (against spike mbelib 1.3.0)

* **Synthesis cosine recurrence.** `mbe_synthesizeSpeechf` called `cosf()` for
  every sample of every harmonic (`n = 0..159`, `l = 1..L`, plus `uvquality`
  terms in the unvoiced branches).  Each cosine is now a Chebyshev recurrence
  `c(n+1) = 2*cos(step)*c(n) - c(n-1)` (`mbe_osc`, three floats of state, one
  multiply + one subtract per sample); `cosf()` runs only 3 times per
  oscillator at initialisation.  All RNG calls (phase draws and the per-sample
  unvoiced noise) keep the original order and count, with the LCG seed passed
  explicitly and inlined.
* **`uvquality = 3` specialised loops.** The default unvoiced multisine
  (3 oscillators per side) keeps its oscillators in local scalars instead of
  indexed arrays and a runtime loop, for both transition branches and the
  both-unvoiced branch.  `uvquality = 1` and 4..64 use the generic loop.
* **Fast single-precision sin/cos on the target.** `mbelib` starts up to nine oscillators per harmonic and calls
  `cosf()` three times for each (about 280 calls per 20 ms frame typically, 1,877 for a 56-harmonic all-unvoiced
  frame). On the Cortex-M4F the Rust `libm` `cosf` (f64 range reduction and polynomials in slow flash) dominated
  the frame time, so the target's `umbelib_cosf`/`umbelib_sinf` shims use a double-f32 Cody-Waite reduction and f32
  polynomials (accurate to about one f32 ulp up to 2^20 rad, falling back to `libm` above 2e7); host builds keep
  system libm for exact reference equivalence.
* **`mbe_spectralAmpEnhance`** computes `cos(w0*l)` with one rotor instead of `2*L` `cosf()` calls.
* Decoder `logf`/`expf`/`sqrtf` are already single precision; `mbe_rand` has
  no file-scope state; `printf`s/dump functions, `sprintf` (version print) and
  the unused ECC/demodulate/frame functions are removed from the optimised
  copy (so no stdio and no `mbe_golay2312` reference are left).

The synthesis still writes the same equations (eq. 128-140), with only f32
rounding differences; RNG sequence and frame state evolution match the
reference.

## Measured size (thumbv7em-none-eabihf, Cortex-M4F, `-Os -fsingle-precision-constant`)

| Item | Bytes |
| --- | ---: |
| `sizeof(umbelib_state)` / `Ambe2450::STATE_BYTES` | **3,496** (3 × 1,164 `mbe_parms` + 4 seed) |
| C code `.text` (`mbelib.o` 5,256 + `ambe3600x2450.o` 1,968 + `umbelib.o` 110) | **7,334** |
| C const `.rodata` (AMBE tables 12,368 + `Ws` 1,284 + version string 6) | **13,658** |
| `.data` / `.bss` of the C library | **0 / 0** (state is caller-provided) |
| C objects total before `--gc-sections` | 20,992 |
| Rust wrapper + `libm` shims | small; `libm` is shared with `ucodec2` |

The C objects have no writable globals.  For firmware integration the next
step (DMR RX) must place them in the slow flash (`firmware/memory.x`), since
the fast flash budget only has a couple KB left; the crate is not linked into
the current `tx,voice` image (only built and referenced by a const), so the
existing fast-flash/stack checks are unchanged.

### Stack (`-fstack-usage`, C frames, bytes)

| Function | Frame |
| --- | ---: |
| `mbe_decodeAmbe2450Parms` | 1,224 |
| `mbe_processAmbe2450Data` | 672 (`float_buf[160]`) |
| `mbe_synthesizeSpeechf` | 1,704 (generic `u[64]`/`u2[64]` branches; uvq=3 uses scalars) |
| `mbe_synthesizeSpeech` | 656 |
| `mbe_spectralAmpEnhance` | 296 |
| `umbelib_decode` | 128 (49-byte copy + `err_str`) |
| `mbe_processAmbe2450Dataf` | 40 |
| `mbe_initMbeParms` | 24 |

Worst C path: `umbelib_decode` → `mbe_processAmbe2450Data` →
`mbe_processAmbe2450Dataf` → `mbe_synthesizeSpeechf` = **2,544 B** of C
frames (plus the libm `cosf`/`sinf` frame).  The previous unoptimised
`mbe_synthesizeSpeechf` frame was 640 B; the 1,704 B is the cost of keeping
the generic uvquality up to 64 arrays alongside the uvq=3 scalars.

## CPU: qemu-arm instruction counts (Cortex-M4F, newlib-nano libm)

Method (same as the spike REPORT): compile the C objects with
`arm-none-eabi-gcc -mcpu=cortex-m4 -mthumb -mfpu=fpv4-sp-d16 -mfloat-abi=hard
-Os -ffunction-sections -fdata-sections -fno-common -fsingle-precision-constant
-fno-math-errno`, link with `-specs=nano.specs -specs=nosys.specs -nostartfiles
-Wl,--gc-sections -Wl,-e,_start -T bench/link.ld -lm`, run
`qemu-arm -cpu cortex-m4 -plugin out/libinsn.so`, subtract the `NF=0` setup
run and divide by `NF` (frames 1..5).  Harness: `bench/umbelib_bench.c` +
`bench/run_umbelib_bench.py` in the spike; log in
`out/umbelib_bench.log`.  "BEFORE" is the untouched reference C compiled with
identical flags.  Pattern 0 is the spike's fixed frame (`b0=20, b1=11`); "L=56"
is `b0=119` (maximum harmonics), all-unvoiced (`b1=16`), all-voiced (`b1=0`)
or alternating between them.

| Operation / frame (20 ms) | BEFORE | AFTER | Speed-up |
| --- | ---: | ---: | ---: |
| full process, spike-frame, uvq=3 | 6,690,317 | **195,961** | 34.1× |
| full process, spike-frame, uvq=1 | 3,757,133 | **175,867** | 21.4× |
| synth only, spike-frame, uvq=3 | 4,058,497 | **109,267** | 37.1× |
| synth only, spike-frame, uvq=1 | 1,696,196 | **92,545** | 18.3× |
| full process, all-unvoiced L=56, uvq=3 | 22,997,988 | **827,526** (max 849,810) | 27.8× |
| full process, all-unvoiced L=56, uvq=1 | 8,570,996 | **694,685** (max 708,418) | 12.3× |
| full process, all-voiced L=56, uvq=3 | 23,997,222 | **611,084** (max 668,368) | 39.3× |
| full process, alternating L=56, uvq=3 | 23,895,815 | **742,239** (max 769,052) | 32.2× |
| decode+move only | 17,840 | 17,840 | — (unchanged) |

Every measured frame is **under 1 M instructions**; the worst observed frame
is 849,810 instructions (all-unvoiced L=56, uvq=3), i.e. **≈7.1 ms of cycles at
120 MHz with CPI 1.0** (≈9.2 ms at CPI 1.3); the spike frame is ≈1.6 ms.  That
leaves the synthesis in real time with ≥2× margin worst-case on the 20 ms
frame.  The full-process numbers include `mbe_decodeAmbe2450Parms` (~17.8 k),
`mbe_spectralAmpEnhance` and `mbe_floattoshort`.

## Tests (host)

`cargo test -p umbelib` (also run by the workspace `cargo test`):
* `equivalence::matches_unoptimised_mbelib_uvq3` and
  `equivalence_uvq1::matches_unoptimised_mbelib_uvq1`: 62 deterministic frames
  (b0 across L=9..56, all 32 V/UV vectors plus silence/erasure/tone) decoded
  frame-by-frame against the untouched reference in lockstep; max absolute
  sample difference **7/32768** (54/62 frames differ by >0 LSB), asserted
  ≤ 8.  The remaining difference is f32 phase rounding (mbelib's
  `PSIl` grows unbounded over the 62 frames; the rotor is smooth where
  `cosf(phase + n*step)` quantises the large sum per sample), not a change in
  synthesis equations.
* `determinism::deterministic_repeat_and_panic_free`: two fresh decoders give
  identical PCM, repeatable across instances, and all frame classes decode
  without panic.
* `state_sizes_agree`: C `sizeof(umbelib_state) == Ambe2450::STATE_BYTES`.
* Doc test builds and runs the public snippet.
