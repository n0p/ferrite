/*---------------------------------------------------------------------------*\

  FILE........: nlp.h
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

#ifndef __NLP__
#define __NLP__

#include "codec2_fft.h"
#include "comp.h"
#include "defines.h"

#define NLP_PMAX_M 320
#define NLP_NTAP 48

/* ucodec2: the pitch estimator state is embedded in struct CODEC2 (no
 * allocation; 8 kHz only; its FFT shares the codec's 512-point real FFT). */
typedef struct {
  int Fs;
  int m;
  float w[NLP_PMAX_M / 5]; /* DFT window (DEC = 5)                 */
  float sq[NLP_PMAX_M];    /* squared speech samples               */
  float mem_x, mem_y;      /* memory for notch filter              */
  float mem_fir[NLP_NTAP]; /* decimation FIR filter memory         */
} NLP;

void nlp_init(NLP *nlp, C2CONST *c2const);
float nlp(NLP *nlp, codec2_fftr_cfg fftr_fwd_cfg, float Sn[],
          int n, float *pitch_samples, COMP Sw[], float W[], float *prev_f0);

#endif
