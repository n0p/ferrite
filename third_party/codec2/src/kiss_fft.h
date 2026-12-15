#ifndef KISS_FFT_H
#define KISS_FFT_H

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Fixed-size float FFT for ucodec2 (Ferrite private fork of codec2 1.2.0).
 * Only the 256-point complex transform used inside the 512-point real FFT is
 * kept.  Its factor table and twiddles are const in flash: no allocation. */

typedef float kiss_fft_scalar;

typedef struct {
  kiss_fft_scalar r;
  kiss_fft_scalar i;
} kiss_fft_cpx;

struct kiss_fft_state {
  int nfft;
  int inverse;
  const int *factors;
  const kiss_fft_cpx *twiddles;
};

typedef const struct kiss_fft_state *kiss_fft_cfg;

/* Returns the static const state for nfft == 256, forward or inverse; NULL
 * otherwise.  mem and lenmem are ignored (there is no allocation). */
kiss_fft_cfg kiss_fft_alloc(int nfft, int inverse_fft, void *mem,
                            size_t *lenmem);

void kiss_fft(kiss_fft_cfg cfg, const kiss_fft_cpx *fin, kiss_fft_cpx *fout);

void kiss_fft_stride(kiss_fft_cfg cfg, const kiss_fft_cpx *fin,
                     kiss_fft_cpx *fout, int fin_stride);

#ifdef __cplusplus
}
#endif

#endif
