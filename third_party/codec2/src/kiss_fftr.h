#ifndef KISS_FTR_H
#define KISS_FTR_H

#include "kiss_fft.h"
#ifdef __cplusplus
extern "C" {
#endif

/* 512-point real FFT, float, with its temporary buffer supplied by the
 * caller (shared between the forward and inverse transforms).  The twiddles
 * and super-twiddles are const in flash. */

struct kiss_fftr_state {
  kiss_fft_cfg substate;
  kiss_fft_cpx *tmpbuf;
  const kiss_fft_cpx *super_twiddles;
};

typedef struct kiss_fftr_state *kiss_fftr_cfg;

void kiss_fftr_init(kiss_fftr_cfg st, int inverse_fft, kiss_fft_cpx *tmpbuf);

void kiss_fftr(kiss_fftr_cfg cfg, const kiss_fft_scalar *timedata,
               kiss_fft_cpx *freqdata);

void kiss_fftri(kiss_fftr_cfg cfg, const kiss_fft_cpx *freqdata,
                kiss_fft_scalar *timedata);

#ifdef __cplusplus
}
#endif
#endif
