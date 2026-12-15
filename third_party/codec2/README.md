# Codec 2 1.2.0 (minimal, trimmed for ucodec2)

Source: Codec 2 upstream, tag `1.2.0` (commit `06d4c11`).
Licence: GNU Lesser General Public License v2.1 — see `COPYING`.
Private experimental use in Ferrite's `voice-priv` branch; do not distribute.

Only the 3200 bit/s path is kept. Files compiled by `digimodes/ucodec2/build.rs`:

`codec2.c codec2_fft.c kiss_fft.c kiss_fftr.c lpc.c nlp.c postfilter.c sine.c
quantise.c lsp.c interp.c phase.c pack.c dump.c codebookd.c`

`codebookd.c` is generated from `src/codebook/dlsp{1..10}.txt` with
`generate_codebook.c` (kept for reference; build uses the committed generated
file). `ucodec2_tables.h` holds the exact float bit values stock codec2
computes at `kiss_fft_alloc` / `kiss_fftr_alloc` time (256 fwd/inv twiddles and
512 real-FFT super-twiddles), now `const` in flash.

Ferrite patches (all on `voice-priv`):
* `kiss_fft`/`kiss_fftr`: fixed 256-point radix-4 complex and 512-point real
  FFT, const tables in flash, caller-provided shared tmpbuf, no malloc, no
  `fprintf`; only radix-4 kept (256 = 4^4).
* `codec2.c`: 3200-only `ucodec2_init/encode/decode` API on a caller-provided
  `struct CODEC2`; state buffers embedded; `bpf_buf` and newamp/ML fields
  removed; random LCG state per instance; internal pointers rebound on entry so
  the state can be moved/copied after init.
* `nlp.c`: embedded `NLP`, 8 kHz only, its FFT is the shared 512-point real
  FFT; windowed data transformed in place (2 KB stack instead of 8 KB).
* `sine.c`: `dft_speech` and `make_analysis_window` use the real FFT (conjugate
  mirror fills the upper bins for the analysis code); `synthesise` transforms
  in place in its 257-complex buffer; synthesis window/analysis windows remain
  in RAM.
* `quantise.c`: `aks_to_M2` and `lpc_post_filter` drop their duplicate FFT
  input buffers (in-place in `Aw`/`Ww`, `Rw` reuses `Ww.real`).
* `phase.c`/`postfilter.c`: `codec2_rand` takes the codec's LCG state.
