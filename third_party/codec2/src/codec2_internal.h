/*---------------------------------------------------------------------------*\

  FILE........: codec2_internal.h
  AUTHOR......: David Rowe
  DATE CREATED: April 16 2012

  Header file for Codec2 internal states, exposed via this header
  file to assist in testing.

\*---------------------------------------------------------------------------*/

/*
  Copyright (C) 2012 David Rowe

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

#ifndef __CODEC2_INTERNAL__
#define __CODEC2_INTERNAL__
#include <stdbool.h>

#include "codec2_fft.h"
#include "nlp.h"

/* ucodec2 (Ferrite private fork): 3200-only state, self-contained.  Every
 * buffer that stock codec2 allocated with malloc lives here (or is pointed at
 * by these pointers after init); the FFT twiddles are const in flash and the
 * real FFT's temporary buffer is shared between the forward and inverse
 * transforms.  No bpf_buf (unused by 3200). */
struct CODEC2 {
  int mode;
  C2CONST c2const;
  int Fs;
  int n_samp;
  int m_pitch;

  codec2_fftr_cfg fftr_fwd_cfg; /* forward real FFT config (embedded state) */
  codec2_fftr_cfg fftr_inv_cfg; /* inverse real FFT config (embedded state) */

  float *w;             /* [m_pitch] time domain hamming window   */
  float W[FFT_ENC];     /* DFT of w[]                             */
  float *Pn;            /* [2*n_samp] trapezoidal synthesis window*/
  float *Sn;            /* [m_pitch] input speech                 */
  float hpf_states[2];  /* high pass filter states                */
  NLP nlp;              /* pitch predictor states                 */
  int gray;             /* non-zero for gray encoding             */

  float *Sn_;                   /* [2*n_samp] synthesised output speech   */
  float ex_phase;               /* excitation model phase track           */
  float bg_est;                 /* background noise estimate for postfilter*/
  float prev_f0_enc;            /* previous frame's f0 estimate           */
  MODEL prev_model_dec;         /* previous frame's model parameters      */
  float prev_lsps_dec[LPC_ORD]; /* previous frame's LSPs                  */
  float prev_e_dec;             /* previous frame's LPC energy            */

  int lpc_pf;     /* LPC post filter on     */
  int bass_boost; /* LPC post filter boost  */
  float beta;     /* LPC post filter params */
  float gamma;
  unsigned long rand_state; /* unvoiced phase / post filter LCG */

  /* backing stores for the above pointers */
  float w_store[FFT_ENC * 5 / 8]; /* 320 */
  float Pn_store[2 * 80];         /* 160 */
  float Sn_store[FFT_ENC * 5 / 8]; /* 320 */
  float Sn__store[2 * 80];        /* 160 */

  /* real FFT configurations and the single temporary buffer they share */
  struct kiss_fftr_state fftr_fwd_state;
  struct kiss_fftr_state fftr_inv_state;
  kiss_fft_cpx fftr_tmp[FFT_ENC / 2];
};

// test and debug
void analyse_one_frame(struct CODEC2 *c2, MODEL *model, short speech[]);
void synthesise_one_frame(struct CODEC2 *c2, short speech[], MODEL *model,
                          COMP Aw[], float gain);
#endif
