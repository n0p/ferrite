/*---------------------------------------------------------------------------*\

  FILE........: nlp.c
  AUTHOR......: David Rowe
  DATE CREATED: 23/3/93

  Non Linear Pitch (NLP) estimation functions.

\*---------------------------------------------------------------------------*/

/*
  Copyright (C) 2009 David Rowe

  All rights reserved.

  This program is free software; you can redistribute it and/or modify
  it under the terms of the GNU Lesser General Public License version 2.1, as
  published by the Free Software Foundation.  This program is
  distributed in the hope that it will be useful, but WITHOUT ANY
  WARRANTY; without even the implied warranty of MERCHANTABILITY or
  FITNESS FOR A PARTICULAR PURPOSE.  See the GNU General Public
  License for more details.

  You should have received a copy of the GNU Lesser General Public License
  along with this program; if not, see <http://www.gnu.org/licenses/>.
*/

#include "nlp.h"

#include "codec2_fft.h"
#include "defines.h"
#include "dump.h"
#undef PROFILE
#include <assert.h>
#include <math.h>

#include "machdep.h"

#define PMAX_M 320      /* maximum NLP analysis window size     */
#define COEFF 0.95      /* notch filter parameter               */
#define PE_FFT_SIZE 512 /* DFT size for pitch estimation        */
#define DEC 5           /* decimation factor                    */
#define SAMPLE_RATE 8000
#define PI 3.141592654 /* mathematical constant                */
#define T 0.1          /* threshold for local minima candidate */
#define F0_MAX 500
#define CNLP 0.3    /* post processor constant              */
#define NLP_NTAP 48 /* Decimation LPF order */

/* 48 tap 600Hz low pass FIR filter coefficients */
const float nlp_fir[] = {
    -1.0818124e-03, -1.1008344e-03, -9.2768838e-04, -4.2289438e-04,
    5.5034190e-04,  2.0029849e-03,  3.7058509e-03,  5.1449415e-03,
    5.5924666e-03,  4.3036754e-03,  8.0284511e-04,  -4.8204610e-03,
    -1.1705810e-02, -1.8199275e-02, -2.2065282e-02, -2.0920610e-02,
    -1.2808831e-02, 3.2204775e-03,  2.6683811e-02,  5.5520624e-02,
    8.6305944e-02,  1.1480192e-01,  1.3674206e-01,  1.4867556e-01,
    1.4867556e-01,  1.3674206e-01,  1.1480192e-01,  8.6305944e-02,
    5.5520624e-02,  2.6683811e-02,  3.2204775e-03,  -1.2808831e-02,
    -2.0920610e-02, -2.2065282e-02, -1.8199275e-02, -1.1705810e-02,
    -4.8204610e-03, 8.0284511e-04,  4.3036754e-03,  5.5924666e-03,
    5.1449415e-03,  3.7058509e-03,  2.0029849e-03,  5.5034190e-04,
    -4.2289438e-04, -9.2768838e-04, -1.1008344e-03, -1.0818124e-03};

float post_process_sub_multiples(COMP Fw[], int pmin, int pmax, float gmax,
                                 int gmax_bin, float *prev_f0);

void nlp_init(NLP *nlp, C2CONST *c2const) {
  int i;
  int m = c2const->m_pitch;
  int Fs = c2const->Fs;

  assert(Fs == 8000);
  nlp->Fs = Fs;
  nlp->m = m;
  assert(m <= PMAX_M);

  for (i = 0; i < m / DEC; i++) {
    nlp->w[i] = 0.5 - 0.5 * cosf(2 * PI * i / (m / DEC - 1));
  }

  for (i = 0; i < PMAX_M; i++) nlp->sq[i] = 0.0;
  nlp->mem_x = 0.0;
  nlp->mem_y = 0.0;
  for (i = 0; i < NLP_NTAP; i++) nlp->mem_fir[i] = 0.0;
}

float nlp(NLP *nlp, codec2_fftr_cfg fftr_fwd_cfg,
          float Sn[], /* input speech vector */
          int n,      /* frames shift (no. new samples in Sn[]) */
          float *pitch,
          COMP Sw[], /* Freq domain version of Sn[] (unused here) */
          float W[], /* Freq domain window (unused here) */
          float *prev_f0) {
  float notch; /* current notch filter output */
  /* 512 real samples in, 257 complex bins out: same buffer, in place.  Only
   * the positive-frequency bins (0..256) are needed. */
  float fw_buf[PE_FFT_SIZE + 2];
  COMP *Fw = (COMP *)fw_buf;
  float gmax;
  int gmax_bin;
  int m, i, j;
  float best_f0;
  PROFILE_VAR(start, tnotch, filter, peakpick, window, fft, magsq, shiftmem);

  assert(nlp != NULL);
  m = nlp->m;

  /* Square latest input samples */
  for (i = m - n; i < m; i++) {
    nlp->sq[i] = Sn[i] * Sn[i];
  }

  PROFILE_SAMPLE(start);

  for (i = m - n; i < m; i++) { /* notch filter at DC */
    notch = nlp->sq[i] - nlp->mem_x;
    notch += COEFF * nlp->mem_y;
    nlp->mem_x = nlp->sq[i];
    nlp->mem_y = notch;
    nlp->sq[i] = notch + 1.0; /* see codec2 1.2.0 nlp.c for why */
  }

  PROFILE_SAMPLE_AND_LOG(tnotch, start, "      square and notch");

  for (i = m - n; i < m; i++) { /* FIR filter vector */

    for (j = 0; j < NLP_NTAP - 1; j++) nlp->mem_fir[j] = nlp->mem_fir[j + 1];
    nlp->mem_fir[NLP_NTAP - 1] = nlp->sq[i];

    nlp->sq[i] = 0.0;
    for (j = 0; j < NLP_NTAP; j++) nlp->sq[i] += nlp->mem_fir[j] * nlp_fir[j];
  }

  PROFILE_SAMPLE_AND_LOG(filter, tnotch, "      filter");

  /* Decimate and DFT (512-point real FFT, same windowed data as stock nlp) */

  for (i = 0; i < PE_FFT_SIZE; i++) {
    fw_buf[i] = 0.0;
  }
  for (i = 0; i < m / DEC; i++) {
    fw_buf[i] = nlp->sq[i * DEC] * nlp->w[i];
  }
  PROFILE_SAMPLE_AND_LOG(window, filter, "      window");
#ifdef DUMP
  dump_dec(Fw);
#endif

  codec2_fftr(fftr_fwd_cfg, fw_buf, Fw);
  PROFILE_SAMPLE_AND_LOG(fft, window, "      fft");

  for (i = 0; i < PE_FFT_SIZE / 2 + 1; i++)
    Fw[i].real = Fw[i].real * Fw[i].real + Fw[i].imag * Fw[i].imag;

  PROFILE_SAMPLE_AND_LOG(magsq, fft, "      mag sq");
#ifdef DUMP
  dump_sq(m, nlp->sq);
  dump_Fw(Fw);
#endif

  int pmin = 20;  /* SAMPLE_RATE * P_MIN_S */
  int pmax = 160; /* SAMPLE_RATE * P_MAX_S */

  /* find global peak */

  gmax = 0.0;
  gmax_bin = PE_FFT_SIZE * DEC / pmax;
  for (i = PE_FFT_SIZE * DEC / pmax; i <= PE_FFT_SIZE * DEC / pmin; i++) {
    if (Fw[i].real > gmax) {
      gmax = Fw[i].real;
      gmax_bin = i;
    }
  }

  PROFILE_SAMPLE_AND_LOG(peakpick, magsq, "      peak pick");

  best_f0 = post_process_sub_multiples(Fw, pmin, pmax, gmax, gmax_bin, prev_f0);

  PROFILE_SAMPLE_AND_LOG(shiftmem, peakpick, "      post process");

  /* Shift samples in buffer to make room for new samples */

  for (i = 0; i < m - n; i++) nlp->sq[i] = nlp->sq[i + n];

  /* return pitch period in samples and F0 estimate */

  *pitch = (float)nlp->Fs / best_f0;

  PROFILE_SAMPLE_AND_LOG2(shiftmem, "      shift mem");
  PROFILE_SAMPLE_AND_LOG2(start, "      nlp int");

  *prev_f0 = best_f0;

  return (best_f0);
}

float post_process_sub_multiples(COMP Fw[], int pmin, int pmax, float gmax,
                                 int gmax_bin, float *prev_f0) {
  int min_bin, cmax_bin;
  int mult;
  float thresh, best_f0;
  int b, bmin, bmax, lmax_bin;
  float lmax;
  int prev_f0_bin;

  /* post process estimate by searching submultiples */

  mult = 2;
  min_bin = PE_FFT_SIZE * DEC / pmax;
  cmax_bin = gmax_bin;
  prev_f0_bin = *prev_f0 * (PE_FFT_SIZE * DEC) / SAMPLE_RATE;

  while (gmax_bin / mult >= min_bin) {
    b = gmax_bin / mult; /* determine search interval */
    bmin = 0.8 * b;
    bmax = 1.2 * b;
    if (bmin < min_bin) bmin = min_bin;

    /* lower threshold to favour previous frames pitch estimate,
        this is a form of pitch tracking */

    if ((prev_f0_bin > bmin) && (prev_f0_bin < bmax))
      thresh = CNLP * 0.5 * gmax;
    else
      thresh = CNLP * gmax;

    lmax = 0;
    lmax_bin = bmin;
    for (b = bmin; b <= bmax; b++) /* look for maximum in interval */
      if (Fw[b].real > lmax) {
        lmax = Fw[b].real;
        lmax_bin = b;
      }

    if (lmax > thresh)
      if ((lmax > Fw[lmax_bin - 1].real) && (lmax > Fw[lmax_bin + 1].real)) {
        cmax_bin = lmax_bin;
      }

    mult++;
  }

  best_f0 = (float)cmax_bin * SAMPLE_RATE / (PE_FFT_SIZE * DEC);

  return best_f0;
}
