# ucodec2

Codec 2 at **3200 bit/s** (64 bits per 20 ms frame, 8 kHz, 160 samples) for
Ferrite's **private experimental** voice branch (`voice-priv`). `no_std`, no
allocator: the codec state lives in a caller-provided static (or arena), all
FFT twiddles are `const` in flash, the forward and inverse 512-point real FFT
share one temporary buffer, and the C code is a trimmed Codec 2 1.2.0 that
never calls `malloc`, `printf` or `fprintf`.

## Licence: README note (private use only, do not distribute)

The C sources in [`third_party/codec2/`](../../third_party/codec2/) are Codec 2
**1.2.0** (tag `1.2.0`, commit `06d4c11`), Copyright David Rowe and the Codec 2
contributors, licensed under the **GNU Lesser General Public License, version
2.1 (LGPL-2.1)**. The full licence text is in
[`third_party/codec2/COPYING`](../../third_party/codec2/COPYING); the original
copyright headers are kept in every source file; the FFT files (kiss_fft /
kiss_fftr) keep their BSD notice. The tables in
`src/ucodec2_tables.h` were generated from stock codec2 1.2.0's kiss_fft /
kiss_fftr initialisation (same float values) and are LGPL/BSD as their sources.

**This branch is private, experimental, and must not be distributed.** Codec 2
is not part of Ferrite's PolyForm-Noncommercial licence; linking LGPL code
into the firmware is acceptable for private use on this branch, but a public
release would need to revisit this (and the LGPL relinking/source-obligation
terms). The crate is not built for Console/wasm and is off unless the
firmware's `voice` feature is enabled.

## Using it

```rust
use ucodec2::Codec2_3200;

// In firmware, place the state in BSS (no heap, ~11 KB):
// static mut CODEC: Codec2_3200 = Codec2_3200::zeroed();  // then init() once.
let mut codec = Codec2_3200::new();
let bits: [u8; 8] = codec.encode(&pcm);       // pcm: &[i16; 160]
let pcm: [i16; 160] = codec.decode(&bits);
```

`encode_into` / `decode_into` avoid the return copy. `Codec2_3200::new()`
initialises the codec; `zeroed()` is a `const` zeroed state for a `static` and
needs one call to `init()` before use (the C entry points rebind internal
pointers, so moving/copying the state after `init()` is safe). `STATE_BYTES` is
`sizeof(struct CODEC2)` for the compiled target (reported by `build.rs`).

## Memory recortes (against stock codec2 1.2.0 + `struct CODEC2`)

| Item | Stock (spike) | Trimmed |
| --- | ---: | ---: |
| `struct CODEC2` state (ARM, `sizeof`) | 31,308 B total 11 mallocs | **11,172 B** single caller-provided struct |
| FFT twiddles/super-twiddles | 19,536 B RAM, generated at create | **6,144 B const flash** (256 fwd + 256 inv + 2×128 super) |
| Forward/inverse real-FFT tmpbuf | 2×2,048 B | **1×2,048 B shared** (plus one 4,096 B 512-complex FFT removed: all analysis/NLP FFTs are the same 512 real FFT) |
| `bpf_buf` (dead in 3200) | 1,684 B | **removed** |
| `NLP` | malloc 1,768 B + separate FFT cfg 4,360 B | **embedded 1,744 B**, shares the codec's real FFT |
| `malloc`/`free`/`calloc` | 11 allocations | none |
| `nlp.c` / `kiss_fft` allocation | raw `malloc` | none |
| `fprintf` in `kiss_fftr.c` | pulled stdio (~2.4 KB) | removed |
| Unused modes/newamp/ML state | in `struct CODEC2` and object | removed from state; `codec2.c` is 3200-only |
| `lpc_post_filter` temp (host) | x(2 KB)+Ww(2 KB)+Rw(1 KB) = 5.1 KB stack | one 2,056 B buffer, in place |
| `aks_to_M2` temp | a(2 KB)+Pw(1 KB)+Aw(4 KB) | Pw(1 KB), in-place FFT into Aw(257 cpx = 2,056 B) |
| `synthesise` temp | Sw(2 KB)+sw(2 KB) | one 2,056 B buffer, in place |
| `nlp` FFT temp | Fw[512] cpx 4 KB + in[512] 4 KB | one 2,056 B real-FFT buffer |
| `dft_speech`/`make_analysis_window` | 4 KB/8 KB stack | in-place real FFT, 2,056 B |

The decoder math is stock 1.2.0: the host test decodes a vector produced by an
untouched host build of codec2 1.2.0 sample-for-sample (`tests/known_decode.rs`).
The random LCG state moved from a global into `struct CODEC2`, so each instance
is deterministic (and tests can run in parallel).

## Measured size (thumbv7em-none-eabihf, Cortex-M4F, `-Os -fsingle-precision-constant`)

* `sizeof(struct CODEC2)` = **11,172 B** (`Codec2_3200::STATE_BYTES`; BSS symbol
  11,176 B with 8-byte alignment). Host `sizeof` = 11,232 B (64-bit pointers).
* Codec C sources + const tables + codebook: **~20.2 KB** fast flash, of which
  **6,144 B** are the FFT twiddle/super-twiddle tables (const in flash) and
  **~1.45 KB** the 3200 codebook (`codebookd.c`).
* Math for firmware: the C `sinf/cosf/atan2f/acosf/sqrtf/floorf/ceilf/powf/
  log10f/expf` ABI shims call the Rust `libm` crate (~**8.5 KB**); placed in the
  slow flash by `firmware/memory.x` (voice feature only). Host tests link the
  system libm instead, so the known vector matches stock host codec2.
* In the `tx,voice` build: fast flash **213,620 / 217,088 B** (3,468 B left;
  `tx` without voice: 193,428 B used, 23,660 B left), slow section grew by
  **8,532 B** (86,360 → 87,268 `.slow_rodata` + 564,896 → 572,520 `.slow_text`).
* RAM: state **11,172 B** static. The existing `voice-priv` baseline has
  31,136 B of stack room; with `voice` it drops to 19,960 B. `stackcheck` on the
  **pre-existing** UI/store path (25,620 B / 29,980 B) therefore fails once the
  codec's static state is linked — this is not a codec stack-frame problem (see
  next) and builds without `voice` are unchanged and green. Slow-code check
  passes; the codec itself is in fast flash except its math.

### Stack (`-fstack-usage`, C frames; Rust libm frames from the ELF prologues)

Largest C frames (bytes):

| Function | Frame |
| --- | ---: |
| `codec2_decode_3200` | 4,960 (MODEL[2] 2,600 + Aw[257] 2,056 + locals) |
| `analyse_one_frame` | 4,152 (`Sw[512]` 4,096 + locals) |
| `synthesise` | 2,128 |
| `nlp` | 2,112 |
| `lpc_post_filter` | 2,104 |
| `codec2_encode_3200` | 1,464 |
| `synthesise_one_frame` | 1,328 |
| `aks_to_M2` | 1,088 |
| `ucodec2_init` | 64 |
| `kiss_fft` / `kiss_fftr` / `kf_work` | 0 / 24 / 64 ×4 recursion |

Worst paths (including `libm`'s `sinf`/`cosf` → `rem_pio2f` 776 B):

* **decode: ~9.35 KB** (`decode_3200` → `synthesise_one_frame` → `synthesise`
  → `sinf` → `rem_pio2f`; the FFT alternative is ~8.7 KB).
* **encode: ~8.0 KB** (`encode_3200` → `analyse_one_frame` → `nlp` → real FFT;
  `kf_work` recursion ×4).
* **init: ~3.1 KB** (`ucodec2_init` → `make_analysis_window` → `cosf`).

## Tests (host)

`cargo test -p ucodec2`:
* `known_decode::known_host_decode_vector_matches`: 4 frames from stock host
  codec2 1.2.0 decode bit-for-bit.
* `roundtrip::roundtrip_tone`: 1 kHz tone 12 frames, encoded/decoded energy,
  non-silence, RMS range, no saturation.
* `roundtrip::roundtrip_silence`: 6 zero frames stay near silence.
* `roundtrip::roundtrip_noise`: deterministic broadband noise 10 frames, RMS
  range, no saturation/panic.
* `state_sizes_agree`: C `sizeof` matches the Rust-reported state size.

## Firmware wiring

`firmware`'s `voice` feature (`firmware/Cargo.toml`) enables the optional
`ucodec2` dependency and calls `voice::boot()` once in `main` (before the
executors start): it initialises the static `CODEC` state and round-trips one
silent frame so both encode and decode are linked for the size/stack checks.
Default, `tx` and `tx-bench` builds do not enable `voice` and are unchanged.
The M17 audio flow (the next step) will call the codec from the DSP task;
`firmware/memory.x` puts the C math shims and Rust `libm` in slow flash for the
`voice` build (voice feature only), and that path will need a `slowcheck`
allow-list entry when it moves into interrupt context.
