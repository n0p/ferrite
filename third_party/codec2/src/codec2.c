/*---------------------------------------------------------------------------*\

  FILE........: codec2.c
  AUTHOR......: David Rowe
  DATE CREATED: 21/8/2010

  Codec2 fully quantised encoder and decoder functions.

\*---------------------------------------------------------------------------*/

/*
  Copyright (C) 2010 David Rowe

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

/* ucodec2 (Ferrite private fork): Codec 2 3200 only, no allocation.
 * ucodec2_init initialises a caller-provided struct CODEC2 (see
 * codec2_internal.h); ucodec2_encode/decode are the only entry points used by
 * the Rust wrapper.  The 3200 encode/decode math is stock 1.2.0. */

#include "codec2.h"

#include <assert.h>
#include <math.h>
#include <string.h>

#include "codec2_fft.h"
#include "codec2_internal.h"
#include "defines.h"
#include "interp.h"
#include "lpc.h"
#include "lsp.h"
#include "nlp.h"
#include "phase.h"
#include "postfilter.h"
#include "quantise.h"
#include "sine.h"

static void ear_protection(float in_out[], int n);

void analyse_one_frame(struct CODEC2 *c2, MODEL *model, short speech[]);
void synthesise_one_frame(struct CODEC2 *c2, short speech[], MODEL *model,
                          COMP Aw[], float gain);

/* The state holds its buffers inline but codec2's older code reaches them
 * through pointers (and the FFT configs through pointers into the state).  A
 * caller may copy/move the state after init (Rust returns Codec2_3200 by
 * value from new()), so rebind them at every entry point. */
static void ucodec2_bind(struct CODEC2 *c2) {
  c2->w = c2->w_store;
  c2->Pn = c2->Pn_store;
  c2->Sn = c2->Sn_store;
  c2->Sn_ = c2->Sn__store;
  c2->fftr_fwd_cfg = &c2->fftr_fwd_state;
  c2->fftr_inv_cfg = &c2->fftr_inv_state;
  kiss_fftr_init(c2->fftr_fwd_cfg, 0, c2->fftr_tmp);
  kiss_fftr_init(c2->fftr_inv_cfg, 1, c2->fftr_tmp);
}

void ucodec2_init(struct CODEC2 *c2) {
  int i, l;
  int n_samp, m_pitch;

  assert(c2 != NULL);
  memset(c2, 0, sizeof(*c2));

  c2->mode = CODEC2_MODE_3200;
  c2->c2const = c2const_create(8000, N_S);
  c2->Fs = c2->c2const.Fs;
  n_samp = c2->n_samp = c2->c2const.n_samp;
  m_pitch = c2->m_pitch = c2->c2const.m_pitch;

  ucodec2_bind(c2);

  for (i = 0; i < m_pitch; i++) c2->Sn[i] = 1.0;
  c2->hpf_states[0] = c2->hpf_states[1] = 0.0;
  for (i = 0; i < 2 * n_samp; i++) c2->Sn_[i] = 0;

  make_analysis_window(&c2->c2const, c2->fftr_fwd_cfg, c2->w, c2->W);
  make_synthesis_window(&c2->c2const, c2->Pn);

  c2->prev_f0_enc = 1 / P_MAX_S;
  c2->bg_est = 0.0;
  c2->ex_phase = 0.0;

  for (l = 1; l <= MAX_AMP; l++) c2->prev_model_dec.A[l] = 0.0;
  c2->prev_model_dec.Wo = TWO_PI / c2->c2const.p_max;
  c2->prev_model_dec.L = PI / c2->prev_model_dec.Wo;
  c2->prev_model_dec.voiced = 0;

  for (i = 0; i < LPC_ORD; i++) {
    c2->prev_lsps_dec[i] = i * PI / (LPC_ORD + 1);
  }
  c2->prev_e_dec = 1;

  nlp_init(&c2->nlp, &c2->c2const);

  c2->lpc_pf = 1;
  c2->bass_boost = 1;
  c2->beta = LPCPF_BETA;
  c2->gamma = LPCPF_GAMMA;
  c2->gray = 1;
  c2->rand_state = 1;
}

unsigned ucodec2_state_size(void) { return (unsigned)sizeof(struct CODEC2); }

/*---------------------------------------------------------------------------*\

  Encodes 160 speech samples (20ms) into 64 bits (8 bytes).  Bit allocation:
  voicing 2, Wo 7, energy 5, LSP differences 50.  Stock codec2_encode_3200.

\*---------------------------------------------------------------------------*/

void codec2_encode_3200(struct CODEC2 *c2, unsigned char *bits,
                        short speech[]) {
  MODEL model;
  float ak[LPC_ORD + 1];
  float lsps[LPC_ORD];
  float e;
  int Wo_index, e_index;
  int lspd_indexes[LPC_ORD];
  int i;
  unsigned int nbit = 0;

  assert(c2 != NULL);
  memset(bits, '\0', 8);

  /* first 10ms analysis frame - we just want voicing */
  analyse_one_frame(c2, &model, speech);
  pack(bits, &nbit, model.voiced, 1);

  /* second 10ms analysis frame */
  analyse_one_frame(c2, &model, &speech[c2->n_samp]);
  pack(bits, &nbit, model.voiced, 1);
  Wo_index = encode_Wo(&c2->c2const, model.Wo, WO_BITS);
  pack(bits, &nbit, Wo_index, WO_BITS);

  e = speech_to_uq_lsps(lsps, ak, c2->Sn, c2->w, c2->m_pitch, LPC_ORD);
  e_index = encode_energy(e, E_BITS);
  pack(bits, &nbit, e_index, E_BITS);

  encode_lspds_scalar(lspd_indexes, lsps, LPC_ORD);
  for (i = 0; i < LSPD_SCALAR_INDEXES; i++) {
    pack(bits, &nbit, lspd_indexes[i], lspd_bits(i));
  }
  assert(nbit == 64);
}

/*---------------------------------------------------------------------------*\

  Decodes 64 bits (8 bytes) into 160 speech samples (20ms).  Stock
  codec2_decode_3200.  Aw is 257 complex bins (fftr output) instead of 512.

\*---------------------------------------------------------------------------*/

void codec2_decode_3200(struct CODEC2 *c2, short speech[],
                        const unsigned char *bits) {
  MODEL model[2];
  int lspd_indexes[LPC_ORD];
  float lsps[2][LPC_ORD];
  int Wo_index, e_index;
  float e[2];
  float snr;
  float ak[2][LPC_ORD + 1];
  int i, j;
  unsigned int nbit = 0;
  COMP Aw[FFT_ENC / 2 + 1];

  assert(c2 != NULL);

  /* only need to zero these out due to (unused) snr calculation */
  for (i = 0; i < 2; i++)
    for (j = 1; j <= MAX_AMP; j++) model[i].A[j] = 0.0;

  /* unpack bits from channel ------------------------------------*/
  model[0].voiced = unpack(bits, &nbit, 1);
  model[1].voiced = unpack(bits, &nbit, 1);

  Wo_index = unpack(bits, &nbit, WO_BITS);
  model[1].Wo = decode_Wo(&c2->c2const, Wo_index, WO_BITS);
  model[1].L = PI / model[1].Wo;

  e_index = unpack(bits, &nbit, E_BITS);
  e[1] = decode_energy(e_index, E_BITS);

  for (i = 0; i < LSPD_SCALAR_INDEXES; i++) {
    lspd_indexes[i] = unpack(bits, &nbit, lspd_bits(i));
  }
  decode_lspds_scalar(&lsps[1][0], lspd_indexes, LPC_ORD);

  /* interpolate ------------------------------------------------*/
  interp_Wo(&model[0], &c2->prev_model_dec, &model[1], c2->c2const.Wo_min);
  e[0] = interp_energy(c2->prev_e_dec, e[1]);

  interpolate_lsp_ver2(&lsps[0][0], c2->prev_lsps_dec, &lsps[1][0], 0.5,
                       LPC_ORD);

  for (i = 0; i < 2; i++) {
    lsp_to_lpc(&lsps[i][0], &ak[i][0], LPC_ORD);
    aks_to_M2(c2->fftr_fwd_cfg, &ak[i][0], LPC_ORD, &model[i], e[i], &snr, 0, 0,
              c2->lpc_pf, c2->bass_boost, c2->beta, c2->gamma, Aw);
    apply_lpc_correction(&model[i]);
    synthesise_one_frame(c2, &speech[c2->n_samp * i], &model[i], Aw, 1.0);
  }

  /* update memories for next frame ----------------------------*/
  c2->prev_model_dec = model[1];
  c2->prev_e_dec = e[1];
  for (i = 0; i < LPC_ORD; i++) c2->prev_lsps_dec[i] = lsps[1][i];
}

void ucodec2_encode(struct CODEC2 *c2, unsigned char bits[8],
                    const short speech[160]) {
  ucodec2_bind(c2);
  codec2_encode_3200(c2, bits, (short *)speech);
}

void ucodec2_decode(struct CODEC2 *c2, const unsigned char bits[8],
                    short speech[160]) {
  ucodec2_bind(c2);
  codec2_decode_3200(c2, speech, bits);
}

/*---------------------------------------------------------------------------*\

  Synthesise 80 speech samples (10ms) from model parameters.

\*---------------------------------------------------------------------------*/

void synthesise_one_frame(struct CODEC2 *c2, short speech[], MODEL *model,
                          COMP Aw[], float gain) {
  int i;
  COMP H[MAX_AMP + 1];

  sample_phase(model, H, Aw);
  phase_synth_zero_order(c2->n_samp, model, &c2->ex_phase, H, &c2->rand_state);

  postfilter(model, &c2->bg_est, &c2->rand_state);
  synthesise(c2->n_samp, c2->fftr_inv_cfg, c2->Sn_, model, c2->Pn, 1);

  for (i = 0; i < c2->n_samp; i++) {
    c2->Sn_[i] *= gain;
  }

  ear_protection(c2->Sn_, c2->n_samp);

  for (i = 0; i < c2->n_samp; i++) {
    if (c2->Sn_[i] > 32767.0)
      speech[i] = 32767;
    else if (c2->Sn_[i] < -32767.0)
      speech[i] = -32767;
    else
      speech[i] = c2->Sn_[i];
  }
}

/*---------------------------------------------------------------------------*\

  Extract sinusoidal model parameters from 80 speech samples (10ms of
  speech).

\*---------------------------------------------------------------------------*/

void analyse_one_frame(struct CODEC2 *c2, MODEL *model, short speech[]) {
  COMP Sw[FFT_ENC];
  float pitch;
  int i;
  int n_samp = c2->n_samp;
  int m_pitch = c2->m_pitch;

  /* Read input speech */
  for (i = 0; i < m_pitch - n_samp; i++) c2->Sn[i] = c2->Sn[i + n_samp];
  for (i = 0; i < n_samp; i++) c2->Sn[i + m_pitch - n_samp] = speech[i];

  dft_speech(&c2->c2const, c2->fftr_fwd_cfg, Sw, c2->Sn, c2->w);

  /* Estimate pitch */
  nlp(&c2->nlp, c2->fftr_fwd_cfg, c2->Sn, n_samp, &pitch, Sw, c2->W,
      &c2->prev_f0_enc);
  model->Wo = TWO_PI / pitch;
  model->L = PI / model->Wo;

  /* estimate model parameters */
  two_stage_pitch_refinement(&c2->c2const, model, Sw);
  estimate_amplitudes(model, Sw, c2->W, 0);
  est_voicing_mbe(&c2->c2const, model, Sw, c2->W);
#ifdef DUMP
  dump_model(model);
#endif
}

/*---------------------------------------------------------------------------*\

  Limits output level to protect ears when there are bit errors or the input
  is overdriven.

\*---------------------------------------------------------------------------*/

static void ear_protection(float in_out[], int n) {
  float max_sample, over, gain;
  int i;

  max_sample = 0.0;
  for (i = 0; i < n; i++)
    if (in_out[i] > max_sample) max_sample = in_out[i];

  over = max_sample / 30000.0;

  if (over > 1.0) {
    gain = 1.0 / (over * over);
    for (i = 0; i < n; i++) in_out[i] *= gain;
  }
}
