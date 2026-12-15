/*
 * codec2_fft.h -- trimmed for ucodec2: kiss_fft real 512-point FFT only.
 */

#ifndef DRIVERS_FREEDV_CODEC2_FFT_H_
#define DRIVERS_FREEDV_CODEC2_FFT_H_

#include <assert.h>
#include <math.h>
#include <string.h>

#ifndef FDV_ARM_MATH
#define USE_KISS_FFT
#endif

#include "comp.h"
#include "defines.h"

typedef COMP codec2_fft_cpx;
#include "kiss_fftr.h"

#ifdef USE_KISS_FFT
#include "kiss_fft.h"
typedef kiss_fftr_cfg codec2_fftr_cfg;
typedef kiss_fft_cfg codec2_fft_cfg;
typedef kiss_fft_scalar codec2_fft_scalar;
#endif

static inline void codec2_fftr(codec2_fftr_cfg cfg, codec2_fft_scalar *in,
                               codec2_fft_cpx *out) {
  kiss_fftr(cfg, in, (kiss_fft_cpx *)out);
}

static inline void codec2_fftri(codec2_fftr_cfg cfg, codec2_fft_cpx *in,
                                codec2_fft_scalar *out) {
  kiss_fftri(cfg, (kiss_fft_cpx *)in, out);
}

static inline void codec2_fft(codec2_fft_cfg cfg, codec2_fft_cpx *in,
                              codec2_fft_cpx *out) {
  kiss_fft(cfg, (kiss_fft_cpx *)in, (kiss_fft_cpx *)out);
}

#endif
